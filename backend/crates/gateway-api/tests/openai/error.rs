use axum::{body::to_bytes, http::StatusCode};
use gateway_core::engine::EngineError;
use gateway_core::error::{
    ClientVisibleUpstreamError, GatewayError, GatewayErrorKind, ProviderError, ProviderErrorKind,
    StoreError, StoreErrorKind,
};
use gateway_core::upstream::UpstreamSendState;

use gateway_api::openai::error::{
    engine_error_response, gateway_error_contract, gateway_error_from_engine,
    gateway_error_response, openai_error_response,
};

#[tokio::test]
async fn media_group_denials_reach_http_without_retry_or_generic_policy_code() {
    use gateway_core::error::DeniedGroupFeature;
    for (feature, code) in [
        (DeniedGroupFeature::Sound, "sound_disabled"),
        (
            DeniedGroupFeature::VideoUnderstanding,
            "video_understanding_disabled",
        ),
        (DeniedGroupFeature::Live, "live_disabled"),
        (DeniedGroupFeature::Transcription, "transcription_disabled"),
    ] {
        let provider = ProviderError::group_feature_denied(feature);
        assert_eq!(provider.send_state(), UpstreamSendState::NotSent);
        assert!(provider.retry_is_prohibited());
        let response = engine_error_response(&EngineError::Provider(provider));
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.headers().get("retry-after").is_none());
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], code);
        assert_eq!(body["error"]["type"], "invalid_request_error");
    }
}

#[tokio::test]
async fn client_content_error_param_reaches_http_json_without_changing_status() {
    for param in [
        None,
        Some("input[103].content[0]"),
        Some("input[26].output[2]"),
    ] {
        let mut details = ClientVisibleUpstreamError::new(
            "unsupported history content",
            Some("excel_unsupported_content".into()),
            Some("invalid_request_error".into()),
        );
        if let Some(param) = param {
            details = details.with_param(param);
        }
        let provider = ProviderError::new(
            ProviderErrorKind::InvalidRequest,
            UpstreamSendState::NotSent,
        )
        .with_status(400)
        .with_client_visible_upstream_error(details);
        let response = gateway_error_response(&GatewayError::from_provider(&provider));
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["param"].as_str(), param);
        assert_eq!(body["error"]["code"], "excel_unsupported_content");
        assert_eq!(body["error"]["type"], "invalid_request_error");
    }
}

#[tokio::test]
async fn final_capacity_errors_project_http_status_without_mutating_upstream_facts() {
    use gateway_api::openai::error::engine_error_response;
    use gateway_core::error::ClientVisibleUpstreamResponse;
    use gateway_core::event::ProviderResponseHeader;
    use serde_json::{Value, json};

    for code in [
        "server_is_overloaded",
        "slow_down",
        "rate_limit_exceeded",
        "invalid_request",
    ] {
        let capacity = matches!(code, "server_is_overloaded" | "slow_down");
        let raw = json!({"error":{
            "code":code, "message":"synthetic capacity failure",
            "type":"service_unavailable_error", "future":{"keep":true}
        }})
        .to_string();
        let error = EngineError::Provider(
            ProviderError::new(
                if capacity {
                    ProviderErrorKind::UpstreamCapacityUnavailable
                } else {
                    ProviderErrorKind::RateLimited
                },
                UpstreamSendState::Sent,
            )
            .with_status(429)
            .with_client_visible_upstream_response(
                ClientVisibleUpstreamResponse::new(
                    429,
                    Some(b"application/json".to_vec()),
                    bytes::Bytes::from(raw.clone()),
                )
                .with_headers(vec![
                    ProviderResponseHeader::new("retry-after", bytes::Bytes::from_static(b"2")),
                    ProviderResponseHeader::new(
                        "x-request-id",
                        bytes::Bytes::from_static(b"req_capacity"),
                    ),
                ]),
            ),
        );
        let response = engine_error_response(&error);
        assert_eq!(response.status().as_u16(), if capacity { 503 } else { 429 });
        assert_eq!(response.headers()["retry-after"], "2");
        assert_eq!(response.headers()["x-request-id"], "req_capacity");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let actual: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            actual["error"]["code"],
            if capacity { "server_error" } else { code }
        );
        assert_eq!(actual["error"]["future"], json!({"keep":true}));
        let EngineError::Provider(provider) = &error else {
            unreachable!()
        };
        assert_eq!(provider.upstream_status(), Some(429));
        assert_eq!(
            provider
                .client_visible_upstream_response()
                .unwrap()
                .body()
                .as_ref(),
            raw.as_bytes()
        );
        if !capacity {
            assert_eq!(body.as_ref(), raw.as_bytes());
        }
    }
}

