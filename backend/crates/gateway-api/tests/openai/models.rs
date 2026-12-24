use std::sync::{Arc, Mutex};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header::AUTHORIZATION},
};
use futures::future::BoxFuture;
use gateway_core::engine::execution::{
    AuthenticatedClient, ClientAuthenticationError, ExecutionService, StartExecution,
    StartProviderExecution, StartedExecution,
};
use gateway_core::error::{GatewayError, GatewayErrorKind};
use gateway_core::routing::{
    ModelPresentation, ModelServiceTier, ProviderCatalogUnavailable, PublicModelDescriptor,
    PublicModelId, PublicModelProfile,
};
use tower::ServiceExt;

use super::{api_router, authenticated_client, authenticated_client_with_codex_policy};

#[tokio::test]
async fn anthropic_models_use_explicit_headers_and_cursor_pagination() {
    let router = api_router(ModelsExecution::new()).await;
    for (path, id, more) in [
        ("/v1/models?limit=1", "model-a", true),
        ("/v1/models?limit=1&after_id=model-a", "model-b", false),
        ("/v1/models?limit=1&before_id=model-b", "model-a", false),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header("x-api-key", "sk_models_test")
                    .header("anthropic-version", "2023-06-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["data"].as_array().unwrap().len(), 1);
        assert_eq!(body["data"][0]["type"], "model");
        assert_eq!(body["first_id"], id);
        assert_eq!(body["last_id"], id);
        assert_eq!(body["has_more"], more);
        assert!(body.get("object").is_none());
    }
    for path in [
        "/v1/models?limit=0",
        "/v1/models?limit=1001",
        "/v1/models?limit=invalid",
        "/v1/models?after_id=unknown",
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header("authorization", "Bearer sk_models_test")
                    .header("anthropic-version", "2023-06-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["type"], "error");
        assert_eq!(body["error"]["type"], "invalid_request_error");
    }
}

#[tokio::test]
async fn anthropic_model_detail_keeps_public_model_access() {
    let router = api_router(ModelsExecution::new()).await;
    for (path, expected) in [
        ("/v1/models/model-a", StatusCode::OK),
        ("/v1/models/unknown", StatusCode::NOT_FOUND),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header("x-api-key", "sk_models_test")
                    .header("anthropic-version", "2023-06-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        if expected == StatusCode::NOT_FOUND {
            assert_eq!(body["error"]["type"], "not_found_error");
        }
        assert_eq!(
            body["type"],
            if expected == StatusCode::OK {
                "model"
            } else {
                "error"
            }
        );
    }
}

pub(super) struct ModelsExecution {
    client: AuthenticatedClient,
    presentation: Option<ModelPresentation>,
    native: Option<Result<Vec<PublicModelDescriptor>, ProviderCatalogUnavailable>>,
    requested_versions: Mutex<Vec<String>>,
}

impl ModelsExecution {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            client: authenticated_client("sk_models_test"),
            presentation: None,
            native: None,
            requested_versions: Mutex::default(),
        })
    }

    fn with_profiles() -> Arc<Self> {
        Self::with_presentation(
            ModelPresentation::new(
                Some("Grok 4.5".to_owned()),
                Some("xAI Grok 4.5 frontier model.".to_owned()),
            )
            .with_reasoning(
                Some("medium".to_owned()),
                ["low", "medium", "high", "xhigh"]
                    .map(str::to_owned)
                    .to_vec(),
            )
            .with_context_window_tokens(Some(500_000))
            .with_reasoning_summary(true)
            .with_max_context_window_tokens(Some(900_000))
            .with_image_input(true)
            .with_agent_tools(true, true)
            .with_service_tiers(vec![
                ModelServiceTier::new(
                    "priority",
                    "Fast",
                    "Route the request through Codex fast mode.",
                )
                .with_speed_tier("fast"),
            ]),
        )
    }

    fn with_presentation(presentation: ModelPresentation) -> Arc<Self> {
        Arc::new(Self {
            client: authenticated_client("sk_models_test"),
            presentation: Some(presentation),
            native: None,
            requested_versions: Mutex::default(),
        })
    }

    fn with_cli_min() -> Arc<Self> {
        Self::with_codex_policy(false, None, Some("0.40.0"))
    }

    pub(super) fn with_codex_policy(
        required: bool,
        desktop: Option<&str>,
        cli: Option<&str>,
    ) -> Arc<Self> {
        Arc::new(Self {
            client: authenticated_client_with_codex_policy(
                "sk_models_test",
                required,
                desktop,
                cli,
            ),
            presentation: None,
            native: None,
            requested_versions: Mutex::default(),
        })
    }

    fn profiles(&self) -> Vec<PublicModelProfile> {
        self.presentation
            .as_ref()
            .map(|presentation| {
                PublicModelProfile::new(
                    PublicModelId::new("grok-4.5").expect("model"),
                    presentation.clone(),
                )
            })
            .into_iter()
            .collect()
    }
}

