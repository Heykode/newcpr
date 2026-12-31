use gateway_core::diagnostics::{StreamCapture, TraceContext, diagnostic_json};

use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::{StreamExt, TryStreamExt};
use gateway_protocol::openai::{
    X_OPENAI_MEMGEN_REQUEST_HEADER,
    events::{self, retry_after_seconds_from_body},
    sse::{SseEventDecoder, SseFrame},
};
use reqwest::{
    Client, Response as ReqwestResponse,
    header::{CONTENT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderValue, TRANSFER_ENCODING},
};
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::handshake::client::generate_key;

use crate::transport::{
    catalog::{CodexModelCatalogSnapshot, catalog_etag, parse_codex_model_catalog},
    diagnostics::CodexUpstreamSendPhase,
    endpoints::{CODEX_RESPONSES_PATH, endpoint_url},
    headers::{core_http_response_headers, websocket_header_pairs},
    profile::CodexWireProfileState,
    protocol::{
        responses::{
            CodexResponsesRequest, HistoryProtocol, TransportRequirement, encode_request_body,
            transport_requirement,
        },
        websocket::{
            websocket_audit_artifact_from_attempt, websocket_connection_limit_failure,
            websocket_payload_audit_snapshot, websocket_response_create_payload_text,
        },
    },
    request::normalize_generate_upstream_body,
    response_meta,
    websocket::{
        CodexWebSocketConnection, CodexWebSocketExchangeError, CodexWebSocketPool,
        CodexWebSocketPoolKey, DEFAULT_FAST_PATH_BUDGET_MS, PreviousResponseUnavailableReason,
        WebSocketFastPath, WebSocketOriginBreaker, execute_prepared_response_create_request_stream,
        post_send_ambiguous, prepare_response_create_request_with_pool, websocket_audit_dir,
        write_websocket_audit_artifact_from_env_with_timezone,
    },
};

use super::client::*;
use super::client_projection::{BodyProjection, WebSocketProjection};
use super::response_stream::{ResponseChunk, ResponseStream};