#[tokio::test]
async fn key_budget_errors_preserve_limit_code_and_retry_after() {
    for code in ["key_daily_budget_exceeded", "key_weekly_budget_exceeded"] {
        let error = GatewayError::new(GatewayErrorKind::RateLimited, "key budget exhausted")
            .with_client_code(code)
            .with_retry_after(std::time::Duration::from_millis(1501));
        let response = gateway_error_response(&error);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"], "2");
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], code);
    }
}

#[test]
fn stale_configuration_reports_unavailable_instead_of_invalid_key() {
    assert_eq!(
        gateway_error_contract(GatewayError::runtime_configuration_unavailable().kind()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "runtime_configuration_unavailable"
        )
    );
}

#[test]
fn invalid_request_error_should_map_to_openai_bad_request() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::InvalidRequest),
        (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_request",
        )
    );
}

#[test]
fn message_too_big_error_should_map_to_openai_payload_too_large() {
    let error = ProviderError::new(
        ProviderErrorKind::MessageTooBig,
        UpstreamSendState::Ambiguous,
    );
    let gateway = GatewayError::from_provider(&error);
    assert_eq!(
        gateway_error_contract(gateway.kind()),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request_error",
            "message_too_big",
        )
    );
}

#[test]
fn unsupported_error_should_map_to_openai_bad_request() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::Unsupported),
        (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "unsupported_capability",
        )
    );
}

#[test]
fn model_not_found_error_should_map_to_openai_model_not_found() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::ModelNotFound),
        (
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
        )
    );
}

#[test]
fn no_available_provider_error_should_map_to_service_unavailable() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::NoAvailableProvider),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "no_available_provider",
        )
    );
}

#[test]
fn account_capacity_error_should_map_to_service_unavailable() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::AccountCapacityUnavailable),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "account_capacity_unavailable",
        )
    );
}

#[test]
fn provider_infrastructure_error_should_map_to_service_unavailable() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::ProviderInfrastructureUnavailable),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "provider_infrastructure_unavailable",
        )
    );
}

#[test]
fn rate_limited_error_should_map_to_openai_retryable_status() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::RateLimited),
        (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "rate_limit_exceeded",
        )
    );
}

#[test]
fn upstream_unavailable_error_should_map_to_bad_gateway() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::UpstreamUnavailable),
        (
            StatusCode::BAD_GATEWAY,
            "server_error",
            "upstream_unavailable",
        )
    );
}

#[test]
fn timeout_error_should_map_to_gateway_timeout() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::Timeout),
        (
            StatusCode::GATEWAY_TIMEOUT,
            "server_error",
            "request_timeout",
        )
    );
}

#[test]
fn cancelled_error_should_not_be_misclassified_as_upstream_failure() {
    assert_eq!(
        gateway_error_contract(GatewayErrorKind::Cancelled),
        (
            StatusCode::REQUEST_TIMEOUT,
            "server_error",
            "request_cancelled",
        )
    );
}

#[test]
fn engine_provider_error_should_preserve_retry_classification() {
    let error = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::RateLimited,
        UpstreamSendState::Sent,
    ));

    assert_eq!(
        gateway_error_from_engine(&error).kind(),
        GatewayErrorKind::RateLimited
    );
}

#[tokio::test]
async fn provider_queue_errors_preserve_the_full_http_contract() {
    for (provider_kind, kind, code, detail) in [
        (
            ProviderErrorKind::ConcurrencyQueueFull,
            GatewayErrorKind::ConcurrencyQueueFull,
            "concurrency_queue_full",
            None,
        ),
        (
            ProviderErrorKind::ConcurrencyQueueTimeout,
            GatewayErrorKind::ConcurrencyQueueTimeout,
            "concurrency_queue_timeout",
            None,
        ),
        (
            ProviderErrorKind::ConcurrencyQueueTimeout,
            GatewayErrorKind::ConcurrencyQueueTimeout,
            "concurrency_queue_timeout",
            Some(
                "The parent session's account does not allow the requested model. Timed out waiting for the session to switch accounts.",
            ),
        ),
    ] {
        let mut provider_error = ProviderError::new(provider_kind, UpstreamSendState::NotSent);
        if let Some(detail) = detail {
            provider_error = provider_error.with_client_visible_upstream_error(
                ClientVisibleUpstreamError::new(detail, None, None),
            );
        }
        let error = EngineError::Provider(provider_error);
        let mapped = gateway_error_from_engine(&error);
        assert_eq!(mapped.kind(), kind);
        let response = gateway_error_response(&mapped);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], code);
        assert_eq!(body["error"]["type"], "rate_limit_error");
        if let Some(detail) = detail {
            assert_eq!(body["error"]["message"], detail);
        }
    }
}