impl ExecutionService for ModelsExecution {
    fn client_model_catalog<'a>(
        &'a self,
        _client: &'a AuthenticatedClient,
        protocol: &'a str,
        version: &'a str,
    ) -> BoxFuture<'a, Result<Vec<PublicModelDescriptor>, ProviderCatalogUnavailable>> {
        Box::pin(async move {
            if protocol == "anthropic" {
                assert_eq!(version, "");
                return self.native.clone().unwrap_or_else(|| {
                    Ok(["model-a", "model-b"]
                        .into_iter()
                        .map(|id| {
                            PublicModelDescriptor::Adapted(PublicModelProfile::new(
                                PublicModelId::new(id).unwrap(),
                                ModelPresentation::default(),
                            ))
                        })
                        .collect())
                });
            }
            assert_eq!(protocol, "codex");
            self.requested_versions
                .lock()
                .expect("versions")
                .push(version.to_owned());
            self.native.clone().unwrap_or_else(|| {
                Ok(self
                    .profiles()
                    .into_iter()
                    .map(PublicModelDescriptor::Adapted)
                    .collect())
            })
        })
    }

    fn authenticate(
        &self,
        plaintext: &str,
    ) -> Result<AuthenticatedClient, ClientAuthenticationError> {
        if plaintext == "sk_models_test" {
            Ok(self.client.clone())
        } else {
            Err(ClientAuthenticationError::InvalidKey)
        }
    }

    fn public_models(&self, _: &AuthenticatedClient) -> Vec<PublicModelId> {
        ["model-a", "model-b"]
            .into_iter()
            .map(|model| PublicModelId::new(model).expect("model"))
            .collect()
    }

    fn contains_public_model(&self, _: &AuthenticatedClient, model: &PublicModelId) -> bool {
        matches!(model.as_str(), "model-a" | "model-b")
    }

    fn start(&self, _: StartExecution) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async {
            Err(GatewayError::new(
                GatewayErrorKind::Internal,
                "models test must not start a response",
            ))
        })
    }

    fn start_provider_endpoint(
        &self,
        _: StartProviderExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async {
            Err(GatewayError::new(
                GatewayErrorKind::Internal,
                "models test must not start a provider endpoint",
            ))
        })
    }
}

fn authenticated_model_requests(path: &str) -> [Request<Body>; 3] {
    let api_key_request = Request::get(path)
        .header("x-api-key", "sk_models_test")
        .body(Body::empty())
        .expect("API key request");
    let mut dual_header_request = authorized_request(path);
    dual_header_request
        .headers_mut()
        .insert("x-api-key", "sk_models_test".parse().expect("API key"));
    [
        authorized_request(path),
        api_key_request,
        dual_header_request,
    ]
}

fn authorized_request(path: &str) -> Request<Body> {
    Request::get(path)
        .header(AUTHORIZATION, "Bearer sk_models_test")
        .body(Body::empty())
        .expect("build models request")
}