impl CodexBackendClient {
    /// 构造客户端。
    pub fn new(
        client: Client,
        base_url: impl Into<String>,
        profile: CodexWireProfileState,
    ) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            privacy: None,
            routing_affinity: None,
            fedramp_routing: false,
            connection_budget: None,
            session_proxy: None,
            default_client: client.clone(),
            uses_deployment_client: false,
            client,
            websocket_origin_key: websocket_origin_key(&base_url),
            outbound_proxy: None,
            egress_key: String::new(),
            egress_runtime: None,
            egress_route: None,
            egress_account: None,
            attempt_pinned: false,
            recovery_route: None,
            forced_pool_key: None,
            request_tuning: None,
            timezone: gateway_core::time::DeploymentTimeZone::default(),
            base_url,
            profile,
            websocket_pool: None,
            websocket_origin_breaker: WebSocketOriginBreaker::default(),
        }
    }

    /// 为 Responses WebSocket 请求启用连接池。
    pub fn with_websocket_pool(mut self, pool: Arc<CodexWebSocketPool>) -> Self {
        self.websocket_pool = Some(pool);
        self
    }

    /// 驱逐指定账号的 Responses WebSocket 池连接。
    pub async fn evict_websocket_account(&self, account_id: &str) {
        if let Some(pool) = &self.websocket_pool {
            pool.evict_account(account_id).await;
        }
    }

    /// 发送 Responses SSE 请求并返回 live SSE 流（HTTP SSE fallback）。
    pub(crate) async fn create_response_stream_http_sse(
        &self,
        upstream_request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
    ) -> CodexClientResult<CodexBackendStreamingResponse> {
        let mut response = self
            .send_response_http_sse(upstream_request, context)
            .await?;
        if let Some(lease) = self.session_proxy_lease() {
            response.body = ResponseStream::new(response.body.into_chunks().map(move |item| {
                // A response can outlive the caller's prepared client.
                let _hold = &lease;
                item
            }));
        }
        Ok(response)
    }

    async fn send_response_http_sse(
        &self,
        upstream_request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
    ) -> CodexClientResult<CodexBackendStreamingResponse> {
        if let (Some(pool), Some(connection_id)) = (
            &self.websocket_pool,
            upstream_request
                .downstream_websocket_connection_id
                .as_deref(),
        ) {
            pool.release_downstream_connections(connection_id).await;
        }
        let profile = self.profile.snapshot();
        let mut headers = self.request_headers_for_http_response(
            &profile,
            upstream_request,
            context.with_request(upstream_request),
        )?;
        let endpoint = endpoint_url(&self.base_url, CODEX_RESPONSES_PATH);
        if let Some(affinity) = &self.routing_affinity {
            affinity.apply(&endpoint, &mut headers);
        }
        let compressed = !upstream_request
            .oauth_guardian_role()
            .is_some_and(gateway_protocol::openai::CodexGuardianRole::uses_sampler_transport);
        // 在异步压缩与发送前归还借用字段，重试只读取原始请求。
        let (body, trace) = {
            let mut projection = BodyProjection::new(upstream_request);
            let body = projection.body.as_object_mut().expect("Responses body");
            normalize_generate_upstream_body(body, &mut projection.edits);
            if body.get("stream") != Some(&serde_json::Value::Bool(true)) {
                projection
                    .edits
                    .set("", body, "stream", serde_json::Value::Bool(true));
            }
            if !body.contains_key("store") {
                projection
                    .edits
                    .set("", body, "store", serde_json::Value::Bool(false));
            }
            super::client_projection::project_context(
                &mut projection.body,
                Some(&profile),
                super::qx_application::correlation_scope(projection.original, context),
                projection.original.guardian_role,
                &mut projection.edits,
                &mut projection.privacy,
                self.privacy.as_ref().map(|(_, token, _)| token),
            )?;
            self.apply_privacy(
                &mut projection.body,
                &mut headers,
                Some(&mut projection.privacy),
            )?;
            if compressed {
                headers.insert(CONTENT_ENCODING, HeaderValue::from_static("zstd"));
            }
            // 最后一次改写后再排序，避免上下文、隐私规则或压缩头改变顺序
            if !profile.passthrough {
                headers = core_http_response_headers(&headers);
            }
            let upstream_body = projection.body.as_object_mut().ok_or_else(|| {
                CodexClientError::Privacy(gateway_core::settings::privacy::PrivacyError {
                    rule_index: 0,
                    reason: "请求正文必须是对象",
                })
            })?;
            crate::compat::normalize_codex_outbound_input(
                upstream_body,
                projection.original.account_switched,
                Some(&mut projection.input_edits),
            );
            let trace = context
                .trace
                .cloned()
                .unwrap_or_default()
                .exchange("http_sse");
            trace.headers(
                "upstream.request.headers",
                serde_json::json!({
                    "method": "POST",
                    "endpoint": CODEX_RESPONSES_PATH,
                }),
                headers
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_bytes())),
            );
            super::evidence::record_outbound(
                &trace,
                "provider.request.outbound",
                upstream_body,
                "http_sse",
                &headers,
            );
            let encoded = encode_request_body(&projection.body, projection.body.as_object())
                .map_err(CodexClientError::RequestBodyEncode)?;
            (encoded, trace)
        };
        trace.capture_request("upstream.request.body", &body);
        let body = if compressed {
            compress_request_body(body)
                .await
                .map_err(CodexClientError::RequestCompression)?
        } else {
            body
        };
        let headers_started_at = Instant::now();
        // 建流与读取错误正文共用截止时间，不给成功的 SSE 设置总时限。
        let deadline = tokio::time::Instant::now() + UPSTREAM_STREAM_IDLE_TIMEOUT;
        let send = self.send_profiled(&profile, false, |client| {
            client.post(endpoint).headers(headers).body(body)
        });
        let response = tokio::time::timeout_at(deadline, send)
            .await
            .map_err(|source| CodexClientError::StreamSetupTimeout {
                timeout: UPSTREAM_STREAM_IDLE_TIMEOUT,
                source,
                headers: None,
            })??;
        let upstream_headers_ms = elapsed_duration_millis(headers_started_at.elapsed());
        let http_version = http_version_name(response.version()).to_string();
        let status = response.status();
        trace.headers(
            "upstream.response.headers",
            serde_json::json!({
                "status": status.as_u16(), "httpVersion": http_version,
                "headersMs": upstream_headers_ms,
            }),
            response
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
        );
        let diagnostics = response_meta::diagnostics(Some(status.as_u16()), response.headers());
        let turn_state = response_meta::turn_state(response.headers());
        let set_cookie_headers = response_meta::set_cookie_headers(response.headers());
        let rate_limit_headers = response_meta::rate_limit_headers(response.headers());
        let rate_limit_observed_at = std::time::SystemTime::now();
        let response_metadata = response_meta::response_metadata(response.headers());
        let retry_after_seconds = retry_after_seconds(response.headers(), None);
        let transport_metrics = CodexTransportMetrics {
            upstream_headers_ms: Some(upstream_headers_ms),
            http_version: Some(http_version),
            ..CodexTransportMetrics::default()
        };

        if !status.is_success() {
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .map(|value| value.as_bytes().to_vec());
            let raw_body =
                match tokio::time::timeout_at(deadline, read_error_response_body(response)).await {
                    Ok(Ok(body)) => body,
                    Ok(Err(source)) => {
                        return Err(CodexClientError::ErrorBodyRead {
                            source,
                            status,
                            diagnostics: Box::new(diagnostics),
                            transport: CodexBackendTransport::HttpSse,
                            transport_metrics: Box::new(transport_metrics),
                        });
                    }
                    Err(source) => {
                        return Err(CodexClientError::StreamSetupTimeout {
                            timeout: UPSTREAM_STREAM_IDLE_TIMEOUT,
                            source,
                            headers: Some(Box::new(CodexStreamSetupHeaders {
                                diagnostics,
                                response_metadata,
                                transport_metrics,
                            })),
                        });
                    }
                };
            trace.capture("upstream.error.body", &raw_body);
            let body = String::from_utf8_lossy(&raw_body).into_owned();
            let retry_after_seconds =
                retry_after_seconds.or_else(|| retry_after_seconds_from_body(&body));
            return Err(CodexClientError::Upstream {
                status,
                body,
                client_response: Some(Box::new(CodexClientVisibleUpstreamResponse::new(
                    status,
                    content_type,
                    response_metadata.client_headers,
                    raw_body,
                ))),
                retry_after_seconds,
                diagnostics: Box::new(diagnostics),
                set_cookie_headers,
                rate_limit_headers,
                transport: CodexBackendTransport::HttpSse,
                transport_metrics: Box::new(transport_metrics),
                send_phase: CodexUpstreamSendPhase::AfterPayload,
            });
        }

        let rate_limit_updates = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let final_chunk = response
            .headers()
            .get(TRANSFER_ENCODING)
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"chunked"))
            .then(HttpFinalChunk::default);
        let body = observe_http_sse_rate_limits(
            http_sse_stream(response, trace, final_chunk.clone()),
            Arc::clone(&rate_limit_updates),
        );
        Ok(CodexBackendStreamingResponse {
            automatic_continuation: false,
            routing_affinity: None,
            final_chunk,
            body,
            transport: CodexBackendTransport::HttpSse,
            websocket_connection_id: None,
            turn_state,
            set_cookie_headers,
            rate_limit_headers,
            rate_limit_updates: Some(rate_limit_updates),
            rate_limit_observed_at,
            response_metadata_updates: None,
            websocket_pool_decision: None,
            diagnostics,
            response_metadata,
            transport_metrics,
            connection_local_continuation: false,
        })
    }

    pub async fn create_response_stream_with_pool_account(
        &self,
        request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        pool_account_id: Option<&str>,
    ) -> CodexClientResult<CodexBackendStreamingResponse> {
        let prepared = self
            .prepare_response_transport_with_pool_account(request, context, pool_account_id)
            .await?;
        self.create_response_stream_with_prepared(request, context, prepared)
            .await
    }

    /// 在发送 payload 前完成 transport 选择和可取消的 WebSocket opening。
    #[doc(hidden)]
    pub(crate) async fn prepare_response_transport_with_pool_account(
        &self,
        request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        pool_account_id: Option<&str>,
    ) -> CodexClientResult<PreparedResponseTransport> {
        let mut client = self.clone();
        if let Some(pinned) = self.recovery_route.as_ref().and_then(|pin| pin.get()) {
            client.profile = pinned.profile.clone();
            client.egress_route = pinned.egress.clone();
            client.forced_pool_key = pinned.pool_key.clone();
            client.attempt_pinned = true;
            if let Some((runtime, account)) = client
                .egress_runtime
                .as_ref()
                .zip(client.egress_account.as_ref())
            {
                runtime.check_account(account.id())?;
            }
            if let Some(route) = &client.egress_route {
                client
                    .egress_runtime
                    .as_ref()
                    .ok_or(super::egress::CodexEgressError::Unavailable)?
                    .check(route)?;
            }
        } else {
            client.profile = self.profile.frozen();
            client.prepare_egress_attempt(
                request,
                context.with_request(request),
                pool_account_id,
            )?;
            if let Some(pin) = &self.recovery_route {
                let _ = pin.set(RecoveryAttemptRoute {
                    profile: client.profile.clone(),
                    egress: client.egress_route.clone(),
                    pool_key: client.forced_pool_key.clone(),
                });
            }
        }
        let mut prepared = client
            .prepare_response_transport_inner(request, context, pool_account_id)
            .await?;
        prepared.attempt_client = Some(Box::new(client));
        Ok(prepared)
    }

    async fn prepare_response_transport_inner(
        &self,
        request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        pool_account_id: Option<&str>,
    ) -> CodexClientResult<PreparedResponseTransport> {
        let requirement = transport_requirement(request);
        context.trace.cloned().unwrap_or_default().record(
            "transport.preparing",
            serde_json::json!({
                "requirement": requirement.as_str(),
            }),
        );
        if requirement == TransportRequirement::HttpRequired {
            return Ok(PreparedResponseTransport {
                attempt_client: None,
                requirement,
                route: PreparedResponseRoute::Http,
                metrics: CodexTransportMetrics {
                    decision: Some(CodexTransportDecision::HttpRequired),
                    ..CodexTransportMetrics::default()
                },
            });
        }

        // Freeze body-dependent routing before moving the request into the temporary frame.
        let can_reduce_history = requirement == TransportRequirement::NewChain
            && (request.stream() || request.history_protocol == HistoryProtocol::Chat)
            && !request.websocket_frame
            && request.downstream_websocket_connection_id.is_none();

        let conversation_id = request
            .local_conversation_id
            .as_deref()
            .or(request.previous_response_id())
            .map(str::to_owned);
        let WebSocketProjection {
            projection,
            frame: websocket_request,
        } = &mut WebSocketProjection::new(request);
        let request = &*projection.original;
        let context = context.with_request(request);
        let start_ms = now_unix_timestamp_millis().to_string();
        project_websocket_request(websocket_request, &start_ms, &mut projection.edits);
        let profile = self.profile.snapshot();
        super::qx_application::project_response_copy(
            websocket_request,
            context,
            Some(&profile),
            &mut projection.edits,
            &mut projection.privacy,
            self.privacy.as_ref().map(|(_, token, _)| token),
        )?;
        let mut headers =
            self.request_headers_for_websocket_response(&profile, websocket_request, context)?;
        if let Some(affinity) = &self.routing_affinity {
            affinity.apply(
                &endpoint_url(&self.base_url, CODEX_RESPONSES_PATH),
                &mut headers,
            );
        }
        let original_headers = self.privacy.as_ref().map(|_| headers.clone());
        projection.body = serde_json::Value::Object(std::mem::take(websocket_request.body_mut()));
        self.apply_privacy(
            &mut projection.body,
            &mut headers,
            Some(&mut projection.privacy),
        )?;
        if !projection.body.is_object() {
            return Err(CodexClientError::Privacy(
                gateway_core::settings::privacy::PrivacyError {
                    rule_index: 0,
                    reason: "WS 请求正文必须是对象",
                },
            ));
        }
        if let serde_json::Value::Object(fields) = projection.body.take() {
            *websocket_request.body_mut() = fields;
        }
        let mut websocket_create = CodexWebSocketConnection::response_create_opening(
            &self.base_url,
            &generate_key(),
            websocket_header_pairs(&headers, !profile.passthrough),
            websocket_request,
        );
        websocket_create.connection.outbound_proxy = self.outbound_proxy.clone();
        websocket_create.connection.session_proxy = self
            .session_proxy_lease()
            .map(super::session_proxy::SessionProxyHold);
        websocket_create.connection.egress_source =
            self.egress_route.as_ref().map(|route| route.source);
        context.trace.cloned().unwrap_or_default().headers(
            "upstream.request.headers",
            serde_json::json!({"transport": "websocket", "phase": "prepared_opening"}),
            websocket_create
                .connection()
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
        );
        let mut connection_profile = websocket_connection_profile(&headers);
        append_privacy_connection_profile(
            &mut connection_profile,
            &headers,
            original_headers.as_ref(),
        );
        let pool_key = self.websocket_pool_key(
            request,
            context,
            pool_account_id,
            conversation_id.as_deref(),
            &connection_profile,
            websocket_create.connection.headers(),
        );
        let pool_log_context = pool_key.as_ref().map(WebSocketPoolLogContext::from_key);
        if pool_key.is_none()
            && let (Some(pool), Some(connection_id)) = (
                &self.websocket_pool,
                request.downstream_websocket_connection_id.as_deref(),
            )
        {
            pool.release_downstream_connections(connection_id).await;
        }
        let downstream_cancellation = context
            .response_control
            .and_then(|control| control.connection_cancellation());
        let pool = self
            .websocket_pool
            .as_deref()
            .zip(pool_key)
            .map(|(pool, key)| (pool, key, downstream_cancellation));
        let fast_path_budget = match requirement {
            TransportRequirement::PersistedContinuation | TransportRequirement::NewChain => {
                Some(self.websocket_pool.as_deref().map_or(
                    Duration::from_millis(DEFAULT_FAST_PATH_BUDGET_MS),
                    CodexWebSocketPool::fast_path_budget,
                ))
            }
            TransportRequirement::ExplicitWebSocketWarmup
            | TransportRequirement::WebSocketNewChain
            | TransportRequirement::ExactWebSocketContinuation
            | TransportRequirement::ExternalUnknown => None,
            TransportRequirement::HttpRequired => None,
        };
        let prepare_started_at = Instant::now();
        let mut prepared = prepare_response_create_request_with_pool(
            &websocket_create,
            pool,
            &self.websocket_origin_breaker,
            &self.websocket_origin_key,
            fast_path_budget,
            requirement.requires_websocket(),
            (self.request_tuning().websocket_stream_idle_timeout_ms != 0).then(|| {
                std::time::Duration::from_millis(
                    self.request_tuning().websocket_stream_idle_timeout_ms,
                )
            }),
            self.connection_budget.clone(),
            can_reduce_history.then_some(&*websocket_request),
        )
        .await;
        if let Ok(WebSocketFastPath::Ready(socket)) = &mut prepared {
            socket.prepare_continuation(
                can_reduce_history.then_some(websocket_request),
                &mut projection.prefix,
                requirement == TransportRequirement::ExactWebSocketContinuation
                    && request.defer_failed_continuation,
            );
        }
        crate::compat::normalize_codex_outbound_input(
            websocket_request.body_mut(),
            request.account_switched,
            Some(&mut projection.input_edits),
        );
        let prepared = match prepared {
            Ok(WebSocketFastPath::Ready(prepared)) => prepared,
            Ok(WebSocketFastPath::Missed {
                preconnect_continues,
            }) => {
                let decision = CodexTransportDecision::Http2WebSocketBudgetExhausted;
                let wait_ms = elapsed_duration_millis(prepare_started_at.elapsed());
                context.trace.cloned().unwrap_or_default().record(
                    "transport.fallback",
                    serde_json::json!({
                        "to": "http_sse", "reason": "websocket_fast_path_budget",
                        "requirement": requirement.as_str(), "decision": decision.as_str(),
                        "waitMs": wait_ms, "preconnectContinues": preconnect_continues,
                    }),
                );
                return Ok(PreparedResponseTransport {
                    attempt_client: None,
                    requirement,
                    route: PreparedResponseRoute::Http,
                    metrics: CodexTransportMetrics {
                        decision: Some(decision),
                        ws_connect_ms: None,
                        transport_decision_wait_ms: Some(wait_ms),
                        ..CodexTransportMetrics::default()
                    },
                });
            }
            Err(error)
                if requirement.allows_pre_send_http_fallback()
                    && let Some(decision) = local_http_fallback_decision(&error) =>
            {
                let wait_ms = elapsed_duration_millis(prepare_started_at.elapsed());
                context.trace.cloned().unwrap_or_default().record(
                    "transport.fallback", serde_json::json!({
                        "to": "http_sse", "reason": "websocket_pre_send_failure",
                        "requirement": requirement.as_str(), "decision": decision.as_str(),
                        "waitMs": wait_ms,
                        "detail": diagnostic_json(&serde_json::json!({"message": error.to_string()})),
                    }),
                );
                return Ok(PreparedResponseTransport {
                    attempt_client: None,
                    requirement,
                    route: PreparedResponseRoute::Http,
                    metrics: CodexTransportMetrics {
                        decision: Some(decision),
                        ws_connect_ms: None,
                        transport_decision_wait_ms: Some(wait_ms),
                        ..CodexTransportMetrics::default()
                    },
                });
            }
            Err(error) => return Err(websocket_exchange_error_to_client_error(error)),
        };
        // 租用或握手完成后更新发送时间，后置投影改写过的值保留
        if let Some(stamp) = websocket_request
            .body_mut()
            .get_mut("client_metadata")
            .and_then(|m| {
                m.get_mut(super::client::X_CODEX_WS_STREAM_REQUEST_START_MS_CLIENT_METADATA_KEY)
            })
            && stamp.as_str() == Some(&start_ms)
        {
            *stamp = serde_json::Value::String(now_unix_timestamp_millis().to_string());
        }
        super::evidence::record_outbound(
            &context.trace.cloned().unwrap_or_default(),
            "provider.request.outbound",
            websocket_request.body(),
            "websocket",
            &headers,
        );
        let payload = match websocket_response_create_payload_text(websocket_request) {
            Ok(payload) => payload,
            Err(error) => {
                prepared.discard().await;
                return Err(CodexClientError::WebSocketEncode(error));
            }
        };
        let websocket_create = websocket_create.with_payload(payload.into());
        // 审计未启用时跳过 artifact 构造：payload 快照会深拷贝整个请求 body，
        // 且位于首字节前的关键路径上。
        if websocket_audit_dir().is_some() {
            let artifact = websocket_audit_artifact_from_attempt(
                requirement,
                websocket_create.connection().opening_audit_snapshot(),
                websocket_payload_audit_snapshot(websocket_request),
            );
            if let Err(error) =
                write_websocket_audit_artifact_from_env_with_timezone(&artifact, self.timezone)
                    .await
            {
                tracing::warn!(error = %error, "Failed to write Codex WebSocket audit artifact");
            }
        }
        // 按最终出站帧的 UTF-8 字节数判断，握手上限只属于当前物理连接
        if let Some(limit) = prepared.max_message_bytes()
            && websocket_create.payload_text().len() > limit
        {
            let metrics = CodexTransportMetrics {
                decision: Some(CodexTransportDecision::Http2WebSocketMessageTooLarge),
                ws_connect_ms: prepared.connect_elapsed().map(elapsed_duration_millis),
                transport_decision_wait_ms: Some(elapsed_duration_millis(
                    prepared.decision_wait_elapsed(),
                )),
                ..CodexTransportMetrics::default()
            };
            prepared.discard().await;
            check_oversized_websocket_fallback(
                requirement,
                CodexWebSocketExchangeError::MessageTooLarge,
            )?;
            context.trace.cloned().unwrap_or_default().record(
                "transport.fallback",
                serde_json::json!({
                    "to": "http_sse", "reason": "websocket_message_too_large",
                    "requirement": requirement.as_str(), "limitBytes": limit,
                    "payloadBytes": websocket_create.payload_text().len(),
                }),
            );
            return Ok(PreparedResponseTransport {
                attempt_client: None,
                requirement,
                route: PreparedResponseRoute::Http,
                metrics,
            });
        }
        let decision = websocket_success_decision(requirement, &prepared);
        context.trace.cloned().unwrap_or_default().record(
            "transport.prepared",
            serde_json::json!({
                "decision": decision.as_str(),
                "requirement": requirement.as_str(),
                "connectMs": prepared.connect_elapsed().map(elapsed_duration_millis),
                "waitMs": elapsed_duration_millis(prepared.decision_wait_elapsed()),
            }),
        );
        let metrics = CodexTransportMetrics {
            decision: Some(decision),
            ws_connect_ms: prepared.connect_elapsed().map(elapsed_duration_millis),
            transport_decision_wait_ms: Some(elapsed_duration_millis(
                prepared.decision_wait_elapsed(),
            )),
            upstream_headers_ms: prepared.connect_elapsed().map(elapsed_duration_millis),
            first_event_ms: None,
            http_version: Some("HTTP/1.1".to_string()),
        };
        log_websocket_pool_decision(
            context,
            pool_account_id,
            pool_log_context.as_ref(),
            prepared.pool_decision(),
        );
        Ok(PreparedResponseTransport {
            attempt_client: None,
            requirement,
            route: PreparedResponseRoute::WebSocket(Box::new(PreparedWebSocketRoute {
                automatic_continuation: projection.prefix.is_some(),
                request: websocket_create,
                prepared,
            })),
            metrics,
        })
    }

    fn prepare_egress_attempt(
        &mut self,
        request: &CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        pool_account_id: Option<&str>,
    ) -> CodexClientResult<()> {
        use super::websocket::CodexWebSocketRouting;
        self.attempt_pinned = true;
        self.forced_pool_key = None;
        if let Some((runtime, account)) = self
            .egress_runtime
            .as_ref()
            .zip(self.egress_account.as_ref())
        {
            runtime.check_account(account.id())?;
        }
        if transport_requirement(request) == TransportRequirement::HttpRequired {
            self.egress_route = self
                .egress_runtime
                .as_ref()
                .zip(self.egress_account.as_ref())
                .map(|(runtime, account)| runtime.select(account))
                .transpose()?
                .flatten();
            return Ok(());
        }
        let headers = self.request_headers_for_websocket_response(
            &self.profile.snapshot(),
            request,
            context,
        )?;
        let profile_key = websocket_connection_profile(&headers);
        let opening_headers: Vec<_> = headers
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_owned(), value.to_owned()))
            })
            .collect();
        let original_key = self.websocket_pool_key(
            request,
            context,
            pool_account_id,
            request
                .local_conversation_id
                .as_deref()
                .or(request.previous_response_id()),
            &profile_key,
            &opening_headers,
        );
        let exact =
            transport_requirement(request) == TransportRequirement::ExactWebSocketContinuation;
        let runtime = self.egress_runtime.as_ref();
        if exact
            && let Some((pool, key)) = self.websocket_pool.as_ref().zip(original_key.as_ref())
            && let Some(owner) =
                pool.routing_owner(key, request.previous_response_id(), self.privacy.is_some())
            && let Some(routing) = &owner.routing
        {
            let mut selected = routing.egress.clone();
            if let Some(route) = &mut selected {
                route.continuation = true;
                runtime
                    .ok_or(super::egress::CodexEgressError::Unavailable)?
                    .check(route)?;
            }
            self.profile = CodexWireProfileState::new(routing.profile.clone());
            self.egress_route = selected;
            self.forced_pool_key = Some(owner);
            return Ok(());
        }
        self.egress_route = runtime
            .zip(self.egress_account.as_ref())
            .map(|(runtime, account)| runtime.select(account))
            .transpose()?
            .flatten();
        if let Some(route) = &self.egress_route {
            runtime
                .ok_or(super::egress::CodexEgressError::Unavailable)?
                .ensure_source_ready(route.source)?;
        }
        if let Some(mut key) = original_key {
            if let Some(route) = &self.egress_route {
                let suffix = if route.mode.is_fresh() {
                    format!(":fresh:{}", uuid::Uuid::new_v4())
                } else {
                    String::new()
                };
                key = key.with_egress_key(&format!(
                    "{}:ipv6:{}{suffix}",
                    self.egress_key,
                    route.key()
                ));
            }
            self.forced_pool_key = Some(
                key.with_routing(CodexWebSocketRouting {
                    account_id: self
                        .egress_account
                        .as_ref()
                        .map(|account| account.id().clone()),
                    profile: self.profile.snapshot(),
                    egress: self.egress_route.clone(),
                    original_egress_key: self.egress_key.clone(),
                }),
            );
        }
        Ok(())
    }

    async fn http_stream_with_metrics(
        &self,
        request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        metrics: CodexTransportMetrics,
    ) -> CodexClientResult<CodexBackendStreamingResponse> {
        let mut response = self
            .create_response_stream_http_sse(request, context)
            .await?;
        merge_preparation_metrics(&mut response.transport_metrics, metrics);
        Ok(response)
    }

    #[doc(hidden)]
    pub(crate) async fn create_response_stream_with_prepared(
        &self,
        request: &mut CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        prepared: PreparedResponseTransport,
    ) -> CodexClientResult<CodexBackendStreamingResponse> {
        let PreparedResponseTransport {
            requirement,
            route,
            metrics,
            attempt_client,
        } = prepared;
        let client = attempt_client.as_deref().unwrap_or(self);
        // 托管代理不使用普通出口运行时。只核对排队时的账号和出口，不重新选择代理。
        if client.session_proxy.is_some()
            && let Some((pool, key)) = client
                .websocket_pool
                .as_ref()
                .zip(client.forced_pool_key.as_ref())
        {
            pool.check_route(key)?;
        }
        if let Some((runtime, account)) = client
            .egress_runtime
            .as_ref()
            .zip(client.egress_account.as_ref())
        {
            runtime.check_account(account.id())?;
        }
        if let Some((runtime, route)) = client
            .egress_runtime
            .as_ref()
            .zip(client.egress_route.as_ref())
        {
            runtime.check(route)?;
        }
        context.trace.cloned().unwrap_or_default().record(
            "transport.selected",
            serde_json::json!({
                "decision": metrics.decision.map(|decision| decision.as_str()),
                "requirement": requirement.as_str(), "waitMs": metrics.transport_decision_wait_ms,
            }),
        );
        match route {
            PreparedResponseRoute::Http => {
                client
                    .http_stream_with_metrics(request, context, metrics)
                    .await
            }
            PreparedResponseRoute::WebSocket(route) => {
                let PreparedWebSocketRoute {
                    automatic_continuation,
                    request: websocket_request,
                    prepared,
                } = *route;
                let payload_bytes = websocket_request.payload_text().len();
                let exchange = execute_prepared_response_create_request_stream(
                    websocket_request,
                    prepared,
                    context.response_control.cloned(),
                    context
                        .trace
                        .cloned()
                        .unwrap_or_default()
                        .exchange("websocket"),
                )
                .await;
                let exchange = match exchange {
                    Err(error) if error.message_too_big_close() => {
                        // 上游已回复本次上传，HTTP 恢复不再占用发送前的建连窗口
                        if let Some(budget) = &client.connection_budget {
                            budget.complete();
                        }
                        check_oversized_websocket_fallback(requirement, error)?;
                        context.trace.cloned().unwrap_or_default().record(
                            "transport.fallback", serde_json::json!({
                                "to": "http_sse", "reason": "websocket_message_too_large", "closeCode": 1009,
                                "requirement": requirement.as_str(), "payloadBytes": payload_bytes,
                            }),
                        );
                        let mut metrics = metrics;
                        metrics.decision =
                            Some(CodexTransportDecision::Http2WebSocketMessageTooLarge);
                        return client
                            .http_stream_with_metrics(request, context, metrics)
                            .await;
                    }
                    result => result.map_err(websocket_exchange_error_to_client_error)?,
                };
                if let Some(budget) = &client.connection_budget {
                    budget.complete();
                }
                let mut boundary_reached = !requirement.allows_connection_restart();
                let body = exchange.body.into_chunks().map(move |frame| {
                    let mut frame = frame?;
                    frame.restore_large_json();
                    if !boundary_reached {
                        if let ResponseChunk::WebSocket(raw, Some(value)) = &frame {
                            boundary_reached = !crate::transport::protocol::responses::is_replaceable_response_prelude(value);
                            if boundary_reached && let Some(failure) = websocket_connection_limit_failure(raw, value) {
                                return Err(CodexWebSocketExchangeError::ConnectionLimitReached(Box::new(failure)));
                            }
                        } else { boundary_reached = true; }
                    }
                    Ok(frame)
                });
                Ok(CodexBackendStreamingResponse {
                    automatic_continuation,
                    final_chunk: None,
                    routing_affinity: exchange.routing_affinity,
                    body: ResponseStream::new(
                        body.map_err(|error| match error {
                            error @ CodexWebSocketExchangeError::ConnectionLimitReached(_) => error,
                            error => post_send_ambiguous(error),
                        })
                        .map_err(websocket_exchange_error_to_client_error),
                    ),
                    transport: CodexBackendTransport::WebSocket,
                    websocket_connection_id: Some(exchange.websocket_connection_id),
                    turn_state: exchange.turn_state,
                    set_cookie_headers: exchange.set_cookie_headers,
                    rate_limit_headers: exchange.rate_limit_headers,
                    rate_limit_observed_at: exchange.rate_limit_observed_at,
                    rate_limit_updates: Some(exchange.rate_limit_updates),
                    response_metadata_updates: Some(exchange.response_metadata_updates),
                    websocket_pool_decision: exchange.pool_decision,
                    diagnostics: exchange.diagnostics,
                    response_metadata: exchange.response_metadata,
                    transport_metrics: metrics,
                    connection_local_continuation: exchange.connection_local_continuation,
                })
            }
        }
    }

    fn websocket_pool_key(
        &self,
        request: &CodexResponsesRequest,
        context: CodexRequestContext<'_>,
        pool_account_id: Option<&str>,
        conversation_id: Option<&str>,
        connection_profile: &str,
        opening_headers: &[(String, String)],
    ) -> Option<CodexWebSocketPoolKey> {
        if let Some(key) = &self.forced_pool_key {
            return Some(
                key.clone()
                    .with_connection_profile(connection_profile)
                    .with_response_exclusions(opening_headers)
                    .with_downstream_connection_id(
                        request
                            .downstream_websocket_connection_id
                            .as_deref()
                            .unwrap_or_default(),
                    ),
            );
        }
        let account_id = pool_account_id.or(context.account_id)?;
        let conversation_id = conversation_id?;
        let mut key = CodexWebSocketPoolKey::new(&self.base_url, account_id, conversation_id)
            .with_client_scope(request.client_api_key_id.as_deref().unwrap_or_default())
            .with_egress_key(&self.egress_key)
            .with_connection_profile(connection_profile)
            .with_installation_id(context.installation_id)
            .with_response_exclusions(opening_headers)
            .with_fedramp_routing(self.fedramp_routing)
            .with_routing_affinity(self.routing_affinity.as_ref().map(|pin| pin.id()));
        if let Some(connection_id) = request.downstream_websocket_connection_id.as_deref() {
            key = key.with_downstream_connection_id(connection_id);
        }
        Some(key)
    }

    /// Client catalogs negotiate their version; background catalogs use the frozen profile.
    pub async fn fetch_models_with_context(
        &self,
        context: CodexRequestContext<'_>,
        client_version: Option<&str>,
    ) -> CodexClientResult<CodexModelCatalogSnapshot> {
        let endpoint = endpoint_url(&self.base_url, "codex/models");
        let profile = self.profile.snapshot();
        let headers = self.model_request_headers(&profile, context)?;
        const CATALOG_READ_IDLE: Duration = Duration::from_secs(30);
        let idle_timeout = |_| CodexClientError::StreamIdleTimeout {
            timeout: CATALOG_READ_IDLE,
        };
        let mut response = tokio::time::timeout(
            CATALOG_READ_IDLE,
            self.send_profiled(&profile, false, |client| {
                client
                    .get(endpoint)
                    .query(&[(
                        "client_version",
                        client_version.unwrap_or(profile.codex_version.as_str()),
                    )])
                    .headers(headers)
            }),
        )
        .await
        .map_err(idle_timeout)??;
        let status = response.status();
        let diagnostics = response_meta::diagnostics(Some(status.as_u16()), response.headers());
        let set_cookie_headers = response_meta::set_cookie_headers(response.headers());
        let retry_after_seconds = retry_after_seconds(response.headers(), None);
        let etag = status
            .is_success()
            .then(|| catalog_etag(response.headers()))
            .transpose()?
            .flatten();
        let mut body = bytes::BytesMut::new();
        let mut deadline = tokio::time::Instant::now() + CATALOG_READ_IDLE;
        while let Some(chunk) = tokio::time::timeout_at(deadline, response.chunk())
            .await
            .map_err(idle_timeout)??
        {
            if !chunk.is_empty() {
                body.extend_from_slice(&chunk);
                deadline = tokio::time::Instant::now() + CATALOG_READ_IDLE;
            }
        }
        if !status.is_success() {
            let body = String::from_utf8_lossy(&body).into_owned();
            return Err(CodexClientError::Upstream {
                status,
                retry_after_seconds: retry_after_seconds
                    .or_else(|| retry_after_seconds_from_body(&body)),
                body,
                client_response: None,
                diagnostics: Box::new(diagnostics),
                set_cookie_headers,
                rate_limit_headers: Vec::new(),
                transport: CodexBackendTransport::HttpSse,
                transport_metrics: Box::default(),
                send_phase: CodexUpstreamSendPhase::AfterPayload,
            });
        }
        Ok(parse_codex_model_catalog(&body, etag.as_deref())?)
    }
}