#[test]
fn local_provider_capacity_exhaustion_should_map_to_service_unavailable() {
    let error = EngineError::Provider(
        ProviderError::new(
            ProviderErrorKind::AccountCapacityUnavailable,
            UpstreamSendState::NotSent,
        )
        .with_retry_after(std::time::Duration::from_millis(7100)),
    );
    assert_eq!(engine_error_response(&error).headers()["retry-after"], "8");

    assert_gateway_contract(
        gateway_error_from_engine(&error),
        GatewayError::new(
            GatewayErrorKind::AccountCapacityUnavailable,
            "No eligible account currently has capacity for this request.",
        ),
    );
}

#[test]
fn no_eligible_provider_account_should_preserve_safe_provider_detail() {
    let detail = ClientVisibleUpstreamError::new(
        "No account is available for the requested model.",
        Some("no_eligible_account".to_owned()),
        Some("account_unavailable_error".to_owned()),
    );
    let error = EngineError::Provider(
        ProviderError::new(
            ProviderErrorKind::NoEligibleAccount,
            UpstreamSendState::NotSent,
        )
        .with_client_visible_upstream_error(detail),
    );
    let gateway = gateway_error_from_engine(&error);

    assert_eq!(gateway.kind(), GatewayErrorKind::NoAvailableProvider);
    assert_eq!(
        gateway.client_message(),
        "No account is available for the requested model."
    );
    assert_eq!(gateway.client_error_code(), Some("no_eligible_account"));
    assert_eq!(
        gateway.client_error_type(),
        Some("account_unavailable_error")
    );
    assert_eq!(
        gateway.safe_message(),
        "The gateway found no eligible account for this request."
    );
}

#[test]
fn provider_infrastructure_failure_should_have_a_distinct_client_contract() {
    let error = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::ProviderInfrastructureUnavailable,
        UpstreamSendState::NotSent,
    ));

    assert_gateway_contract(
        gateway_error_from_engine(&error),
        GatewayError::new(
            GatewayErrorKind::ProviderInfrastructureUnavailable,
            "Gateway account selection is temporarily unavailable.",
        ),
    );
}

#[test]
fn no_eligible_provider_account_should_map_to_service_unavailable() {
    let error = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::NoEligibleAccount,
        UpstreamSendState::NotSent,
    ));

    assert_gateway_contract(
        gateway_error_from_engine(&error),
        GatewayError::new(
            GatewayErrorKind::NoAvailableProvider,
            "The gateway found no eligible account for this request.",
        ),
    );
}

#[test]
fn provider_unavailability_should_remain_bad_gateway_regardless_of_send_state() {
    for send_state in [UpstreamSendState::NotSent, UpstreamSendState::Sent] {
        let error = EngineError::Provider(ProviderError::new(
            ProviderErrorKind::Unavailable,
            send_state,
        ));

        assert_eq!(
            gateway_error_from_engine(&error).kind(),
            GatewayErrorKind::UpstreamUnavailable
        );
    }
}

#[test]
fn engine_provider_invalid_request_should_remain_a_client_request_error() {
    let error = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::InvalidRequest,
        UpstreamSendState::Sent,
    ));

    assert_eq!(
        gateway_error_from_engine(&error).kind(),
        GatewayErrorKind::InvalidRequest
    );
}

#[test]
fn engine_provider_unsupported_capability_should_remain_unsupported() {
    let error = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::Unsupported,
        UpstreamSendState::NotSent,
    ));

    assert_eq!(
        gateway_error_from_engine(&error).kind(),
        GatewayErrorKind::Unsupported
    );
}