#[tokio::test]
async fn native_catalog_projects_only_authorized_programs_per_alias_and_preserves_unknown_fields() {
    use gateway_core::operation::Feature;
    use gateway_protocol::request::Daybreak;
    use serde_json::json;
    let original = json!({
        "slug":"gpt-native",
        "available_access_programs":{"cyber":["standard","future","daybreak_red"],"daybreak_availability":"available","extra":true},
    });
    let entries = [
        ("both", vec![Daybreak::Blue, Daybreak::Red]),
        ("blue", vec![Daybreak::Blue]),
        ("none", vec![]),
    ]
    .into_iter()
    .map(|(name, tiers)| PublicModelDescriptor::Native {
        model: PublicModelId::new(name).unwrap(),
        payload: gateway_core::operation::RawJsonPayload::new(
            "codex",
            serde_json::to_vec(&original).unwrap().into(),
        )
        .unwrap(),
        features: tiers.into_iter().map(Feature::Daybreak).collect(),
    })
    .collect();
    let response = api_router(Arc::new(ModelsExecution {
        client: authenticated_client("sk_models_test"),
        presentation: None,
        native: Some(Ok(entries)),
        requested_versions: Mutex::default(),
    }))
    .await
    .oneshot(authorized_request("/v1/models?client_version=0.154.0"))
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let models = &value["models"];
    assert_eq!(models[0]["slug"], "both");
    assert_eq!(
        models[0]["available_access_programs"]["cyber"],
        json!(["standard", "future", "daybreak_red", "daybreak_blue"])
    );
    assert_eq!(models[1]["slug"], "blue");
    assert_eq!(
        models[1]["available_access_programs"],
        json!({"cyber":["standard","future","daybreak_blue"],"daybreak_availability":"available","extra":true})
    );
    assert_eq!(models[2]["slug"], "none");
    assert_eq!(
        models[2]["available_access_programs"],
        json!({"cyber":["standard","future"],"extra":true})
    );
}

#[tokio::test]
async fn native_catalog_preserves_complete_objects_and_only_rewrites_alias_slug() {
    let original = serde_json::json!({
        "slug": "gpt-native", "display_name": "Official name", "priority": 47,
        "input_modalities": ["text", "image", "audio"],
        "base_instructions": "Official instructions\nDo not replace.",
        "model_messages": {"token_budget": "upstream template", "future_section": [null, {"a": true}]},
        "service_tiers": [{"id": "priority", "name": "Fast", "description": "Official speed tier"}],
        "tool_mode": "code_mode_only", "use_responses_lite": true,
        "supports_reasoning_summary_parameter": true, "default_reasoning_summary": "detailed",
        "future_field": {"nested": [1, null, "value"]}, "explicit_null": null
    });
    let entry = |model: &str| PublicModelDescriptor::Native {
        features: Default::default(),
        model: PublicModelId::new(model).expect("model"),
        payload: gateway_core::operation::RawJsonPayload::new(
            "codex",
            serde_json::to_vec(&original).expect("JSON").into(),
        )
        .expect("payload"),
    };
    let execution = Arc::new(ModelsExecution {
        client: authenticated_client("sk_models_test"),
        presentation: None,
        native: Some(Ok(vec![entry("gpt-native"), entry("my-alias")])),
        requested_versions: Mutex::default(),
    });
    let response = api_router(execution.clone())
        .await
        .oneshot(authorized_request(
            "/v1/models?client_version=0.154.0-alpha.3",
        ))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    assert!(response.headers().get("etag").is_none());
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(value["models"][0], original);
    let mut alias = original;
    alias["slug"] = serde_json::json!("my-alias");
    assert_eq!(value["models"][1], alias);
    assert_eq!(
        *execution.requested_versions.lock().expect("versions"),
        ["0.154.0-alpha.3"]
    );
}

#[tokio::test]
async fn native_catalog_failure_does_not_publish_a_synthetic_or_empty_success() {
    let execution = Arc::new(ModelsExecution {
        client: authenticated_client("sk_models_test"),
        presentation: None,
        native: Some(Err(ProviderCatalogUnavailable)),
        requested_versions: Mutex::default(),
    });
    for request in authenticated_model_requests("/v1/models?client_version=0.154.0") {
        let response = api_router(execution.clone())
            .await
            .oneshot(request)
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
        assert_eq!(value["error"]["code"], "model_catalog_unavailable");
        assert!(value.get("models").is_none());
    }
}