fn check_oversized_websocket_fallback(
    requirement: TransportRequirement,
    cause: CodexWebSocketExchangeError,
) -> CodexClientResult<()> {
    let error = match requirement {
        TransportRequirement::ExactWebSocketContinuation => {
            CodexWebSocketExchangeError::ContinuationUnavailable {
                reason: PreviousResponseUnavailableReason::PayloadTooLarge,
                source: cause.message_too_big_close().then(|| Box::new(cause)),
            }
        }
        TransportRequirement::ExplicitWebSocketWarmup => cause,
        TransportRequirement::HttpRequired
        | TransportRequirement::WebSocketNewChain
        | TransportRequirement::PersistedContinuation
        | TransportRequirement::ExternalUnknown
        | TransportRequirement::NewChain => return Ok(()),
    };
    Err(websocket_exchange_error_to_client_error(error))
}

fn websocket_connection_profile(headers: &HeaderMap) -> String {
    let identity = [
        "originator",
        "user-agent",
        "version",
        X_OPENAI_MEMGEN_REQUEST_HEADER,
        "x-codex-guardian",
        "x-openai-internal-codex-residency",
        "x-openai-account-routing-override",
    ]
    .map(|name| {
        // 空字符串也是显式配置，必须与未发送的请求头区分
        headers
            .get_all(name)
            .iter()
            .map(|value| format!("{name}:{}", hex::encode(value.as_bytes())))
            .collect::<Vec<_>>()
            .join("\0")
    })
    .join("\0");
    // Opening headers are immutable. Separate threads cannot share their opening;
    // exact continuations still resolve the original owner.
    let session = headers
        .get("session-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let thread = headers
        .get("thread-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    // A renewed Token may retain State, but a new chain must authenticate again.
    // Keep secrets out of the pool key/Debug; exact owners still resolve normally.
    let mut auth = Sha256::new();
    for name in [
        "authorization",
        "chatgpt-account-id",
        "x-codex-installation-id",
    ] {
        let value = headers.get(name).map_or(&[][..], HeaderValue::as_bytes);
        auth.update((value.len() as u64).to_be_bytes());
        auth.update(value);
    }
    let beta = headers
        .get_all("x-codex-beta-features")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|feature| !feature.is_empty())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(",");
    let window = headers
        .get("x-codex-window-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .trim();
    // Do not retain the new opening attributes in the pool key's Debug output.
    for value in [beta.as_bytes(), window.as_bytes()] {
        auth.update((value.len() as u64).to_be_bytes());
        auth.update(value);
    }
    let opening = hex::encode(auth.finalize());
    // Only new-chain reuse uses this profile; exact continuations keep their owner.
    format!("qx-session-v2\0{identity}\0{session}\0{thread}\0{opening}")
}

/// 收到成功终态后才允许补读，取消和失败仍直接丢弃响应体
#[derive(Clone, Default)]
pub(crate) struct HttpFinalChunk(Arc<AtomicBool>);

impl HttpFinalChunk {
    // 完成事件可能早于 HTTP 结束块，交付事件前就要交还响应体，以免依赖下游继续轮询
    pub(crate) fn finish(&self, body: &mut ResponseStream<CodexClientError>) {
        self.0.store(true, Ordering::Relaxed);
        *body = ResponseStream::new(futures::stream::empty());
    }
}

struct HttpSseBody {
    stream: CodexBackendSseStream,
    final_chunk: Option<HttpFinalChunk>,
}

impl Drop for HttpSseBody {
    fn drop(&mut self) {
        if !self
            .final_chunk
            .as_ref()
            .is_some_and(|signal| signal.0.load(Ordering::Relaxed))
        {
            return;
        }
        // 只补读原始响应体，不把迟到的数据送入事件解析、额度更新和诊断采集
        let mut stream = std::mem::replace(&mut self.stream, Box::pin(futures::stream::empty()));
        let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        tokio::spawn(async move {
            let _ = tokio::time::timeout_at(deadline, async {
                // Codex 允许结束块前再出现一个 [DONE]，分片共享同一份字节预算
                let mut remaining = b"data: [DONE]\r\n\r\n".len();
                while let Some(Ok(bytes)) = stream.next().await {
                    if bytes.is_empty() || bytes.len() > remaining {
                        break;
                    }
                    remaining -= bytes.len();
                }
            })
            .await;
        });
    }
}

pub(super) fn http_sse_stream(
    response: ReqwestResponse,
    trace: TraceContext,
    final_chunk: Option<HttpFinalChunk>,
) -> CodexBackendSseStream {
    Box::pin(async_stream::stream! {
        let mut body = HttpSseBody {
            stream: Box::pin(response.bytes_stream().map_err(CodexClientError::Http)),
            final_chunk,
        };
        let mut capture = StreamCapture::new(trace.clone());
        loop {
            let chunk = match tokio::time::timeout(UPSTREAM_STREAM_IDLE_TIMEOUT, body.stream.next()).await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => Err(CodexClientError::StreamIdleTimeout {
                    timeout: UPSTREAM_STREAM_IDLE_TIMEOUT,
                }),
            };
            match &chunk {
                Ok(bytes) => capture.push(bytes),
                Err(error) => trace.record("upstream.read.failed", diagnostic_json(&serde_json::json!({"error": error.to_string()}))),
            }
            let failed = chunk.is_err();
            yield chunk;
            if failed { return; }
        }
        capture.finish();
    })
}

fn observe_http_sse_rate_limits(
    mut stream: CodexBackendSseStream,
    updates: CodexRateLimitUpdates,
) -> ResponseStream<CodexClientError> {
    ResponseStream::new(async_stream::stream! {
        let mut decoder = SseEventDecoder::default();
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => {
                    let frames = decoder.push_frames(&bytes);
                    append_http_sse_rate_limit_updates(&frames, &updates).await;
                    yield Ok(ResponseChunk::Http(bytes, frames));
                }
                Err(error) => yield Err(error),
            }
        }
        let tail = decoder.finish_frames();
        if !tail.is_empty() {
            append_http_sse_rate_limit_updates(&tail, &updates).await;
            yield Ok(ResponseChunk::HttpEnd(tail));
        }
    })
}