#[test]
fn engine_provider_credential_failures_should_not_impersonate_client_auth_failures() {
    let mut messages = std::collections::HashSet::new();
    for kind in [
        ProviderErrorKind::Unauthorized,
        ProviderErrorKind::PermissionDenied,
    ] {
        let error = EngineError::Provider(ProviderError::new(kind, UpstreamSendState::Sent));
        let mapped = gateway_error_from_engine(&error);

        assert_eq!(mapped.kind(), GatewayErrorKind::UpstreamUnavailable);
        assert!(
            mapped
                .safe_message()
                .to_lowercase()
                .contains("upstream account")
        );
        messages.insert(mapped.safe_message().to_owned());
    }
    assert_eq!(
        messages.len(),
        2,
        "authentication and permission failures must be distinguishable"
    );
}

#[test]
fn engine_provider_quota_exhaustion_should_use_the_retryable_capacity_contract() {
    let error = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::QuotaExhausted,
        UpstreamSendState::Sent,
    ));

    assert_eq!(
        gateway_error_from_engine(&error).kind(),
        GatewayErrorKind::QuotaExhausted
    );
}

#[test]
fn engine_provider_timeout_and_cancellation_should_remain_distinct() {
    let timeout = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::Timeout,
        UpstreamSendState::Ambiguous,
    ));
    let cancelled = EngineError::Provider(ProviderError::new(
        ProviderErrorKind::Cancelled,
        UpstreamSendState::Sent,
    ));

    assert_eq!(
        (
            gateway_error_from_engine(&timeout).kind(),
            gateway_error_from_engine(&cancelled).kind(),
        ),
        (GatewayErrorKind::Timeout, GatewayErrorKind::Cancelled)
    );
}

#[test]
fn engine_provider_runtime_failures_preserve_the_cause_without_exposing_internal_details() {
    let mut messages = std::collections::HashSet::new();
    for kind in [
        ProviderErrorKind::Transport,
        ProviderErrorKind::Protocol,
        ProviderErrorKind::Unavailable,
        ProviderErrorKind::ProcessTerminated,
    ] {
        let error = EngineError::Provider(
            ProviderError::new(kind, UpstreamSendState::Ambiguous)
                .with_source(std::io::Error::other("PRIVATE_ENDPOINT_AND_CREDENTIAL")),
        );

        let projected = gateway_error_from_engine(&error);
        assert_eq!(projected.kind(), GatewayErrorKind::UpstreamUnavailable);
        assert!(!projected.client_message().contains("PRIVATE_"));
        messages.insert(projected.client_message().to_owned());
    }
    assert_eq!(
        messages.len(),
        4,
        "different failure causes must remain distinguishable"
    );
}

#[test]
fn engine_store_error_should_collapse_to_safe_internal_error() {
    let error = EngineError::Store(StoreError::new(StoreErrorKind::Unavailable));

    assert_gateway_contract(
        gateway_error_from_engine(&error),
        GatewayError::new(GatewayErrorKind::Internal, "gateway execution failed"),
    );
}
#[test]
fn openai_error_response_should_preserve_only_safe_contract_fields() {
    let (status, body) = openai_error_response(
        StatusCode::BAD_GATEWAY,
        "Upstream service is unavailable.",
        "server_error",
        "upstream_unavailable",
    );

    assert_eq!(
        (status, body.0),
        (
            StatusCode::BAD_GATEWAY,
            serde_json::json!({
                "error": {
                    "message": "Upstream service is unavailable.",
                    "type": "server_error",
                    "code": "upstream_unavailable"
                }
            }),
        )
    );
}

fn assert_gateway_contract(actual: GatewayError, expected: GatewayError) {
    assert_eq!(actual.kind(), expected.kind());
    assert_eq!(actual.safe_message(), expected.safe_message());
    assert_eq!(actual.client_message(), expected.client_message());
    assert_eq!(actual.client_error_code(), expected.client_error_code());
    assert_eq!(actual.client_error_type(), expected.client_error_type());
}

#[tokio::test]
async fn gateway_error_response_should_expose_only_structured_client_visible_upstream_fields() {
    let error = GatewayError::from_provider(
        &ProviderError::new(ProviderErrorKind::QuotaExhausted, UpstreamSendState::Sent)
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "Your Codex quota is exhausted",
                Some("quota_exhausted".to_owned()),
                Some("rate_limit_error".to_owned()),
            )),
    );

    let response = gateway_error_response(&error);
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read OpenAI error body");
    let body: serde_json::Value = serde_json::from_slice(&body).expect("OpenAI error JSON");

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body,
        serde_json::json!({
            "error": {
                "message": "Your Codex quota is exhausted",
                "type": "rate_limit_error",
                "code": "quota_exhausted"
            }
        })
    );
}