#[tokio::test]
async fn catalog_rejects_unbounded_or_control_character_versions_before_fetching() {
    for version in [
        "x".repeat(65),
        "0.154.0%0A".to_owned(),
        "0.154.0%20".to_owned(),
    ] {
        let execution = ModelsExecution::new();
        let response = api_router(execution.clone())
            .await
            .oneshot(authorized_request(&format!(
                "/v1/models?client_version={version}"
            )))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(
            execution
                .requested_versions
                .lock()
                .expect("versions")
                .is_empty()
        );
    }
}

#[tokio::test]
async fn models_should_encode_the_service_visible_catalog() {
    let response = api_router(ModelsExecution::new())
        .await
        .oneshot(authorized_request("/v1/models"))
        .await
        .expect("list models response");
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read models body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("models JSON");

    assert_eq!(
        value,
        serde_json::json!({
            "object": "list",
            "data": [
                {"id":"model-a","object":"model","created":1700000000_i64,"owned_by":"gateway"},
                {"id":"model-b","object":"model","created":1700000000_i64,"owned_by":"gateway"}
            ]
        })
    );
}

#[tokio::test]
async fn models_should_reject_recognized_cli_below_configured_min() {
    let request = Request::get("/v1/models")
        .header(AUTHORIZATION, "Bearer sk_models_test")
        .header("user-agent", "codex_cli_rs/0.39.0 (Linux; x86_64)")
        .body(Body::empty())
        .expect("build models request");
    let response = api_router(ModelsExecution::with_cli_min())
        .await
        .oneshot(request)
        .await
        .expect("list models response");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read version rejection body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("version rejection JSON");
    assert_eq!(value["error"]["code"], "client_version_too_old");
    assert_eq!(value["error"]["client"], "codex_cli");
    assert_eq!(value["error"]["current_version"], "0.39.0");
    assert_eq!(value["error"]["min_version"], "0.40.0");
}