async fn compress_request_body(body: Vec<u8>) -> std::io::Result<Vec<u8>> {
    // 压缩不能占用 Tokio worker；先限并发再提交，取消后由工作线程持有名额直到结束
    static WORKERS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    let workers = WORKERS.get_or_init(|| {
        tokio::sync::Semaphore::new(
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
        )
    });
    let permit = workers.acquire().await.map_err(std::io::Error::other)?;
    tokio_util::task::AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        use std::io::Write;
        // 流式帧和 Codex 一致，短请求也不声明原始长度。
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3)?;
        encoder.write_all(&body)?;
        encoder.finish()
    }))
    .await
    .map_err(std::io::Error::other)?
}

async fn append_http_sse_rate_limit_updates(frames: &[SseFrame], updates: &CodexRateLimitUpdates) {
    let mut observations = Vec::new();
    let observed_at = std::time::SystemTime::now();
    for frame in frames {
        for event in frame.events() {
            if event.event.as_deref().is_some_and(|kind| {
                !matches!(kind, "codex.rate_limits" | "error" | "response.failed")
            }) {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.data) else {
                continue;
            };
            let Some(rate_limits) = events::parse_rate_limits_event(&value)
                .or_else(|| events::parse_error_rate_limits(&value, event.event.as_deref()))
            else {
                continue;
            };
            observations.push(crate::transport::CodexRateLimitObservation {
                rate_limits,
                observed_at,
            });
        }
    }
    if !observations.is_empty() {
        updates.lock().await.extend(observations);
    }
}

fn append_privacy_connection_profile(
    profile: &mut String,
    headers: &HeaderMap,
    original_headers: Option<&HeaderMap>,
) {
    if let Some(original) = original_headers {
        use sha2::{Digest, Sha256};
        let names: std::collections::BTreeSet<_> = original
            .keys()
            .chain(headers.keys())
            .map(|name| name.as_str())
            .collect();
        let mut digest = Sha256::new();
        let mut changed = false;
        for name in names {
            if original
                .get_all(name)
                .iter()
                .eq(headers.get_all(name).iter())
            {
                continue;
            }
            changed = true;
            digest.update(name.len().to_le_bytes());
            digest.update(name.as_bytes());
            digest.update(headers.get_all(name).iter().count().to_le_bytes());
            for value in headers.get_all(name) {
                let bytes = value.as_bytes();
                digest.update(bytes.len().to_le_bytes());
                digest.update(bytes);
            }
        }
        // 改写后的握手头必须参与池身份，避免复用仍携带旧隐私值的连接
        if changed {
            profile.push('\0');
            profile.push_str(&hex::encode(digest.finalize()));
        }
    }
}