#[tokio::test]
async fn continuation_recovery_should_preserve_the_official_retry_signal() {
    let error = GatewayError::from_provider(&ProviderError::responses_replay_required(
        "history_unavailable",
        UpstreamSendState::NotSent,
    ));

    let response = gateway_error_response(&error);
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read continuation recovery response");
    let body: serde_json::Value =
        serde_json::from_slice(&body).expect("continuation recovery JSON");

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        serde_json::json!({
            "error": {
                "message": "Previous response was not found. Retrying the full request.",
                "type": "invalid_request_error",
                "code": "previous_response_not_found"
            }
        })
    );
}

mod model_routing {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use futures::future::BoxFuture;
    use gateway_core::engine::execution::{
        DefaultExecutionService, ProviderCircuitDecision, ProviderCircuitError, ProviderCircuitPort,
    };
    use gateway_core::engine::provider::ProviderRegistry;
    use gateway_core::routing::{ProviderKind, RuntimeSnapshot};
    use gateway_core::runtime::RuntimeSnapshotHandle;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::openai::{
        IgnoredClientApiKeyUsage, UnusedAdmissions, UnusedContinuation, UnusedExecutionStore,
    };

    struct TestCircuits {
        blocked: bool,
    }

    impl ProviderCircuitPort for TestCircuits {
        fn decision<'a>(
            &'a self,
            _: &'a ProviderKind,
        ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
            Box::pin(async move {
                Ok(if self.blocked {
                    ProviderCircuitDecision::BlockedUntil(
                        SystemTime::now() + Duration::from_secs(30),
                    )
                } else {
                    ProviderCircuitDecision::Allow
                })
            })
        }

        fn observe_failure<'a>(
            &'a self,
            _: &'a ProviderKind,
        ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
            Box::pin(async { unreachable!("routing rejection must not execute a provider") })
        }

        fn observe_success<'a>(
            &'a self,
            _: &'a ProviderKind,
        ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
            Box::pin(async { unreachable!("routing rejection must not execute a provider") })
        }
    }

    async fn request_model(
        snapshot: RuntimeSnapshot,
        model: &str,
        stream: bool,
        blocked: bool,
    ) -> (StatusCode, Value) {
        let execution = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(snapshot),
            Arc::new(UnusedExecutionStore),
            ProviderRegistry::default(),
            Arc::new(UnusedAdmissions),
            Arc::new(TestCircuits { blocked }),
            Arc::new(UnusedContinuation),
            Arc::new(IgnoredClientApiKeyUsage),
        );
        let response = crate::openai::api_router(Arc::new(execution))
            .await
            .oneshot(
                Request::post("/v1/responses")
                    .header("authorization", "Bearer sk_model_routing")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"model": model, "input": "hello", "stream": stream}).to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status();
        let body = to_bytes(response.into_body(), 16 * 1024)
            .await
            .expect("error body");
        (status, serde_json::from_slice(&body).expect("error JSON"))
    }

    #[tokio::test]
    async fn missing_models_should_return_404_with_a_specific_explanation() {
        for (model, mappings, message) in [
            (
                "missing-model",
                BTreeMap::new(),
                "Model unavailable for this API key. Check the model name.",
            ),
            (
                "model-a",
                BTreeMap::from([("model-a".to_owned(), "missing-target".to_owned())]),
                "Mapped model unavailable for this API key. Check the model mapping.",
            ),
        ] {
            for stream in [false, true] {
                let snapshot = crate::openai::snapshot("sk_model_routing", "openai")
                    .with_model_mappings(mappings.clone());
                let response = request_model(snapshot, model, stream, false).await;

                assert_eq!(
                    response,
                    (
                        StatusCode::NOT_FOUND,
                        json!({"error": {
                            "type": "invalid_request_error",
                            "code": "model_not_found",
                            "message": message,
                        }}),
                    ),
                    "model={model}, stream={stream}",
                );
            }
        }
    }

    #[tokio::test]
    async fn an_existing_model_with_a_blocked_non_openai_provider_should_remain_service_unavailable()
     {
        let response = request_model(
            crate::openai::snapshot("sk_model_routing", "xai"),
            "model-a",
            true,
            true,
        )
        .await;

        assert_eq!(
            (response.0, response.1["error"]["code"].as_str()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Some("no_available_provider")
            ),
        );
    }
}