#[tokio::test]
async fn desktop_hosted_tui_uses_cli_gate_on_native_routes() {
    let execution = ModelsExecution::with_cli_min();
    for (method, endpoint) in [("GET", "/v1/models"), ("POST", "/v1/responses")] {
        let response = api_router(execution.clone())
            .await
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(endpoint)
                    .header(AUTHORIZATION, "Bearer sk_models_test")
                    .header("originator", "Codex Desktop")
                    .header(
                        "user-agent",
                        "Codex Desktop/0.39.0 (Linux; x86_64) xterm (codex-tui; 0.38.0)",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{method} {endpoint}"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"]["client"], "codex_cli");
        assert_eq!(value["error"]["current_version"], "0.39.0");
        assert_eq!(value["error"]["min_version"], "0.40.0");
    }
    use tokio_tungstenite::tungstenite::{Error as WsError, client::IntoClientRequest};
    let app = api_router(execution.clone()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (version, allowed) in [("0.39.0", false), ("0.40.0", true)] {
        let mut request = format!("ws://{address}/v1/responses")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(AUTHORIZATION, "Bearer sk_models_test".parse().unwrap());
        request
            .headers_mut()
            .insert("originator", "Codex Desktop".parse().unwrap());
        request.headers_mut().insert(
            "user-agent",
            format!("Codex Desktop/{version} (Linux; x86_64) xterm (codex-tui; 0.38.0)")
                .parse()
                .unwrap(),
        );
        let result = tokio_tungstenite::connect_async(request).await;
        if allowed {
            let (mut socket, _) = result.unwrap();
            socket.close(None).await.unwrap();
        } else {
            let Err(WsError::Http(response)) = result else {
                panic!("expected CLI version rejection")
            };
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body: serde_json::Value =
                serde_json::from_slice(response.body().as_ref().unwrap()).unwrap();
            assert_eq!(body["error"]["client"], "codex_cli");
            assert_eq!(body["error"]["current_version"], version);
        }
    }
    server.abort();
    let _ = server.await;
    let response = api_router(execution)
        .await
        .oneshot(
            Request::get("/v1/models")
                .header(AUTHORIZATION, "Bearer sk_models_test")
                .header("originator", "Codex Desktop")
                .header(
                    "user-agent",
                    "Codex Desktop/0.40.0 (Linux; x86_64) xterm (codex-tui; 0.39.0)",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn models_should_reject_recognized_cli_with_invalid_version() {
    let request = Request::get("/v1/models")
        .header(AUTHORIZATION, "Bearer sk_models_test")
        .header("user-agent", "codex-cli/not-a-version")
        .body(Body::empty())
        .expect("build models request");
    let response = api_router(ModelsExecution::with_cli_min())
        .await
        .oneshot(request)
        .await
        .expect("list models response");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read version rejection body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("version rejection JSON");
    assert_eq!(value["error"]["code"], "client_version_unavailable");
    assert!(value["error"]["current_version"].is_null());
    assert_eq!(value["error"]["min_version"], "0.40.0");
}

#[tokio::test]
async fn models_should_reject_desktop_below_its_configured_min() {
    let request = Request::get("/v1/models")
        .header(AUTHORIZATION, "Bearer sk_models_test")
        .header("originator", "Codex Desktop")
        .header("version", "26.825.50000")
        .header("user-agent", "codex_cli_rs/99.0.0 (Codex Desktop)")
        .body(Body::empty())
        .expect("build models request");
    let response = api_router(ModelsExecution::with_codex_policy(
        true,
        Some("26.825.51511"),
        None,
    ))
    .await
    .oneshot(request)
    .await
    .expect("list models response");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read version rejection body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("version rejection JSON");
    assert_eq!(value["error"]["code"], "client_version_too_old");
    assert_eq!(value["error"]["client"], "codex_desktop");
    assert_eq!(value["error"]["current_version"], "26.825.50000");
    assert_eq!(value["error"]["min_version"], "26.825.51511");
}

#[tokio::test]
async fn models_should_allow_cli_at_its_configured_min() {
    let request = Request::get("/v1/models")
        .header(AUTHORIZATION, "Bearer sk_models_test")
        .header("user-agent", "codex_cli_rs/0.40.0 (Linux; x86_64)")
        .body(Body::empty())
        .expect("build models request");
    let response = api_router(ModelsExecution::with_cli_min())
        .await
        .oneshot(request)
        .await
        .expect("list models response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn models_should_leave_unknown_clients_unrestricted() {
    let request = Request::get("/v1/models")
        .header(AUTHORIZATION, "Bearer sk_models_test")
        .header("user-agent", "curl/8.14.1")
        .body(Body::empty())
        .expect("build models request");
    let response = api_router(ModelsExecution::with_cli_min())
        .await
        .oneshot(request)
        .await
        .expect("list models response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn models_should_encode_provider_profiles_for_current_codex_clients() {
    let response = api_router(ModelsExecution::with_profiles())
        .await
        .oneshot(authorized_request("/v1/models?client_version=0.145.0"))
        .await
        .expect("list Codex models response");
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read Codex models body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("models JSON");
    let model = &value["models"][0];

    assert_eq!(
        value
            .as_object()
            .map(|catalog| catalog.keys().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["models"])
    );
    assert_eq!(model["slug"], "grok-4.5");
    assert_eq!(model["default_reasoning_level"], "medium");
    assert_eq!(model["supports_reasoning_summary_parameter"], true);
    assert_eq!(model["default_reasoning_summary"], "auto");
    assert_eq!(model["context_window"], 500_000);
    assert_eq!(model["max_context_window"], 900_000);
    assert_eq!(model["apply_patch_tool_type"], "freeform");
    assert_eq!(model["additional_speed_tiers"], serde_json::json!(["fast"]));
    assert_eq!(
        model["service_tiers"],
        serde_json::json!([{
            "id": "priority",
            "name": "Fast",
            "description": "Route the request through Codex fast mode."
        }])
    );
    assert_eq!(
        model["supported_reasoning_levels"],
        serde_json::json!([
            {
                "effort": "low",
                "description": "Fast responses with lighter reasoning"
            },
            {
                "effort": "medium",
                "description": "Balances speed and reasoning depth for everyday tasks"
            },
            {
                "effort": "high",
                "description": "Greater reasoning depth for complex problems"
            },
            {
                "effort": "xhigh",
                "description": "Extra high reasoning depth for complex problems"
            }
        ])
    );
}

#[tokio::test]
async fn models_should_keep_reasoning_effort_independent_from_summary_support() {
    for summary in [None, Some(false), Some(true)] {
        let mut presentation = ModelPresentation::default()
            .with_reasoning(Some("low".into()), vec!["low".into(), "high".into()]);
        if let Some(summary) = summary {
            presentation = presentation.with_reasoning_summary(summary);
        }
        let response = api_router(ModelsExecution::with_presentation(presentation))
            .await
            .oneshot(authorized_request("/v1/models?client_version=0.166.0"))
            .await
            .expect("Codex catalog response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let model = &value["models"][0];
        assert_eq!(model["default_reasoning_level"], "low");
        assert_eq!(model["supported_reasoning_levels"][1]["effort"], "high");
        assert_eq!(
            model["supports_reasoning_summary_parameter"],
            summary.unwrap_or(false)
        );
        assert_eq!(
            model["default_reasoning_summary"],
            if summary == Some(true) {
                "auto"
            } else {
                "none"
            }
        );
    }
}

#[tokio::test]
async fn models_should_preserve_independent_and_unknown_context_windows() {
    for (context_window, max_context_window) in [
        (Some(272_000), Some(872_000)),
        (Some(272_000), None),
        (None, Some(872_000)),
        (None, None),
    ] {
        let presentation = ModelPresentation::default()
            .with_context_window_tokens(context_window)
            .with_max_context_window_tokens(max_context_window);
        let response = api_router(ModelsExecution::with_presentation(presentation))
            .await
            .oneshot(authorized_request("/v1/models?client_version=0.145.0"))
            .await
            .expect("list Codex models response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read Codex models body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("models JSON");
        let model = &value["models"][0];

        assert_eq!(
            model.get("context_window"),
            Some(&serde_json::json!(context_window)),
        );
        assert_eq!(
            model.get("max_context_window"),
            Some(&serde_json::json!(max_context_window)),
        );
    }
}

#[tokio::test]
async fn models_should_keep_the_codex_contract_when_profiles_are_empty() {
    for request in authenticated_model_requests("/v1/models?client_version=0.145.0") {
        let response = api_router(ModelsExecution::new())
            .await
            .oneshot(request)
            .await
            .expect("list empty Codex models response");
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read empty Codex models body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("Codex models JSON");

        assert_eq!(value, serde_json::json!({ "models": [] }));
    }
}

#[tokio::test]
async fn models_with_provider_profiles_should_keep_the_openai_list_contract() {
    for request in authenticated_model_requests("/v1/models") {
        let response = api_router(ModelsExecution::with_profiles())
            .await
            .oneshot(request)
            .await
            .expect("list compatible models response");
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read compatible models body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("models JSON");

        assert_eq!(
            value,
            serde_json::json!({
                "object": "list",
                "data": [
                    {"id":"model-a","object":"model","created":1700000000_i64,"owned_by":"gateway"},
                    {"id":"model-b","object":"model","created":1700000000_i64,"owned_by":"gateway"}
                ]
            })
        );
    }
}

#[tokio::test]
async fn model_detail_should_keep_the_official_path_id_contract() {
    for request in authenticated_model_requests("/v1/models/model-a") {
        let response = api_router(ModelsExecution::new())
            .await
            .oneshot(request)
            .await
            .expect("model detail response");

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("model body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("model JSON");
        assert_eq!(value["id"], "model-a");
        assert_eq!(value["object"], "model");
    }
}

#[tokio::test]
async fn model_detail_should_hide_unknown_models() {
    let response = api_router(ModelsExecution::new())
        .await
        .oneshot(authorized_request("/v1/models/model-private"))
        .await
        .expect("unknown model response");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn models_should_authenticate_before_applying_the_version_gate() {
    let response = api_router(ModelsExecution::with_cli_min())
        .await
        .oneshot(
            Request::get("/v1/models")
                .header("user-agent", "codex_cli_rs/0.1.0 (Linux; x86_64)")
                .body(Body::empty())
                .expect("build unauthenticated request"),
        )
        .await
        .expect("unauthenticated models response");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn anthropic_menu_and_detail_hide_non_messages_models() {
    let execution = Arc::new(ModelsExecution {
        client: authenticated_client("sk_models_test"),
        presentation: None,
        native: Some(Ok(vec![])),
        requested_versions: Mutex::default(),
    });
    let router = api_router(execution).await;
    for (path, expected) in [
        ("/v1/models", StatusCode::OK),
        ("/v1/models/model-a", StatusCode::NOT_FOUND),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header("x-api-key", "sk_models_test")
                    .header("anthropic-version", "2023-06-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        if expected == StatusCode::OK {
            assert_eq!(body["data"], serde_json::json!([]));
        }
    }
    let response = router
        .oneshot(authorized_request("/v1/models/model-a"))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "generic OpenAI catalog remains independent"
    );
}

struct FallbackModelsProvider;

#[async_trait::async_trait]
impl gateway_core::engine::provider::Provider for FallbackModelsProvider {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn catalog_generation(&self) -> gateway_core::routing::ProviderCatalogGeneration {
        gateway_core::routing::ProviderCatalogGeneration::default()
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<
        Vec<gateway_core::routing::ProviderModelCapabilities>,
        gateway_core::error::ProviderError,
    > {
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        _: gateway_core::engine::provider::ProviderRequest,
        _: gateway_core::engine::AttemptContext,
    ) -> Result<gateway_core::engine::provider::ProviderStream, gateway_core::error::ProviderError>
    {
        panic!("model discovery must not execute a generation request")
    }
}

fn retired_route_models_execution(mixed_sources: bool) -> Arc<dyn ExecutionService> {
    use std::{
        collections::{BTreeMap, BTreeSet},
        num::NonZeroU32,
        time::Duration,
    };

    use gateway_core::{
        account::{AccountSelectionPolicy, ProviderAccountId, RotationStrategy},
        engine::{execution::DefaultExecutionService, provider::ProviderRegistry},
        operation::OperationKind,
        policy::{ClientApiKeyId, ClientPolicy, PlaintextClientApiKey, RateLimits},
        routing::{
            ClientRoutingScope, ConfigRevision, FrozenAccountScope, ModelCapabilities,
            ProviderKind, ProviderModel, RuntimeAccount, RuntimeAccountDirectory, RuntimeSnapshot,
            UpstreamModelId,
        },
        runtime::RuntimeSnapshotHandle,
    };

    let provider = ProviderKind::new("openai").unwrap();
    let mut accounts = BTreeMap::from([(
        ProviderAccountId::new("acct_retired_route").unwrap(),
        RuntimeAccount::new(provider.clone(), BTreeSet::new())
            .with_excel_models(BTreeSet::from(["model-a".to_owned()])),
    )]);
    if mixed_sources {
        accounts.insert(
            ProviderAccountId::new("acct_native_route").unwrap(),
            RuntimeAccount::new(provider.clone(), BTreeSet::new()),
        );
    }
    let directory = Arc::new(RuntimeAccountDirectory::new(accounts));
    let scope = Arc::new(FrozenAccountScope::new(
        directory.clone(),
        ClientRoutingScope::all_accounts(),
    ));
    let capabilities = ModelCapabilities::new([OperationKind::Generate].into(), None)
        .with_generation_protocol("openai")
        .with_translated_generation_protocols(["anthropic"]);
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        vec![provider.clone()],
        ["model-a", "model-b"]
            .into_iter()
            .map(|model| {
                ProviderModel::new(
                    provider.clone(),
                    UpstreamModelId::new(model).unwrap(),
                    capabilities.clone(),
                )
                .with_presentation(ModelPresentation::default())
            })
            .collect(),
        vec![ClientPolicy::new(
            ClientApiKeyId::new("key_models_routes").unwrap(),
            PlaintextClientApiKey::new("sk_models_test").unwrap(),
            scope,
            true,
            RateLimits::unlimited(),
        )],
    )
    .unwrap()
    .with_account_directory(directory)
    .with_model_mappings(BTreeMap::from([(
        "alias-a".to_owned(),
        "model-a".to_owned(),
    )]));
    Arc::new(DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(super::UnusedExecutionStore),
        ProviderRegistry::new([
            Arc::new(FallbackModelsProvider) as Arc<dyn gateway_core::engine::provider::Provider>
        ])
        .unwrap(),
        Arc::new(super::UnusedAdmissions),
        Arc::new(super::UnusedCircuits),
        Arc::new(super::UnusedContinuation),
        Arc::new(super::IgnoredClientApiKeyUsage),
    ))
}

async fn assert_retired_route_http_catalog(protocol: &str) {
    for mixed_sources in [false, true] {
        let router = api_router(retired_route_models_execution(mixed_sources)).await;
        let request = |path: &str| {
            let request = Request::get(path);
            let request = if protocol == "anthropic" {
                request.header("x-api-key", "sk_models_test")
            } else {
                request.header(AUTHORIZATION, "Bearer sk_models_test")
            };
            request.body(Body::empty()).unwrap()
        };
        let path = if protocol == "codex" {
            "/v1/models?client_version=0.166.0"
        } else {
            "/v1/models"
        };
        let response = router.clone().oneshot(request(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{protocol}");
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let (collection, field) = if protocol == "codex" {
            ("models", "slug")
        } else {
            ("data", "id")
        };
        let mut ids = body[collection]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model[field].as_str().unwrap())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let expected = if mixed_sources {
            vec!["alias-a", "model-a", "model-b"]
        } else {
            vec!["model-b"]
        };
        assert_eq!(ids, expected, "{protocol}, mixed sources: {mixed_sources}");

        if protocol != "codex" {
            for model in ["model-a", "alias-a", "model-b"] {
                let response = router
                    .clone()
                    .oneshot(request(&format!("/v1/models/{model}")))
                    .await
                    .unwrap();
                let expected = if mixed_sources || model == "model-b" {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                };
                assert_eq!(
                    response.status(),
                    expected,
                    "{protocol}, {model}, mixed sources: {mixed_sources}"
                );
            }
        }
    }
}

#[tokio::test]
async fn retired_excel_routes_do_not_leak_into_openai_http_catalog() {
    assert_retired_route_http_catalog("openai").await;
}

#[tokio::test]
async fn retired_excel_routes_do_not_leak_into_codex_fallback_http_catalog() {
    assert_retired_route_http_catalog("codex").await;
}

#[tokio::test]
async fn retired_excel_routes_do_not_leak_into_anthropic_http_catalog() {
    assert_retired_route_http_catalog("anthropic").await;
}

#[tokio::test]
async fn required_codex_client_rejects_unknown_clients_before_openai_only_dispatch() {
    let router = api_router(ModelsExecution::with_codex_policy(true, None, None)).await;
    for (method, path) in [
        ("GET", "/v1/models"),
        ("POST", "/v1/responses"),
        ("POST", "/v1/chat/completions"),
        ("POST", "/v1/messages"),
    ] {
        let result = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(AUTHORIZATION, "Bearer sk_models_test")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::FORBIDDEN, "{path}");
    }
    // 即使 Key 只绑定 OpenAI，GenAI 也先按原生协议检查请求，不在入口做 Codex 拒绝。
    let response = router
        .oneshot(
            Request::post("/v1beta/models/model-a:generateContent")
                .header(AUTHORIZATION, "Bearer sk_models_test")
                .header("content-type", "application/json")
                .body(Body::from("{"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let result: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 2048).await.unwrap()).unwrap();
    assert_eq!(result["error"]["status"], "INVALID_ARGUMENT");
}