#[tokio::test]
async fn ordinary_upstream_rejections_preserve_status_body_and_client_retry_advice() {
    use bytes::Bytes;
    use gateway_core::error::ClientVisibleUpstreamResponse;
    use gateway_core::event::ProviderResponseHeader;

    let body = Bytes::from_static(br#"{ "error":{"code":"Vendor.Future.v2","type":"server_error","message":"original failure","future":9007199254740993} }"#);
    for status in [400, 409, 500, 503, 504] {
        let error = EngineError::Provider(
            ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::NotSent)
                .with_retry_prohibited()
                .with_client_visible_upstream_response(
                    ClientVisibleUpstreamResponse::new(
                        status,
                        Some(b"application/problem+json".to_vec()),
                        body.clone(),
                    )
                    .with_headers(vec![
                        ProviderResponseHeader::new("retry-after", Bytes::from_static(b"17")),
                        ProviderResponseHeader::new(
                            "X-Models-ETag",
                            Bytes::from_static(b"catalog"),
                        ),
                        ProviderResponseHeader::new("x-model-etag", Bytes::from_static(b"row")),
                        ProviderResponseHeader::new(
                            "openai-project",
                            Bytes::from_static(b"private"),
                        ),
                    ]),
                ),
        );
        let response = engine_error_response(&error);
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
        assert_eq!(response.headers()["retry-after"], "17");
        assert_eq!(response.headers()["x-models-etag"], "catalog");
        assert_eq!(response.headers()["x-model-etag"], "row");
        assert!(!response.headers().contains_key("openai-project"));
        assert_eq!(to_bytes(response.into_body(), 4096).await.unwrap(), body);
    }
}

#[tokio::test]
async fn capacity_errors_offer_client_retry_without_changing_upstream_facts() {
    use bytes::Bytes;
    use gateway_core::error::ClientVisibleUpstreamResponse;
    use gateway_core::event::ProviderResponseHeader;
    use gateway_core::upstream::OpaqueUpstreamValue;
    use serde_json::{Value, json};

    for code in ["server_is_overloaded", "slow_down"] {
        for status in [400, 429, 503] {
            for raw_response in [false, true] {
                let original = json!({"error": {
                    "code": code, "type": "service_unavailable_error", "message": "busy",
                    "param": "model", "future": {"keep": true},
                    "headers": {"Retry-After":"309", "retry-after-ms":"309000", "x-request-id":"req_capacity"}
                }});
                let mut provider = ProviderError::new(
                    ProviderErrorKind::UpstreamCapacityUnavailable,
                    UpstreamSendState::Sent,
                )
                .with_status(status)
                .with_upstream_code(OpaqueUpstreamValue::new(code.to_owned()))
                .with_client_visible_upstream_error(
                    ClientVisibleUpstreamError::new(
                        "busy",
                        Some(code.to_owned()),
                        Some("service_unavailable_error".to_owned()),
                    ),
                );
                if raw_response {
                    provider = provider.with_client_visible_upstream_response(
                        ClientVisibleUpstreamResponse::new(
                            status,
                            Some(b"application/json".to_vec()),
                            Bytes::from(original.to_string()),
                        )
                        .with_headers(vec![
                            ProviderResponseHeader::new(
                                "x-request-id",
                                Bytes::from_static(b"req_capacity"),
                            ),
                            ProviderResponseHeader::new("retry-after", Bytes::from_static(b"7")),
                            ProviderResponseHeader::new(
                                "retry-after-ms",
                                Bytes::from_static(b"7000"),
                            ),
                        ]),
                    );
                }
                let error = EngineError::Provider(provider);
                let response = engine_error_response(&error);
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                if raw_response {
                    assert_eq!(response.headers()["x-request-id"], "req_capacity");
                    assert_eq!(response.headers()["retry-after"], "7");
                    assert_eq!(response.headers()["retry-after-ms"], "7000");
                }
                let body: Value = serde_json::from_slice(
                    &to_bytes(response.into_body(), 4096)
                        .await
                        .expect("response body"),
                )
                .expect("JSON");
                assert_eq!(body["error"]["code"], "server_error");
                assert_eq!(body["error"]["message"], "busy");
                assert_eq!(body["error"]["type"], "service_unavailable_error");
                if raw_response {
                    let mut expected = original.clone();
                    expected["error"]["code"] = json!("server_error");
                    assert_eq!(body, expected);
                }
                let EngineError::Provider(provider) = error else {
                    unreachable!()
                };
                assert_eq!(provider.upstream_status(), Some(status));
                assert_eq!(
                    provider.upstream_code().map(OpaqueUpstreamValue::as_str),
                    Some(code)
                );
                assert_eq!(
                    provider
                        .client_visible_upstream_error()
                        .expect("detail")
                        .code(),
                    Some(code)
                );
                if let Some(raw) = provider.client_visible_upstream_response() {
                    assert_eq!(
                        serde_json::from_slice::<Value>(raw.body()).expect("original JSON"),
                        original
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn capacity_client_replay_preserves_recovery_status_and_failure_correlation() {
    use bytes::Bytes;
    use gateway_core::error::ClientVisibleUpstreamResponse;
    use gateway_core::upstream::OpaqueUpstreamValue;
    use std::time::Duration;

    let error = EngineError::Provider(
        ProviderError::new(
            ProviderErrorKind::UpstreamCapacityUnavailable,
            UpstreamSendState::Sent,
        )
        .with_retry_after(Duration::from_secs(309))
        .with_upstream_request_id(OpaqueUpstreamValue::new("req_original_capacity"))
        .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
            "Resend full history.",
            Some("previous_response_not_found".to_owned()),
            Some("invalid_request_error".to_owned()),
        ))
        .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
            400,
            Some(b"application/json".to_vec()),
            Bytes::from_static(br#"{"error":{"code":"previous_response_not_found"}}"#),
        )),
    );
    let response = engine_error_response(&error);
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()["x-request-id"], "req_original_capacity");
    assert!(!response.headers().contains_key("retry-after"));
    assert!(!response.headers().contains_key("retry-after-ms"));
}

#[tokio::test]
async fn only_future_pool_resets_produce_retry_hints() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let now = SystemTime::now();
    let future = now + Duration::from_secs(3600);
    for reset in [None, Some(now - Duration::from_secs(1)), Some(future)] {
        let mut provider = ProviderError::new(
            ProviderErrorKind::AccountPoolQuotaExhausted,
            UpstreamSendState::NotSent,
        );
        if let Some(at) = reset {
            provider = provider.with_quota_reset_at(at);
        }
        let response = engine_error_response(&EngineError::Provider(provider));
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let retry = response.headers().get("retry-after").cloned();
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let detail = &body["error"];
        assert_eq!(detail["type"], "usage_limit_reached");
        assert_eq!(detail["code"], "usage_limit_reached");
        if reset == Some(future) {
            let seconds: u64 = retry.unwrap().to_str().unwrap().parse().unwrap();
            assert!((3598..=3600).contains(&seconds));
            assert_eq!(
                detail["resets_at"],
                future.duration_since(UNIX_EPOCH).unwrap().as_secs()
            );
            assert_eq!(detail["resets_in_seconds"], seconds);
        } else {
            assert!(retry.is_none());
            assert!(detail.get("resets_at").is_none());
            assert!(detail.get("resets_in_seconds").is_none());
        }
    }
}

#[tokio::test]
async fn local_pool_exhaustion_is_distinct_from_upstream_quota_and_key_limits() {
    for (kind, gateway_kind, code) in [
        (
            ProviderErrorKind::AccountPoolQuotaExhausted,
            GatewayErrorKind::AccountPoolQuotaExhausted,
            "usage_limit_reached",
        ),
        (
            ProviderErrorKind::QuotaExhausted,
            GatewayErrorKind::QuotaExhausted,
            "rate_limit_exceeded",
        ),
    ] {
        let error = EngineError::Provider(ProviderError::new(kind, UpstreamSendState::NotSent));
        assert_eq!(gateway_error_from_engine(&error).kind(), gateway_kind);
        let response = engine_error_response(&error);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["error"]["code"], code);
    }
    for kind in [
        GatewayErrorKind::KeyRateLimited,
        GatewayErrorKind::KeyConcurrencyLimited,
        GatewayErrorKind::BudgetExhausted,
    ] {
        assert_eq!(
            gateway_error_contract(kind).0,
            StatusCode::TOO_MANY_REQUESTS
        );
    }
}
