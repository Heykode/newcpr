use std::collections::VecDeque;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use axum::{
    body::{Body, to_bytes},
    extract::connect_info::ConnectInfo,
    http::{
        HeaderMap, HeaderValue, Request, StatusCode,
        header::{AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE},
    },
};
use bytes::Bytes;
use futures::StreamExt;
use futures::future::{BoxFuture, pending};
use gateway_core::engine::execution::{
    AuthenticatedClient, ClientAuthenticationError, ExecutionService, ExecutionSession,
    ResponseCommit, StartExecution, StartProviderExecution, StartedExecution,
};
use gateway_core::engine::{CommitRequirement, CoordinatedEvent, EngineError, ModelRequestId};
use gateway_core::error::{
    ClientVisibleUpstreamError, ClientVisibleUpstreamResponse, GatewayError, GatewayErrorKind,
    ProviderError, ProviderErrorKind,
};
use gateway_core::event::{
    ContentItem, ContentKind, GatewayEvent, ProtocolWireEvent, ProviderEvent,
    ProviderResponseHeader, ResponseMeta, TextDelta,
};
use gateway_core::operation::{Operation, OperationKind};
use gateway_core::routing::PublicModelId;
use gateway_core::upstream::{OpaqueUpstreamValue, UpstreamSendState};
use gateway_protocol::openai::sse::{encode_sse_event, parse_sse_events};
use gateway_protocol::request::StringDigests;
use serde_json::{Value, json};

use gateway_api::openai::responses::{collect_execution_response, stream_execution_response};
use tower::ServiceExt;

use crate::openai::{api_router, authenticated_client_for_provider};

#[derive(Default)]
pub(super) struct Trace {
    response_commit: ResponseCommit,
    events: Mutex<Vec<&'static str>>,
    client_statuses: Mutex<Vec<u16>>,
    delivery_errors: Mutex<Vec<GatewayError>>,
    delay_failure: AtomicBool,
    cancelled: AtomicBool,
}

impl Trace {
    fn push(&self, event: &'static str) {
        self.events.lock().expect("trace lock").push(event);
    }

    pub(super) fn snapshot(&self) -> Vec<&'static str> {
        self.events.lock().expect("trace lock").clone()
    }

    fn record_client_status(&self, status: u16) {
        self.client_statuses
            .lock()
            .expect("client status lock")
            .push(self.response_commit.status_code().unwrap_or(status));
    }

    pub(super) fn client_statuses(&self) -> Vec<u16> {
        self.client_statuses
            .lock()
            .expect("client status lock")
            .clone()
    }

    pub(super) fn delivery_errors(&self) -> Vec<GatewayError> {
        self.delivery_errors
            .lock()
            .expect("delivery errors lock")
            .clone()
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

pub(super) enum NextStep {
    Event(CoordinatedEvent),
    DelayedEvent(Duration, CoordinatedEvent),
    DelayedError(Duration, EngineError),
    Error(EngineError),
    FinalizeCancelled,
    FinalizeSuccess,
    End,
}

pub(super) struct FakeSession {
    trace: Arc<Trace>,
    pub(super) next: VecDeque<NextStep>,
    collected: Option<Vec<ProviderEvent>>,
    collect_error: Option<EngineError>,
    collect_pending: bool,
    finalize_on_commit: bool,
    fail_commit: bool,
    finalized: bool,
    response_headers: Vec<ProviderResponseHeader>,
}

#[derive(Clone)]
struct ContextCaptureExecution {
    observed: Arc<Mutex<Option<CapturedClientContext>>>,
    client: AuthenticatedClient,
}

#[derive(Debug, Clone, PartialEq)]
struct CapturedClientContext {
    public_model: String,
    wire_model: Option<String>,
    client_ip: Option<IpAddr>,
    user_agent: Option<String>,
    endpoint: String,
    operation_kind: OperationKind,
    input: Option<Value>,
    indexed_output: bool,
    client_metadata: Option<Value>,
    protocol_context: Option<Value>,
    prompt_cache_key: Option<String>,
    previous_response_id: Option<String>,
}

impl ExecutionService for ContextCaptureExecution {
    fn authenticate(
        &self,
        plaintext: &str,
    ) -> Result<AuthenticatedClient, ClientAuthenticationError> {
        if plaintext == "sk_context_test" {
            Ok(self.client.clone())
        } else {
            Err(ClientAuthenticationError::InvalidKey)
        }
    }

    fn public_models(&self, _: &AuthenticatedClient) -> Vec<PublicModelId> {
        ["model-a", "model-b"]
            .into_iter()
            .map(|model| PublicModelId::new(model).expect("catalog model"))
            .collect()
    }

    fn contains_public_model(&self, _: &AuthenticatedClient, model: &PublicModelId) -> bool {
        matches!(model.as_str(), "model-a" | "model-b")
    }

    fn start(
        &self,
        request: StartExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async move {
            let public_model = request.public_model.as_str().to_owned();
            let operation_kind = request.operation.kind();
            let generation = match &request.operation {
                Operation::Generate(generation) => Some(generation),
                _ => None,
            };
            let wire_model = generation
                .and_then(|generation| generation.protocol_payload().body().get("model"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let (client_metadata, protocol_context, prompt_cache_key, input) =
                generation.map_or((None, None, None, None), |generation| {
                    let payload = generation.protocol_payload();
                    (
                        payload.body().get("client_metadata").cloned(),
                        (!payload.context().is_empty())
                            .then(|| Value::Object(payload.context().clone())),
                        generation.prompt_cache_key().map(ToOwned::to_owned),
                        payload.body().get("input").cloned(),
                    )
                });
            let previous_response_id = request
                .metadata
                .previous_response_id
                .as_ref()
                .map(|value| value.as_str().to_owned());
            let indexed_output = generation
                .and_then(|request| request.string_digests().upgrade())
                .and_then(|index| {
                    index.lookup(input.as_ref()?.get(0)?.get("output")?.as_str()?.as_bytes())
                })
                .is_some();
            *self.observed.lock().expect("context capture lock") = Some(CapturedClientContext {
                public_model,
                wire_model,
                client_ip: request.metadata.client_ip,
                user_agent: request.metadata.user_agent,
                endpoint: request.metadata.endpoint,
                operation_kind,
                input,
                indexed_output,
                client_metadata,
                protocol_context,
                prompt_cache_key,
                previous_response_id,
            });
            Err(GatewayError::new(
                GatewayErrorKind::Internal,
                "context capture completed",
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
                "responses context test must not start a provider endpoint",
            ))
        })
    }
}

impl FakeSession {
    pub(super) fn streaming(trace: Arc<Trace>, next: Vec<NextStep>) -> Self {
        Self {
            trace,
            next: VecDeque::from(next),
            collected: None,
            collect_error: None,
            collect_pending: false,
            finalize_on_commit: false,
            fail_commit: false,
            finalized: false,
            response_headers: Vec::new(),
        }
    }

    fn buffered(trace: Arc<Trace>, events: Vec<GatewayEvent>) -> Self {
        Self::buffered_provider(
            trace,
            events.into_iter().map(provider_event_for_fact).collect(),
        )
    }

    pub(super) fn buffered_provider(trace: Arc<Trace>, events: Vec<ProviderEvent>) -> Self {
        Self {
            trace,
            next: VecDeque::from([NextStep::FinalizeCancelled]),
            collected: Some(events),
            collect_error: None,
            collect_pending: false,
            finalize_on_commit: true,
            fail_commit: false,
            finalized: false,
            response_headers: Vec::new(),
        }
    }

    fn pending_buffered(trace: Arc<Trace>) -> Self {
        Self {
            trace,
            next: VecDeque::from([NextStep::FinalizeCancelled]),
            collected: None,
            collect_error: None,
            collect_pending: true,
            finalize_on_commit: true,
            fail_commit: false,
            finalized: false,
            response_headers: Vec::new(),
        }
    }

    pub(super) fn with_commit_failure(mut self) -> Self {
        self.fail_commit = true;
        self.finalize_on_commit = false;
        self
    }

    pub(super) fn with_collect_error(mut self, error: EngineError) -> Self {
        self.collect_error = Some(error);
        self
    }

    pub(super) fn with_response_headers(
        mut self,
        response_headers: Vec<ProviderResponseHeader>,
    ) -> Self {
        self.response_headers = response_headers;
        self
    }
}

impl ExecutionSession for FakeSession {
    fn response_commit(&self) -> ResponseCommit {
        self.trace.response_commit.clone()
    }

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<CoordinatedEvent>, EngineError>> {
        Box::pin(async move {
            match self.next.pop_front().unwrap_or(NextStep::End) {
                NextStep::Event(event) => {
                    self.trace.push("next_event");
                    Ok(Some(event))
                }
                NextStep::DelayedEvent(delay, event) => {
                    self.trace.push("wait_event");
                    tokio::time::sleep(delay).await;
                    self.trace.push("next_event");
                    Ok(Some(event))
                }
                NextStep::Error(error) => {
                    self.trace.push("next_error");
                    self.finalized = true;
                    Err(error)
                }
                NextStep::DelayedError(delay, error) => {
                    self.trace.push("wait_error");
                    tokio::time::sleep(delay).await;
                    self.trace.push("next_error");
                    self.finalized = true;
                    Err(error)
                }
                NextStep::FinalizeCancelled => {
                    self.trace.push("cancel_finalize");
                    self.finalized = true;
                    Err(EngineError::Cancelled)
                }
                NextStep::FinalizeSuccess => {
                    self.trace.push("next_end");
                    self.finalized = true;
                    Ok(None)
                }
                NextStep::End => {
                    self.trace.push("next_end");
                    Ok(None)
                }
            }
        })
    }

    fn collect_uncommitted(&mut self) -> BoxFuture<'_, Result<Vec<ProviderEvent>, EngineError>> {
        Box::pin(async move {
            self.trace.push("collect");
            if self.collect_pending {
                pending::<()>().await;
            }
            if let Some(error) = self.collect_error.take() {
                self.finalized = true;
                return Err(error);
            }
            Ok(self.collected.take().unwrap_or_default())
        })
    }

    fn response_headers(&self) -> &[ProviderResponseHeader] {
        &self.response_headers
    }

    fn defer_downstream_commit(&mut self) -> Result<(), EngineError> {
        if self.finalized {
            return Err(EngineError::InvalidDeliveryState);
        }
        self.trace.push("defer_commit");
        Ok(())
    }

    fn commit_downstream(
        &mut self,
        client_status_code: Option<u16>,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.trace.push("commit");
            if self.fail_commit {
                return Err(EngineError::ProviderMetadataMismatch);
            }
            if let Some(status) = client_status_code {
                self.trace.record_client_status(status);
            }
            self.finalized = self.finalize_on_commit;
            Ok(())
        })
    }

    fn record_client_status(
        &mut self,
        client_status_code: u16,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.trace.record_client_status(client_status_code);
            Ok(())
        })
    }

    fn fail_delivery(&mut self, error: GatewayError) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.trace.cancel();
            if self.trace.delay_failure.load(Ordering::Relaxed) {
                self.trace.push("settling_failure");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            if !self.finalized {
                self.trace.push("delivery_failed");
                self.trace
                    .delivery_errors
                    .lock()
                    .expect("delivery errors lock")
                    .push(error);
                self.finalized = true;
            }
            Ok(())
        })
    }

    fn is_finalized(&self) -> bool {
        self.finalized
    }

    fn cancel(&self) {
        self.trace.cancel();
    }

    fn detach_finalize(mut self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            if !self.finalized {
                let _ = self.next_event().await;
            }
        })
    }
}

fn started() -> GatewayEvent {
    GatewayEvent::Started(ResponseMeta::new("resp_test", "public-model"))
}

fn completed() -> GatewayEvent {
    GatewayEvent::Completed(ResponseMeta::new("resp_test", "public-model"))
}

fn delivery(event: GatewayEvent, commit_requirement: CommitRequirement) -> CoordinatedEvent {
    delivery_provider(provider_event_for_fact(event), commit_requirement)
}

pub(super) fn delivery_provider(
    event: ProviderEvent,
    commit_requirement: CommitRequirement,
) -> CoordinatedEvent {
    CoordinatedEvent::single(event, commit_requirement)
}

fn provider_event_for_fact(event: GatewayEvent) -> ProviderEvent {
    let (GatewayEvent::Started(meta) | GatewayEvent::Completed(meta)) = &event else {
        return ProviderEvent::canonical(event);
    };
    let event_type = if matches!(&event, GatewayEvent::Started(_)) {
        "response.created"
    } else {
        "response.completed"
    };
    let response = json!({
        "id": meta.response_id(),
        "model": meta.model(),
        "status": if event_type == "response.created" { "in_progress" } else { "completed" },
        "output": []
    });
    ProviderEvent::canonical_with_wire(
        vec![event],
        ProtocolWireEvent::json(
            "openai",
            Some(event_type.to_owned()),
            json!({"type": event_type, "response": response}),
        )
        .expect("fixture OpenAI wire event"),
    )
}

fn mismatched_terminal_event() -> ProviderEvent {
    let meta = ResponseMeta::new("resp_other", "public-model");
    ProviderEvent::canonical_with_wire(
        vec![GatewayEvent::Completed(meta)],
        ProtocolWireEvent::json(
            "openai",
            Some("response.completed".to_owned()),
            json!({
                "type": "response.completed",
                "response": {"id": "resp_other", "status": "completed", "output": []}
            }),
        )
        .expect("fixture mismatched terminal"),
    )
}

async fn captured_client_context(
    headers: HeaderMap,
    peer_address: SocketAddr,
) -> CapturedClientContext {
    captured_http_request(
        "openai",
        json!({"model": "smart-code", "input": "hello"}),
        headers,
        Some(peer_address),
    )
    .await
}

async fn captured_http_request(
    provider_name: &str,
    body: Value,
    headers: HeaderMap,
    peer_address: Option<SocketAddr>,
) -> CapturedClientContext {
    let (response, observed) = http_request_with_body(
        provider_name,
        body.to_string().into(),
        headers,
        peer_address,
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    observed.expect("captured request context")
}

async fn http_request_with_body(
    provider_name: &str,
    body: Bytes,
    headers: HeaderMap,
    peer_address: Option<SocketAddr>,
) -> (axum::response::Response, Option<CapturedClientContext>) {
    http_request_with_body_and_limit(provider_name, body, headers, peer_address, None).await
}

async fn http_request_with_body_and_limit(
    provider_name: &str,
    body: Bytes,
    mut headers: HeaderMap,
    peer_address: Option<SocketAddr>,
    response_limit: Option<usize>,
) -> (axum::response::Response, Option<CapturedClientContext>) {
    headers.insert(
        AUTHORIZATION,
        "Bearer sk_context_test".parse().expect("authorization"),
    );
    let observed = Arc::new(Mutex::new(None));
    let execution = Arc::new(ContextCaptureExecution {
        observed: Arc::clone(&observed),
        client: response_limit.map_or_else(
            || authenticated_client_for_provider("sk_context_test", provider_name),
            |bytes| {
                super::super::authenticated_client_with_response_limit(
                    "sk_context_test",
                    provider_name,
                    bytes,
                )
            },
        ),
    });
    let mut request = Request::post("/v1/responses")
        .body(Body::from(body))
        .expect("context request");
    *request.headers_mut() = headers;
    if let Some(peer_address) = peer_address {
        request.extensions_mut().insert(ConnectInfo(peer_address));
    }
    let response = api_router(execution)
        .await
        .oneshot(request)
        .await
        .expect("context response");
    let observed = observed.lock().expect("context capture lock").clone();
    (response, observed)
}

#[tokio::test]
async fn handoff_during_upload_does_not_readmit_an_http_stream() {
    use crate::openai::{EmptyWorkerHealth, TestLifecycle, api_router_with_lifecycle};
    use gateway_core::lifecycle::{ConnectionLifecycle, HttpAdmitted};

    let messages = json!([{"role":"user","content":"hello"}]);
    for (path, payload) in [
        (
            "/v1/responses",
            json!({"model":"model-a","input":"hello","stream":true}),
        ),
        (
            "/v1/chat/completions",
            json!({"model":"model-a","messages":messages,"stream":true}),
        ),
        (
            "/v1/messages",
            json!({"model":"model-a","max_tokens":20,"messages":messages,"stream":true}),
        ),
        (
            "/v1beta/models/model-a:streamGenerateContent?alt=sse",
            json!({"contents":[{"parts":[{"text":"hello"}]}]}),
        ),
    ] {
        for admitted in [false, true] {
            let lifecycle = Arc::new(TestLifecycle::default());
            let pause = lifecycle.cancellation();
            let observed = Arc::new(Mutex::new(None));
            let execution = Arc::new(ContextCaptureExecution {
                observed: Arc::clone(&observed),
                client: authenticated_client_for_provider("sk_context_test", "openai"),
            });
            let router = api_router_with_lifecycle(
                execution,
                vec![],
                Arc::new(EmptyWorkerHealth),
                lifecycle,
            )
            .await;
            let mut request = Request::post(path)
                .header(AUTHORIZATION, "Bearer sk_context_test")
                .header(CONTENT_TYPE, "application/json");
            if admitted {
                request = request.extension(HttpAdmitted);
            }
            let wire = payload.to_string();
            let body = Body::from_stream(futures::stream::once(async move {
                pause.cancel();
                Ok::<_, std::io::Error>(Bytes::from(wire))
            }));
            let response = router.oneshot(request.body(body).unwrap()).await.unwrap();
            // The context fixture stops at execution, without contacting a provider.
            assert_eq!(
                observed.lock().unwrap().is_some(),
                admitted,
                "{path}: {}",
                response.status()
            );
            if !admitted {
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
            }
        }
    }
}

#[tokio::test]
async fn streamed_responses_preserve_input_and_bound_concatenated_zstd() {
    let input = json!([{"type":"function_call_output","output":"abc".repeat(64_000),
        "call_id":"tool","future_field":{"text":"a\\b\"c"}}]);
    let wire = serde_json::to_vec(&json!({"model":"model-a","stream":true,"input":input})).unwrap();
    let mut frames = Vec::new();
    for chunk in wire.chunks(32_768) {
        frames.extend(super::request::encode_body("zstd", chunk));
    }
    let mut corrupt = frames.clone();
    corrupt.extend_from_slice(b"bad trailer");
    // 即使首帧已成功，下一帧仍须遵守窗口限制
    let mut oversized = super::request::encode_body("zstd", b" ".as_slice());
    oversized.extend(super::request::zstd_with_excessive_window(&wire));
    assert_eq!(
        zstd::stream::decode_all(oversized.as_slice()).unwrap()[1..],
        wire
    );
    for (encoding, bytes, limit, error) in [
        ("identity", wire.as_slice(), 1024, None),
        ("zstd", &frames[..], wire.len(), None),
        (
            "zstd",
            &frames[..],
            wire.len() - 1,
            Some("request_too_large"),
        ),
        (
            "zstd",
            &frames[..frames.len() - 1],
            wire.len(),
            Some("invalid_json"),
        ),
        ("zstd", &corrupt[..], wire.len(), Some("invalid_json")),
        ("zstd", &oversized[..], wire.len() + 1, Some("invalid_json")),
    ] {
        let observed = Arc::new(Mutex::new(None));
        let execution = Arc::new(ContextCaptureExecution {
            observed: Arc::clone(&observed),
            client: super::super::authenticated_client_with_response_limit(
                "sk_context_test",
                "openai",
                limit,
            ),
        });
        let size = if encoding == "identity" { 1021 } else { 3 };
        let mut remaining = Bytes::copy_from_slice(bytes);
        let stream = futures::stream::iter(std::iter::from_fn(move || {
            (!remaining.is_empty())
                .then(|| Ok::<_, std::io::Error>(remaining.split_to(size.min(remaining.len()))))
        }));
        let response = api_router(execution)
            .await
            .oneshot(
                Request::post("/v1/responses")
                    .header(AUTHORIZATION, "Bearer sk_context_test")
                    .header(CONTENT_ENCODING, encoding)
                    .body(Body::from_stream(stream))
                    .unwrap(),
            )
            .await
            .unwrap();
        if let Some(code) = error {
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(observed.lock().unwrap().is_none());
            let value: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap())
                    .unwrap();
            assert_eq!(value["error"]["code"], code);
        } else {
            let captured = observed
                .lock()
                .unwrap()
                .take()
                .expect("request reached execution");
            assert_eq!(captured.input.as_ref(), Some(&input));
            assert!(captured.indexed_output, "{encoding}");
        }
    }
}

#[tokio::test]
async fn responses_reject_invalid_credentials_and_unsupported_encodings_before_reading_body() {
    let execution = Arc::new(ContextCaptureExecution {
        observed: Arc::default(),
        client: authenticated_client_for_provider("sk_context_test", "openai"),
    });
    let router = api_router(execution).await;
    let unread_body = || {
        Body::from_stream(
            futures::stream::poll_fn::<Result<Bytes, std::io::Error>, _>(|_| {
                panic!("rejected upload was read")
            }),
        )
    };
    let unauthenticated = || Request::post("/v1/responses").header(AUTHORIZATION, "Bearer invalid");
    for request in [
        unauthenticated(),
        unauthenticated().header(CONTENT_ENCODING, "br"),
    ] {
        let response = router
            .clone()
            .oneshot(request.body(unread_body()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    for encodings in [&["br"][..], &["gzip, zstd"], &["identity", "gzip"]] {
        let mut request =
            Request::post("/v1/responses").header(AUTHORIZATION, "Bearer sk_context_test");
        for encoding in encodings {
            request = request.header(CONTENT_ENCODING, *encoding);
        }
        let response = router
            .clone()
            .oneshot(request.body(unread_body()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(value["error"]["code"], "unsupported_content_encoding");
    }
}

#[tokio::test]
async fn configured_decompression_limit_is_frozen_in_the_authenticated_snapshot() {
    let body = json!({"model":"model-a","input":"hello","padding":"x".repeat(4096)});
    let compressed = super::request::encode_body("zstd", body.to_string().as_bytes());
    let headers = HeaderMap::from_iter([
        (CONTENT_ENCODING, HeaderValue::from_static("zstd")),
        (CONTENT_TYPE, HeaderValue::from_static("application/json")),
    ]);

    let (rejected, observed) = http_request_with_body_and_limit(
        "openai",
        compressed.clone().into(),
        headers.clone(),
        None,
        Some(1024),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert!(observed.is_none());

    let (accepted, observed) =
        http_request_with_body_and_limit("openai", compressed.into(), headers, None, Some(8192))
            .await;
    assert_eq!(accepted.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(observed.is_some());
}

#[tokio::test]
async fn compressed_http_requests_should_preserve_execution_context_without_transport_headers() {
    let body = json!({
        "model": "model-a", "input": "hello", "previous_response_id": "resp_previous",
        "prompt_cache_key": "cache-key", "client_metadata": {"source": "test"}
    });
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("session_id", HeaderValue::from_static("session-test"));
    let expected = captured_http_request("openai", body.clone(), headers.clone(), None).await;
    for encoding in ["gzip", "deflate", "zstd"] {
        let compressed = super::request::encode_body(encoding, body.to_string().as_bytes());
        let mut headers = headers.clone();
        headers.insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
        headers.insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&compressed.len().to_string()).expect("compressed length"),
        );
        let (response, observed) =
            http_request_with_body("openai", compressed.into(), headers, None).await;
        // 捕获执行器在解码成功后主动返回 500；正文和业务头应与未压缩请求一致，
        // 压缩编码及长度不能泄漏到已解压正文的上游协议上下文。
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(observed.as_ref(), Some(&expected), "{encoding}");
    }
}

#[tokio::test]
async fn invalid_compressed_http_requests_should_fail_before_execution() {
    for (encoding, body, code, message) in [
        (
            "gzip",
            Bytes::from_static(b"broken gzip"),
            "invalid_json",
            "Request body must be valid JSON.",
        ),
        (
            "br",
            Bytes::from_static(b"{}"),
            "unsupported_content_encoding",
            "Content-Encoding `br` is not supported.",
        ),
        (
            "zstd",
            super::request::encode_body("zstd", std::io::repeat(0).take(64 * 1024 * 1024 + 1))
                .into(),
            "request_too_large",
            "Decompressed request body exceeds the allowed size.",
        ),
    ] {
        let headers = HeaderMap::from_iter([
            (CONTENT_ENCODING, HeaderValue::from_static(encoding)),
            (CONTENT_TYPE, HeaderValue::from_static("application/json")),
        ]);
        let (response, observed) = http_request_with_body("openai", body, headers, None).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{encoding}");
        assert!(observed.is_none(), "invalid body must not start execution");
        let body = to_bytes(response.into_body(), 4096)
            .await
            .expect("error body");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("error JSON"),
            json!({"error": {"type": "invalid_request_error", "code": code, "message": message}})
        );
    }
}

async fn captured_http_compaction(provider_name: &str) -> CapturedClientContext {
    captured_http_request(
        provider_name,
        json!({
            "model": "smart-code",
            "input": [
                {"type": "message", "role": "user", "content": "history"},
                {"type": "compaction_trigger"}
            ],
            "stream": true
        }),
        HeaderMap::new(),
        None,
    )
    .await
}

#[tokio::test]
async fn openai_http_should_preserve_compaction_trigger_as_generate() {
    let captured = captured_http_compaction("openai").await;

    assert_eq!(
        (captured.operation_kind, captured.input),
        (
            OperationKind::Generate,
            Some(json!([
                {"type": "message", "role": "user", "content": "history"},
                {"type": "compaction_trigger"}
            ])),
        )
    );
}

#[tokio::test]
async fn xai_http_should_leave_compaction_trigger_for_the_xai_provider_adapter() {
    let captured = captured_http_compaction("xai").await;

    assert_eq!(
        (captured.operation_kind, captured.input),
        (
            OperationKind::Generate,
            Some(json!([
                {"type": "message", "role": "user", "content": "history"},
                {"type": "compaction_trigger"}
            ])),
        )
    );
}

#[tokio::test]
async fn request_context_should_resolve_forwarded_precedence_and_peer_fallback() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let peer = "192.0.2.10:443".parse().expect("peer address");

    let mut headers = HeaderMap::new();
    headers.insert("cf-connecting-ip", "198.51.100.1".parse().expect("CF IP"));
    headers.insert("x-real-ip", "198.51.100.2".parse().expect("real IP"));
    headers.insert(
        "x-forwarded-for",
        "127.0.0.2, 203.0.113.3".parse().expect("forwarded IPs"),
    );
    headers.insert("user-agent", " Codex-CLI/1.0 ".parse().expect("user agent"));
    assert_eq!(
        captured_client_context(headers, peer).await,
        CapturedClientContext {
            public_model: "smart-code".to_owned(),
            wire_model: Some("smart-code".to_owned()),
            client_ip: Some("198.51.100.1".parse().expect("expected IP")),
            user_agent: Some("Codex-CLI/1.0".to_owned()),
            endpoint: "/v1/responses".to_owned(),
            operation_kind: OperationKind::Generate,
            input: Some(json!("hello")),
            indexed_output: false,
            client_metadata: None,
            // 本地展示去除首尾空白，Provider 保留原始字节，但不透传客户端 IP。
            protocol_context: Some(json!({"opaque_request_headers": [
                ["user-agent", STANDARD.encode(b" Codex-CLI/1.0 ")]
            ]})),
            prompt_cache_key: None,
            previous_response_id: None,
        }
    );

    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        "127.0.0.2, 203.0.113.3".parse().expect("forwarded IPs"),
    );
    assert_eq!(
        captured_client_context(headers, peer).await.client_ip,
        Some("203.0.113.3".parse().expect("expected IP"))
    );

    assert_eq!(
        captured_client_context(HeaderMap::new(), peer)
            .await
            .client_ip,
        Some("192.0.2.10".parse().expect("expected peer IP"))
    );
}

#[tokio::test]
async fn stale_model_catalog_should_not_block_a_new_model_request() {
    let model = "  gpt-future-codex  ";
    let captured = captured_http_request(
        "openai",
        json!({"model": model, "input": "hello"}),
        HeaderMap::new(),
        None,
    )
    .await;

    assert_eq!(captured.public_model, model);
    assert_eq!(captured.wire_model.as_deref(), Some(model));
}

#[tokio::test]
async fn http_request_should_pass_opaque_previous_response_id_to_core() {
    for response_id in [
        format!("resp_{}", "x".repeat(257)),
        "resp_control\0opaque".to_owned(),
        String::new(),
    ] {
        let captured = captured_http_request(
            "openai",
            json!({
                "model": "smart-code",
                "input": "continue",
                "previous_response_id": response_id.clone()
            }),
            HeaderMap::new(),
            None,
        )
        .await;

        assert_eq!(
            captured.previous_response_id.as_deref(),
            Some(response_id.as_str())
        );
    }
}

#[tokio::test]
async fn http_request_should_forward_codex_headers_without_projecting_xai_headers() {
    let peer = "192.0.2.10:443".parse().expect("peer address");
    let mut headers = HeaderMap::new();
    headers.insert("x-codex-turn-state", "turn-state".parse().expect("header"));
    headers.insert("conversation-id", "conversation-1".parse().expect("header"));
    headers.insert("session-id", "session-1".parse().expect("header"));
    headers.insert("x-grok-turn-idx", "7".parse().expect("header"));
    headers.insert(
        "x-openai-subagent",
        "future_codex_mode".parse().expect("header"),
    );
    headers.insert(
        "x-openai-internal-codex-responses-lite",
        "true".parse().expect("header"),
    );

    let captured = captured_client_context(headers, peer).await;
    let context = captured
        .protocol_context
        .as_ref()
        .and_then(Value::as_object)
        .expect("OpenAI protocol context");
    assert_eq!(context.get("turn_state"), Some(&json!("turn-state")));
    assert_eq!(
        context.get("conversation_id"),
        Some(&json!("conversation-1"))
    );
    assert_eq!(context.get("session_id"), Some(&json!("session-1")));
    assert_eq!(context.get("responses_lite"), Some(&json!("true")));
    assert!(captured.prompt_cache_key.is_none());
    assert!(!context.contains_key("authorization"));
    assert_eq!(
        captured
            .client_metadata
            .as_ref()
            .and_then(|metadata| metadata.get("x-openai-subagent")),
        Some(&json!("future_codex_mode"))
    );
}

#[tokio::test]
async fn subagent_header_should_not_replace_non_object_client_metadata() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-openai-subagent",
        "future_codex_mode".parse().expect("header"),
    );

    let captured = captured_http_request(
        "openai",
        json!({
            "model": "smart-code",
            "input": "preserve metadata",
            "client_metadata": "opaque-client-value"
        }),
        headers,
        None,
    )
    .await;

    assert_eq!(captured.client_metadata, Some(json!("opaque-client-value")));
}

#[tokio::test]
async fn xai_headers_pass_through_without_becoming_codex_session_facts() {
    let peer = "192.0.2.10:443".parse().expect("peer address");
    let mut headers = HeaderMap::new();
    headers.insert("x-grok-turn-idx", "7".parse().expect("header"));
    headers.insert("x-grok-conv-id", "private-session".parse().expect("header"));

    let captured = captured_client_context(headers, peer).await;

    let context = captured.protocol_context.as_ref().unwrap();
    let entries = context["opaque_request_headers"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for name in ["x-grok-turn-idx", "x-grok-conv-id"] {
        assert!(entries.iter().any(|entry| entry[0] == name));
    }
    assert!(context.get("session_id").is_none());
    assert!(context.get("conversation_id").is_none());
    assert!(captured.prompt_cache_key.is_none());
}

#[tokio::test]
async fn streaming_encodes_first_frame_before_commit_and_http_delivery() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::Event(delivery(
            started(),
            CommitRequirement::CommitBeforeDelivery,
        ))],
    );

    let response = stream_execution_response(Box::new(session), None).await;

    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(trace.client_statuses(), vec![200]);
    assert_eq!(trace.snapshot(), vec!["next_event", "commit"]);
    assert!(!trace.is_cancelled());
    std::mem::forget(response);
}

#[tokio::test(start_paused = true)]
async fn streaming_should_keep_alive_during_silent_compaction_without_restarting_execution() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::DelayedEvent(
                Duration::from_secs(240),
                delivery(completed(), CommitRequirement::AlreadyCommitted),
            ),
            NextStep::FinalizeSuccess,
        ],
    );
    let response = stream_execution_response(Box::new(session), None).await;
    let mut body = response.into_body().into_data_stream();
    let first = body.next().await.expect("first frame").expect("body bytes");
    assert!(String::from_utf8_lossy(&first).contains("response.created"));
    let start = tokio::time::Instant::now();

    for heartbeat in 1..16 {
        let chunk = tokio::time::timeout(Duration::from_secs(20), body.next())
            .await
            .expect("silent upstream must not leave the downstream idle")
            .expect("heartbeat frame")
            .expect("heartbeat bytes");
        assert_eq!(chunk, Bytes::from_static(b": keep-alive\n\n"));
        assert_eq!(start.elapsed(), Duration::from_secs(15 * heartbeat));
    }

    let terminal = body
        .next()
        .await
        .expect("terminal frame")
        .expect("body bytes");
    assert!(String::from_utf8_lossy(&terminal).contains("response.completed"));
    assert_eq!(start.elapsed(), Duration::from_secs(240));
    assert_eq!(
        body.next().await.expect("done frame").expect("body bytes"),
        Bytes::from_static(b"data: [DONE]\n\n")
    );
    assert!(body.next().await.is_none());
    assert_eq!(
        trace.snapshot(),
        vec![
            "next_event",
            "commit",
            "wait_event",
            "next_event",
            "next_end"
        ]
    );
    assert!(!trace.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn dropping_stream_during_keepalive_should_cancel_and_finalize_execution() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::DelayedEvent(
                Duration::from_secs(240),
                delivery(completed(), CommitRequirement::AlreadyCommitted),
            ),
            NextStep::FinalizeCancelled,
        ],
    );
    let response = stream_execution_response(Box::new(session), None).await;
    let mut body = response.into_body().into_data_stream();
    let _ = body.next().await.expect("first frame").expect("body bytes");
    let heartbeat = tokio::time::timeout(Duration::from_secs(20), body.next())
        .await
        .expect("heartbeat before client disconnect")
        .expect("heartbeat frame")
        .expect("heartbeat bytes");
    assert_eq!(heartbeat, Bytes::from_static(b": keep-alive\n\n"));

    drop(body);
    tokio::task::yield_now().await;

    assert!(trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec!["next_event", "commit", "wait_event", "cancel_finalize"]
    );
}

#[tokio::test(start_paused = true)]
async fn streaming_keepalive_should_cover_four_minutes_before_first_event() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::DelayedEvent(
                Duration::from_secs(240),
                delivery(completed(), CommitRequirement::CommitBeforeDelivery),
            ),
            NextStep::FinalizeSuccess,
        ],
    );
    let start = tokio::time::Instant::now();
    let response = tokio::time::timeout(
        Duration::from_secs(20),
        stream_execution_response(Box::new(session), None),
    )
    .await
    .expect("headers and heartbeat must precede the first upstream event");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "text/event-stream");
    assert_eq!(trace.response_commit.status_code(), Some(200));
    let mut body = response.into_body().into_data_stream();
    for heartbeat in 1..16 {
        let chunk = tokio::time::timeout(Duration::from_secs(20), body.next())
            .await
            .expect("first-event wait must stay alive")
            .expect("heartbeat")
            .expect("bytes");
        assert_eq!(chunk, Bytes::from_static(b": keep-alive\n\n"));
        assert_eq!(start.elapsed(), Duration::from_secs(15 * heartbeat));
        assert_eq!(trace.snapshot(), vec!["wait_event"]);
    }
    let terminal = body.next().await.expect("terminal").expect("bytes");
    assert!(String::from_utf8_lossy(&terminal).contains("response.completed"));
    assert_eq!(start.elapsed(), Duration::from_secs(240));
    assert_eq!(
        body.next().await.unwrap().unwrap(),
        Bytes::from_static(b"data: [DONE]\n\n")
    );
    assert!(body.next().await.is_none());
    assert_eq!(
        trace.snapshot(),
        vec!["wait_event", "next_event", "commit", "next_end"]
    );
    assert!(!trace.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn streaming_error_after_initial_keepalive_should_be_a_terminal_sse_failure() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::DelayedError(
            Duration::from_secs(45),
            EngineError::Deadline,
        )],
    )
    .with_response_headers(headers(&[("x-codex-turn-state", "private-attempt-state")]));
    let response = stream_execution_response(Box::new(session), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key("x-codex-turn-state"));
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let events = parse_sse_events(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&bytes).starts_with(": keep-alive\n\n"));
    let failed = events
        .iter()
        .find(|event| event.event.as_deref() == Some("response.failed"))
        .expect("failure event");
    let payload: Value = serde_json::from_str(&failed.data).unwrap();
    assert_eq!(payload["response"]["error"]["code"], "request_timeout");
    assert!(bytes.ends_with(b"data: [DONE]\n\n"));
    assert_eq!(trace.client_statuses(), vec![200]);
    assert_eq!(trace.snapshot(), vec!["wait_error", "next_error"]);
}

#[tokio::test(start_paused = true)]
async fn exhausted_pool_keeps_the_reset_hint_after_sse_keepalive() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let reset = SystemTime::now() + Duration::from_secs(3600);
    let error = ProviderError::new(
        ProviderErrorKind::AccountPoolQuotaExhausted,
        UpstreamSendState::NotSent,
    )
    .with_quota_reset_at(reset);
    let session = FakeSession::streaming(
        Arc::new(Trace::default()),
        vec![NextStep::DelayedError(
            Duration::from_secs(30),
            EngineError::Provider(error),
        )],
    );
    let response = stream_execution_response(Box::new(session), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let events = parse_sse_events(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let failed = events
        .iter()
        .find(|event| event.event.as_deref() == Some("response.failed"))
        .unwrap();
    let payload: Value = serde_json::from_str(&failed.data).unwrap();
    let detail = &payload["response"]["error"];
    assert_eq!(detail["type"], "usage_limit_reached");
    assert_eq!(
        detail["resets_at"],
        reset.duration_since(UNIX_EPOCH).unwrap().as_secs()
    );
    let seconds = detail["resets_in_seconds"].as_u64().unwrap();
    assert_eq!(detail["headers"]["retry-after"], seconds.to_string());
}

#[tokio::test(start_paused = true)]
async fn streaming_bad_request_preserves_extended_error_fields_before_and_after_keepalive() {
    let mut error = json!({
        "type": "invalid_request_error", "code": "misalignment_policy_violation",
        "message": "synthetic policy error", "misalignment": {"category": "synthetic"},
        "extension": {"opaque": true}
    });
    let failure = || {
        ProviderError::new(ProviderErrorKind::InvalidRequest, UpstreamSendState::Sent)
            .with_client_visible_upstream_response(
                ClientVisibleUpstreamResponse::new(
                    400,
                    Some(b"application/json".to_vec()),
                    Bytes::from(json!({"error": error}).to_string()),
                )
                .with_headers(headers(&[("retry-after", "7"), ("retry-after-ms", "7012")])),
            )
    };
    let immediate = FakeSession::streaming(
        Arc::new(Trace::default()),
        vec![NextStep::Error(EngineError::Provider(failure()))],
    );
    let response = stream_execution_response(Box::new(immediate), None).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"error": error})
    );
    let session = FakeSession::streaming(
        Arc::new(Trace::default()),
        vec![NextStep::DelayedError(
            Duration::from_secs(30),
            EngineError::Provider(failure()),
        )],
    );
    let response = stream_execution_response(Box::new(session), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let events = parse_sse_events(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let failed = events
        .iter()
        .find(|event| event.event.as_deref() == Some("response.failed"))
        .unwrap();
    let payload: Value = serde_json::from_str(&failed.data).unwrap();
    error["headers"] = json!({"retry-after": "7", "retry-after-ms": "7012"});
    assert_eq!(payload["response"]["error"], error);
    assert!(bytes.ends_with(b"data: [DONE]\n\n"));
}

#[tokio::test]
async fn streaming_response_should_disable_proxy_buffering_and_cache_transformation() {
    let session = FakeSession::streaming(
        Arc::new(Trace::default()),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::FinalizeCancelled,
        ],
    )
    .with_response_headers(vec![
        ProviderResponseHeader::new("x-accel-buffering", Bytes::from_static(b"yes")),
        ProviderResponseHeader::new("cache-control", Bytes::from_static(b"public, max-age=60")),
    ]);

    let response = stream_execution_response(Box::new(session), None).await;

    assert_eq!(response.headers()["x-accel-buffering"], "no");
    assert_eq!(
        response.headers()["cache-control"],
        "no-cache, no-transform"
    );
    assert_eq!(
        response
            .headers()
            .get_all("x-accel-buffering")
            .iter()
            .count(),
        1
    );
    assert_eq!(
        response.headers().get_all("cache-control").iter().count(),
        1
    );
}

#[tokio::test]
async fn streaming_response_should_append_ordinary_headers_and_skip_unrepresentable_or_sensitive_ones()
 {
    let trace = Arc::new(Trace::default());
    let headers = vec![
        ProviderResponseHeader::new("x-models-etag", Bytes::from_static(b"models-v2")),
        ProviderResponseHeader::new("X-Model-Etag", Bytes::from_static(b"model-row-v2")),
        ProviderResponseHeader::new(
            "x-codex-turn-state",
            Bytes::from_static(b"turn-state-from-upstream"),
        ),
        ProviderResponseHeader::new("x-future-multi", Bytes::from_static(b"first")),
        ProviderResponseHeader::new("x-future-multi", Bytes::from_static(b"second")),
        ProviderResponseHeader::new("x-future-bytes", Bytes::from_static(b"\xffopaque")),
        ProviderResponseHeader::new(
            "authorization",
            Bytes::from_static(b"should-not-cross-boundary"),
        ),
        ProviderResponseHeader::new("connection", Bytes::from_static(b"x-hop-secret")),
        ProviderResponseHeader::new("x-hop-secret", Bytes::from_static(b"hop-secret")),
        ProviderResponseHeader::new("content-type", Bytes::from_static(b"application/private")),
        ProviderResponseHeader::new("bad\0name", Bytes::from_static(b"unrepresentable")),
    ];
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::Event(delivery(
            started(),
            CommitRequirement::CommitBeforeDelivery,
        ))],
    )
    .with_response_headers(headers);

    let response = stream_execution_response(Box::new(session), None).await;

    assert!(!response.headers().contains_key("x-models-etag"));
    assert!(!response.headers().contains_key("x-model-etag"));
    assert_eq!(
        response
            .headers()
            .get_all("x-future-multi")
            .iter()
            .map(HeaderValue::as_bytes)
            .collect::<Vec<_>>(),
        vec![b"first".as_slice(), b"second".as_slice()]
    );
    assert_eq!(
        response
            .headers()
            .get("x-future-bytes")
            .map(HeaderValue::as_bytes),
        Some(b"\xffopaque".as_slice())
    );
    assert_eq!(
        response
            .headers()
            .get("x-codex-turn-state")
            .and_then(|value| value.to_str().ok()),
        Some("turn-state-from-upstream")
    );
    assert!(response.headers().get("authorization").is_none());
    assert!(response.headers().get("connection").is_none());
    assert!(response.headers().get("x-hop-secret").is_none());
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/event-stream"))
    );
    std::mem::forget(response);
}

#[tokio::test]
async fn streaming_commit_batch_preserves_pre_identity_wire_before_committing() {
    let trace = Arc::new(Trace::default());
    let metadata = ResponseMeta::new("resp_upstream", "public-model");
    let raw_future = Bytes::from_static(
        b"id: evt_before_identity\r\nevent: response.future_metadata\r\nretry: 3000\r\ndata: { \"type\": \"response.future_metadata\", \"opaque\": true }\r\n\r\n",
    );
    let events = vec![
        ProviderEvent::wire(
            ProtocolWireEvent::json_with_raw_sse_metadata(
                "openai",
                Some("response.future_metadata".to_owned()),
                json!({"type":"response.future_metadata","opaque":true}),
                raw_future.clone(),
                Some("evt_before_identity".to_owned()),
                Some(3_000),
            )
            .expect("future wire event"),
        ),
        ProviderEvent::canonical_with_wire(
            vec![GatewayEvent::Started(metadata.clone())],
            ProtocolWireEvent::json(
                "openai",
                Some("response.created".to_owned()),
                json!({
                    "type":"response.created",
                    "response":{"id":"resp_upstream","model":"public-model","status":"in_progress","output":[]}
                }),
            )
            .expect("created wire event"),
        ),
        ProviderEvent::canonical_with_wire(
            vec![GatewayEvent::Completed(metadata)],
            ProtocolWireEvent::json(
                "openai",
                Some("response.completed".to_owned()),
                json!({
                    "type":"response.completed",
                    "response":{"id":"resp_upstream","model":"public-model","status":"completed","output":[]}
                }),
            )
            .expect("completed wire event"),
        ),
    ];
    let batch = CoordinatedEvent::try_batch(events, CommitRequirement::CommitBeforeDelivery)
        .expect("non-empty commit batch");
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::Event(batch), NextStep::FinalizeSuccess],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read SSE body");
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    let future = body.find("response.future_metadata").expect("future event");
    let created = body.find("response.created").expect("created event");
    let completed = body.find("response.completed").expect("completed event");
    assert!(future < created && created < completed);
    assert!(body.as_bytes().starts_with(raw_future.as_ref()));
    assert!(body.contains("resp_upstream"));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert_eq!(trace.client_statuses(), vec![200]);
    assert_eq!(trace.snapshot(), vec!["next_event", "commit", "next_end"]);
    assert!(!trace.is_cancelled());
}

#[tokio::test]
async fn streaming_first_frame_encode_failure_finalizes_delivery_before_commit() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery_provider(
                ProviderEvent::canonical(completed()),
                CommitRequirement::CommitBeforeDelivery,
            )),
            NextStep::FinalizeCancelled,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;

    assert_eq!(
        response.status(),
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(trace.client_statuses(), vec![500]);
    assert!(trace.is_cancelled());
    assert_eq!(trace.snapshot(), vec!["next_event", "delivery_failed"]);
    assert_eq!(
        trace.delivery_errors()[0].kind(),
        GatewayErrorKind::Internal
    );
}

#[tokio::test]
async fn streaming_rate_limit_before_first_frame_should_persist_the_returned_429_status() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::Error(EngineError::Provider(
            ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::NotSent)
                .with_status(429),
        ))],
    );

    let response = stream_execution_response(Box::new(session), None).await;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(trace.client_statuses(), vec![429]);
}

#[tokio::test]
async fn streaming_failure_before_first_frame_should_return_safe_observed_headers() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::Error(EngineError::Provider(ProviderError::new(
            ProviderErrorKind::Unavailable,
            UpstreamSendState::Ambiguous,
        )))],
    )
    .with_response_headers(vec![
        ProviderResponseHeader::new("X-Models-ETag", Bytes::from_static(b"catalog")),
        ProviderResponseHeader::new("x-model-etag", Bytes::from_static(b"row")),
        ProviderResponseHeader::new(
            "x-codex-turn-state",
            Bytes::from_static(b"turn-state-before-close"),
        ),
        ProviderResponseHeader::new(
            "authorization",
            Bytes::from_static(b"must-not-cross-boundary"),
        ),
    ]);

    let response = stream_execution_response(Box::new(session), None).await;

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(!response.headers().contains_key("x-models-etag"));
    assert!(!response.headers().contains_key("x-model-etag"));
    assert_eq!(
        response
            .headers()
            .get("x-codex-turn-state")
            .and_then(|value| value.to_str().ok()),
        Some("turn-state-before-close")
    );
    assert!(response.headers().get("authorization").is_none());
    assert_eq!(trace.client_statuses(), vec![502]);
}

#[tokio::test]
async fn streaming_upstream_http_failure_before_first_frame_should_preserve_raw_response() {
    let trace = Arc::new(Trace::default());
    let raw_body = Bytes::from_static(
        b"{\"error\":{\"message\":\"rate limited\",\"future_field\":{\"kept\":true}},\"top_level\":17}\x00",
    );
    let error = ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
        .with_client_visible_upstream_response(
            ClientVisibleUpstreamResponse::new(
                429,
                Some(b"application/problem+json; charset=utf-8".to_vec()),
                raw_body.clone(),
            )
            .with_headers(vec![
                ProviderResponseHeader::new("retry-after", Bytes::from_static(b"17")),
                ProviderResponseHeader::new("x-request-id", Bytes::from_static(b"req-failure")),
                ProviderResponseHeader::new("x-models-etag", Bytes::from_static(b"catalog-v2")),
                ProviderResponseHeader::new("X-Model-Etag", Bytes::from_static(b"row-v2")),
                ProviderResponseHeader::new("x-future-error", Bytes::from_static(b"first")),
                ProviderResponseHeader::new("x-future-error", Bytes::from_static(b"second")),
                ProviderResponseHeader::new("x-future-bytes", Bytes::from_static(b"\xffopaque")),
            ]),
        );
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![NextStep::Error(EngineError::Provider(error))],
    );

    let response = stream_execution_response(Box::new(session), None).await;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(!response.headers().contains_key("x-models-etag"));
    assert!(!response.headers().contains_key("x-model-etag"));
    assert_eq!(
        response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| value.as_bytes()),
        Some(b"application/problem+json; charset=utf-8".as_slice())
    );
    assert_eq!(
        response
            .headers()
            .get("retry-after")
            .map(|value| value.as_bytes()),
        Some(b"17".as_slice())
    );
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .map(|value| value.as_bytes()),
        Some(b"req-failure".as_slice())
    );
    assert_eq!(
        response
            .headers()
            .get_all("x-future-error")
            .iter()
            .map(|value| value.as_bytes())
            .collect::<Vec<_>>(),
        vec![b"first".as_slice(), b"second".as_slice()]
    );
    assert_eq!(
        response
            .headers()
            .get("x-future-bytes")
            .map(|value| value.as_bytes()),
        Some(b"\xffopaque".as_slice())
    );
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read raw error body"),
        raw_body
    );
    assert_eq!(trace.client_statuses(), vec![429]);
}

#[tokio::test]
async fn buffered_upstream_http_failure_should_preserve_raw_response() {
    let trace = Arc::new(Trace::default());
    let raw_body = Bytes::from_static(b"not-json\xffstill-upstream");
    let error = ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
        .with_client_visible_upstream_response(
            ClientVisibleUpstreamResponse::new(
                503,
                Some(b"application/octet-stream".to_vec()),
                raw_body.clone(),
            )
            .with_headers(headers(&[
                ("X-Models-Etag", "catalog-v2"),
                ("x-model-etag", "row-v2"),
            ])),
        );
    let session = FakeSession::buffered(Arc::clone(&trace), vec![started(), completed()])
        .with_collect_error(EngineError::Provider(error))
        .with_response_headers(vec![
            ProviderResponseHeader::new(
                "x-codex-turn-state",
                Bytes::from_static(b"turn-state-before-close"),
            ),
            ProviderResponseHeader::new(
                "authorization",
                Bytes::from_static(b"must-not-cross-boundary"),
            ),
        ]);

    let response = collect_execution_response(Box::new(session)).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!response.headers().contains_key("x-models-etag"));
    assert!(!response.headers().contains_key("x-model-etag"));
    assert_eq!(
        response
            .headers()
            .get("x-codex-turn-state")
            .and_then(|value| value.to_str().ok()),
        Some("turn-state-before-close")
    );
    assert!(response.headers().get("authorization").is_none());
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read raw error body"),
        raw_body
    );
    assert_eq!(trace.client_statuses(), vec![503]);
}

#[tokio::test]
async fn streaming_canonical_identity_change_does_not_interrupt_wire_delivery() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::Event(delivery_provider(
                mismatched_terminal_event(),
                CommitRequirement::AlreadyCommitted,
            )),
            NextStep::FinalizeSuccess,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read SSE body");

    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("response.completed"));
    assert!(body.contains("resp_other"));
    assert!(!body.contains("response.failed"));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert_eq!(trace.client_statuses(), vec![200]);
    assert!(!trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec!["next_event", "commit", "next_event", "next_end"]
    );
}

#[tokio::test]
async fn streaming_success_should_emit_terminal_event_and_done_marker() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::Event(delivery(
                GatewayEvent::ContentAdded(ContentItem::new(0, ContentKind::Text)),
                CommitRequirement::AlreadyCommitted,
            )),
            NextStep::Event(delivery(
                GatewayEvent::TextDelta(TextDelta {
                    content_index: 0,
                    text: "hello".to_owned(),
                }),
                CommitRequirement::AlreadyCommitted,
            )),
            NextStep::Event(delivery(completed(), CommitRequirement::AlreadyCommitted)),
            NextStep::FinalizeSuccess,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read complete SSE body");
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    assert!(body.contains("event: response.completed"));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert!(!trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec![
            "next_event",
            "commit",
            "next_event",
            "next_event",
            "next_event",
            "next_end",
        ]
    );
}

#[tokio::test]
async fn streaming_finalized_unknown_wire_should_end_cleanly_without_synthetic_failure() {
    let trace = Arc::new(Trace::default());
    let raw = Bytes::from_static(
        b"event: response.future_terminal\ndata: {\"type\":\"response.future_terminal\",\"opaque\":true}\n\n",
    );
    let event = ProviderEvent::wire(
        ProtocolWireEvent::raw_sse("openai", raw.clone()).expect("raw future event"),
    );
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery_provider(
                event,
                CommitRequirement::CommitBeforeDelivery,
            )),
            NextStep::FinalizeSuccess,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read transparent SSE body");

    assert!(body.as_ref().starts_with(raw.as_ref()));
    assert!(body.as_ref().ends_with(b"data: [DONE]\n\n"));
    assert!(!String::from_utf8_lossy(&body).contains("response.failed"));
    assert!(!trace.is_cancelled());
    assert_eq!(trace.snapshot(), vec!["next_event", "commit", "next_end"]);
}

#[tokio::test]
async fn streaming_completed_event_without_finalized_execution_should_fail_closed() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::Event(delivery(completed(), CommitRequirement::AlreadyCommitted)),
            NextStep::End,
            NextStep::FinalizeCancelled,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read failed SSE body");
    tokio::task::yield_now().await;
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    assert!(!body.contains("event: response.completed"));
    assert!(body.contains("response.failed"));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert!(trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec![
            "next_event",
            "commit",
            "next_event",
            "next_end",
            "delivery_failed"
        ]
    );
}

#[tokio::test]
async fn streaming_empty_terminal_should_emit_failure_done_and_cancel_execution() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::End,
            NextStep::FinalizeCancelled,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read failed SSE body");
    tokio::task::yield_now().await;
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    assert!(body.contains("\"code\":\"internal_error\""));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert!(trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec!["next_event", "commit", "next_end", "delivery_failed"]
    );
}

#[tokio::test]
async fn streaming_error_should_emit_client_visible_upstream_details() {
    let trace = Arc::new(Trace::default());
    let error = ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
        .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
            "Your Codex quota is exhausted",
            Some("quota_exhausted".to_owned()),
            Some("rate_limit_error".to_owned()),
        ));
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::Error(EngineError::Provider(error)),
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read SSE body");
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    assert!(body.contains("event: response.failed"));
    assert!(body.contains("Your Codex quota is exhausted"));
    assert!(body.contains("\"code\":\"quota_exhausted\""));
    assert!(body.contains("\"type\":\"rate_limit_error\""));
    assert!(body.ends_with("data: [DONE]\n\n"));
}

#[tokio::test(start_paused = true)]
async fn streaming_content_error_param_survives_keepalive_before_failure() {
    let trace = Arc::new(Trace::default());
    let error = ProviderError::new(
        ProviderErrorKind::InvalidRequest,
        UpstreamSendState::NotSent,
    )
    .with_status(400)
    .with_client_visible_upstream_error(
        ClientVisibleUpstreamError::new(
            "unsupported history content",
            Some("excel_unsupported_content".into()),
            Some("invalid_request_error".into()),
        )
        .with_param("input[103].content[0]"),
    );
    let session = FakeSession::streaming(
        trace,
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::DelayedError(Duration::from_secs(31), EngineError::Provider(error)),
        ],
    );
    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains(": keep-alive\n\n"));
    let frames = parse_sse_events(&body).unwrap();
    let failure = frames
        .iter()
        .find(|frame| frame.event.as_deref() == Some("response.failed"))
        .unwrap();
    let data: Value = serde_json::from_str(&failure.data).unwrap();
    assert_eq!(data["error"]["param"], "input[103].content[0]");
    assert_eq!(data["response"]["error"]["param"], "input[103].content[0]");
    assert_eq!(data["error"]["code"], "excel_unsupported_content");
    assert!(body.ends_with("data: [DONE]\n\n"));
}

#[tokio::test]
async fn streaming_upstream_wire_failure_should_not_be_rewritten_as_a_gateway_error() {
    let trace = Arc::new(Trace::default());
    let raw_failure = Bytes::from_static(
        b"event: response.failed\r\ndata: { \"type\": \"response.failed\", \"response\": { \"id\": \"resp_test\", \"status\": \"failed\", \"error\": { \"code\": \"rate_limit_exceeded\", \"message\": \"upstream raw failure marker\" } } }\r\n\r\n",
    );
    let wire_failure = ProviderEvent::wire(
        ProtocolWireEvent::json_with_raw_sse_metadata(
            "openai",
            Some("response.failed".to_owned()),
            json!({
                "type": "response.failed",
                "response": {
                    "id": "resp_test",
                    "status": "failed",
                    "error": {
                        "code": "rate_limit_exceeded",
                        "message": "upstream raw failure marker"
                    }
                }
            }),
            raw_failure.clone(),
            None,
            None,
        )
        .expect("valid upstream failure wire"),
    );
    let started_wire = ProviderEvent::canonical_with_wire(
        vec![started()],
        ProtocolWireEvent::json(
            "openai",
            Some("response.created".to_owned()),
            json!({
                "type": "response.created",
                "response": {
                    "id": "resp_test",
                    "model": "public-model",
                    "status": "in_progress"
                }
            }),
        )
        .expect("valid upstream started wire"),
    );
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(CoordinatedEvent::single(
                started_wire,
                CommitRequirement::CommitBeforeDelivery,
            )),
            NextStep::Event(CoordinatedEvent::single(
                wire_failure,
                CommitRequirement::AlreadyCommitted,
            )),
            NextStep::Error(EngineError::Provider(ProviderError::new(
                ProviderErrorKind::RateLimited,
                UpstreamSendState::Sent,
            ))),
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read SSE body");

    assert!(
        body.windows(raw_failure.len())
            .any(|frame| frame == raw_failure.as_ref())
    );
    assert_eq!(
        String::from_utf8_lossy(&body)
            .matches("upstream raw failure marker")
            .count(),
        1
    );
    assert!(!String::from_utf8_lossy(&body).contains("resp_proxy_"));
    assert!(String::from_utf8_lossy(&body).ends_with("data: [DONE]\n\n"));
    assert_eq!(
        trace.snapshot(),
        vec!["next_event", "commit", "next_event", "next_error"]
    );
}

#[tokio::test]
async fn streaming_upstream_error_event_should_be_translated_to_response_failed_for_sse() {
    for (error_type, code, client_code, kind, client_status) in [
        (
            "service_unavailable_error",
            "server_is_overloaded",
            "server_error",
            ProviderErrorKind::UpstreamCapacityUnavailable,
            503,
        ),
        (
            "rate_limit_error",
            "turn_rate_limit_exceeded",
            "turn_rate_limit_exceeded",
            ProviderErrorKind::RateLimited,
            429,
        ),
    ] {
        let trace = Arc::new(Trace::default());
        let error_data = json!({
            "type": "error",
            "status": 429,
            "headers": {"Retry-After": "24", "retry-after-ms": "24000", "x-request-id": "req_test"},
            "error": {
                "type": error_type,
                "code": code,
                "message": "Our servers are currently overloaded. Please try again later.",
                "param": null,
                "future_error_field": {"keep": true}
            },
            "sequence_number": 2,
            "future_event_field": {"keep": true}
        });
        let projected_error_frame = Bytes::from(encode_sse_event("error", &error_data.to_string()));
        let error_wire = ProviderEvent::wire(
            ProtocolWireEvent::json_with_raw_sse_metadata(
                "openai",
                Some("error".to_owned()),
                error_data,
                projected_error_frame,
                None,
                None,
            )
            .expect("valid upstream error wire"),
        );
        let started_wire = ProviderEvent::canonical_with_wire(
            vec![started()],
            ProtocolWireEvent::json(
                "openai",
                Some("response.created".to_owned()),
                json!({
                    "type": "response.created",
                    "response": {
                        "id": "resp_test",
                        "model": "public-model",
                        "status": "in_progress",
                        "future_response_field": {"keep": true}
                    }
                }),
            )
            .expect("valid upstream started wire"),
        );
        let session = FakeSession::streaming(
            Arc::clone(&trace),
            vec![
                NextStep::Event(CoordinatedEvent::single(
                    started_wire,
                    CommitRequirement::CommitBeforeDelivery,
                )),
                NextStep::Event(CoordinatedEvent::single(
                    error_wire,
                    CommitRequirement::AlreadyCommitted,
                )),
                NextStep::Error(EngineError::Provider(ProviderError::new(
                    kind,
                    UpstreamSendState::Sent,
                ))),
            ],
        );

        let response = stream_execution_response(Box::new(session), None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read SSE body");
        let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");
        let events = parse_sse_events(&body).expect("translated SSE should parse");
        let failed = events
            .iter()
            .find(|event| event.event.as_deref() == Some("response.failed"))
            .expect("translated response.failed event");
        let failed: Value = serde_json::from_str(&failed.data).expect("response.failed JSON");
        let mut expected = json!({
            "type": "response.failed",
            "status": client_status,
            "headers": {"x-request-id": "req_test"},
            "response": {
                "id": "resp_test",
                "model": "public-model",
                "status": "failed",
                "error": {
                    "type": error_type,
                    "code": client_code,
                    "message": "Our servers are currently overloaded. Please try again later.",
                    "param": null,
                    "future_error_field": {"keep": true}
                },
                "future_response_field": {"keep": true}
            },
            "sequence_number": 2,
            "future_event_field": {"keep": true}
        });
        expected["headers"]["Retry-After"] = json!("24");
        expected["headers"]["retry-after-ms"] = json!("24000");
        expected["response"]["error"]["headers"] =
            json!({"retry-after": "24", "retry-after-ms": "24000"});

        assert_eq!(
            (
                failed,
                body.matches("event: response.failed").count(),
                body.contains("event: error\n"),
                body.ends_with("data: [DONE]\n\n"),
            ),
            (expected, 1, false, true),
            "{code}"
        );
    }
}

#[tokio::test]
async fn atomic_uncommitted_upstream_failure_batch_should_be_forwarded_once() {
    let trace = Arc::new(Trace::default());
    let raw_created = Bytes::from_static(
        b"event: response.created\r\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_atomic_api\",\"model\":\"public-model\",\"status\":\"in_progress\"}}\r\n\r\n",
    );
    let raw_failure = Bytes::from_static(
        b"event: response.failed\r\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_atomic_api\",\"status\":\"failed\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"atomic upstream marker\"}}}\r\n\r\n",
    );
    let started_wire = ProviderEvent::canonical_with_wire(
        vec![started()],
        ProtocolWireEvent::json_with_raw_sse_metadata(
            "openai",
            Some("response.created".to_owned()),
            json!({
                "type": "response.created",
                "response": {
                    "id": "resp_atomic_api",
                    "model": "public-model",
                    "status": "in_progress"
                }
            }),
            raw_created.clone(),
            None,
            None,
        )
        .expect("valid upstream started wire"),
    );
    let failed_wire = ProviderEvent::wire(
        ProtocolWireEvent::json_with_raw_sse_metadata(
            "openai",
            Some("response.failed".to_owned()),
            json!({
                "type": "response.failed",
                "response": {
                    "id": "resp_atomic_api",
                    "status": "failed",
                    "error": {
                        "code": "rate_limit_exceeded",
                        "message": "atomic upstream marker"
                    }
                }
            }),
            raw_failure.clone(),
            None,
            None,
        )
        .expect("valid upstream failure wire"),
    );
    let batch = CoordinatedEvent::try_batch(
        vec![started_wire, failed_wire],
        CommitRequirement::CommitBeforeDelivery,
    )
    .expect("atomic failure delivery");
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(batch),
            NextStep::Error(EngineError::Provider(ProviderError::new(
                ProviderErrorKind::RateLimited,
                UpstreamSendState::Sent,
            ))),
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read SSE body");
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    assert_eq!(body.matches("atomic upstream marker").count(), 1);
    assert_eq!(body.matches("event: response.failed").count(), 1);
    assert!(body.contains(std::str::from_utf8(&raw_created).expect("created frame")));
    assert!(body.contains(std::str::from_utf8(&raw_failure).expect("failure frame")));
    assert!(!body.contains("Upstream capacity is temporarily unavailable."));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert_eq!(trace.snapshot(), vec!["next_event", "commit", "next_error"]);
}

#[tokio::test]
async fn streaming_second_commit_request_should_fail_and_finalize_once() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::Event(delivery(
                completed(),
                CommitRequirement::CommitBeforeDelivery,
            )),
            NextStep::FinalizeCancelled,
        ],
    );

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read failed SSE body");
    let body = String::from_utf8(body.to_vec()).expect("SSE is UTF-8");

    assert!(body.contains("response.failed"));
    assert!(body.ends_with("data: [DONE]\n\n"));
    assert!(trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec!["next_event", "commit", "next_event", "delivery_failed"]
    );
}

#[tokio::test(start_paused = true)]
async fn disconnect_during_failed_commit_preserves_the_original_finalization() {
    for streaming in [true, false] {
        let trace = Arc::new(Trace::default());
        trace.delay_failure.store(true, Ordering::Relaxed);
        let session = if streaming {
            FakeSession::streaming(
                trace.clone(),
                vec![NextStep::Event(delivery(
                    started(),
                    CommitRequirement::CommitBeforeDelivery,
                ))],
            )
        } else {
            FakeSession::buffered(trace.clone(), vec![started(), completed()])
        }
        .with_commit_failure();
        let send = async move {
            if streaming {
                stream_execution_response(Box::new(session), None).await
            } else {
                collect_execution_response(Box::new(session)).await
            }
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(1), send)
                .await
                .is_err()
        );
        assert_eq!(trace.snapshot().last(), Some(&"settling_failure"));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(trace.snapshot().last(), Some(&"delivery_failed"));
        assert_eq!(trace.delivery_errors().len(), 1);
        assert_eq!(trace.client_statuses(), vec![500]);
    }
}

#[tokio::test]
async fn live_success_preserves_model_refresh_headers() {
    use crate::openai::live::{LIVE_KEY, LiveCapture};
    let body = ProtocolWireEvent::raw_http_body("openai", Bytes::from_static(b"v=0")).unwrap();
    let session = FakeSession::buffered_provider(Arc::default(), vec![ProviderEvent::wire(body)])
        .with_response_headers(headers(&[
            ("x-models-etag", "live-catalog"),
            ("x-model-etag", "live-row"),
        ]));
    let response = api_router(LiveCapture::with_session(session))
        .await
        .oneshot(
            Request::post("/v1/live")
                .header(AUTHORIZATION, format!("Bearer {LIVE_KEY}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"sdp":"v=0"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(response.headers()["x-models-etag"], "live-catalog");
    assert_eq!(response.headers()["x-model-etag"], "live-row");
}

#[tokio::test]
async fn live_commit_failure_records_the_returned_status_before_session_handoff() {
    use crate::openai::live::{LIVE_KEY, LiveCapture};

    let trace = Arc::new(Trace::default());
    let body = ProtocolWireEvent::raw_http_body("openai", Bytes::from_static(b"v=0")).unwrap();
    let session = FakeSession::buffered_provider(trace.clone(), vec![ProviderEvent::wire(body)])
        .with_commit_failure();
    let response = api_router(LiveCapture::with_session(session))
        .await
        .oneshot(
            Request::post("/v1/live")
                .header(AUTHORIZATION, format!("Bearer {LIVE_KEY}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"sdp":"v=0"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(trace.snapshot(), ["collect", "commit", "delivery_failed"]);
    assert_eq!(trace.client_statuses(), vec![500]);
}

#[tokio::test]
async fn streaming_commit_failure_should_not_deliver_the_prepared_first_frame() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::streaming(
        Arc::clone(&trace),
        vec![
            NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
            NextStep::FinalizeCancelled,
        ],
    )
    .with_commit_failure();

    let response = stream_execution_response(Box::new(session), None).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read error response");

    assert_eq!(
        response_status_from_body(&body).as_deref(),
        Some("internal_error")
    );
    assert_eq!(trace.client_statuses(), vec![500]);
    assert!(trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec!["next_event", "commit", "delivery_failed"]
    );
    assert_eq!(
        trace.delivery_errors()[0].kind(),
        GatewayErrorKind::Internal
    );
}

#[tokio::test]
async fn buffered_response_commits_only_after_complete_json_is_encoded() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::buffered(Arc::clone(&trace), vec![started(), completed()]);

    let response = collect_execution_response(Box::new(session)).await;
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read JSON body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("valid response JSON");

    assert_eq!(json["id"], "resp_test");
    assert_eq!(trace.client_statuses(), vec![200]);
    assert_eq!(trace.snapshot(), vec!["collect", "commit"]);
    assert!(!trace.is_cancelled());
}

#[tokio::test]
async fn buffered_response_should_preserve_complete_tool_output_and_usage() {
    let trace = Arc::new(Trace::default());
    let expected = json!({
        "id": "resp_test",
        "object": "response",
        "model": "public-model",
        "status": "completed",
        "output": [
            {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Checking the weather."}]
            },
            {
                "type": "function_call",
                "id": "fc_next",
                "call_id": "call_next",
                "name": "weather",
                "arguments": "{\"city\":\"Shanghai\"}",
                "status": "completed"
            }
        ],
        "usage": {"input_tokens": 3, "output_tokens": 1, "total_tokens": 4}
    });
    let terminal = ProviderEvent::canonical_with_wire(
        vec![completed()],
        ProtocolWireEvent::json(
            "openai",
            Some("response.completed".to_owned()),
            json!({"type": "response.completed", "response": expected.clone()}),
        )
        .expect("complete upstream response"),
    );
    let session = FakeSession::buffered_provider(
        Arc::clone(&trace),
        vec![provider_event_for_fact(started()), terminal],
    );

    let response = collect_execution_response(Box::new(session)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("complete JSON body");
    let actual: Value = serde_json::from_slice(&body).expect("single JSON response");

    assert_eq!(actual, expected);
    assert_eq!(trace.snapshot(), vec!["collect", "commit"]);
    assert!(!trace.is_cancelled());
}

#[tokio::test]
async fn buffered_response_preserves_long_model_names_without_account_refresh_hints() {
    let trace = Arc::new(Trace::default());
    let model = format!("gpt-{}", "x".repeat(512));
    let header = ProviderResponseHeader::new("openai-model", Bytes::from(model.clone()));
    let session = FakeSession::buffered(Arc::clone(&trace), vec![started(), completed()])
        .with_response_headers(vec![
            header,
            ProviderResponseHeader::new("X-Models-ETag", Bytes::from_static(b"catalog")),
            ProviderResponseHeader::new("x-model-etag", Bytes::from_static(b"row")),
            ProviderResponseHeader::new("etag", Bytes::from_static(br#""body-v1""#)),
        ]);

    let response = collect_execution_response(Box::new(session)).await;

    assert!(!response.headers().contains_key("x-models-etag"));
    assert!(!response.headers().contains_key("x-model-etag"));
    assert_eq!(response.headers()["etag"], r#""body-v1""#);
    assert_eq!(
        response
            .headers()
            .get("openai-model")
            .and_then(|value| value.to_str().ok()),
        Some(model.as_str())
    );
}

#[tokio::test]
async fn buffered_encode_failure_finalizes_delivery_without_commit() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::buffered_provider(
        Arc::clone(&trace),
        vec![ProviderEvent::canonical(completed())],
    );

    let response = collect_execution_response(Box::new(session)).await;

    assert_eq!(
        response.status(),
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(trace.client_statuses(), vec![500]);
    assert!(trace.is_cancelled());
    assert_eq!(trace.snapshot(), vec!["collect", "delivery_failed"]);
    let errors = trace.delivery_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind(), GatewayErrorKind::UpstreamUnavailable);
    assert_eq!(
        errors[0].client_error_code(),
        Some("incompatible_upstream_response")
    );
}

#[tokio::test]
async fn buffered_commit_failure_should_cancel_after_encoding_without_returning_success() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::buffered(Arc::clone(&trace), vec![started(), completed()])
        .with_commit_failure();

    let response = collect_execution_response(Box::new(session)).await;
    let status = response.status();

    assert_eq!(status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(trace.client_statuses(), vec![500]);
    assert!(trace.is_cancelled());
    assert_eq!(
        trace.snapshot(),
        vec!["collect", "commit", "delivery_failed"]
    );
    assert_eq!(
        trace.delivery_errors()[0].kind(),
        GatewayErrorKind::Internal
    );
}

#[tokio::test]
async fn dropping_buffered_handler_before_commit_cancels_execution() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::pending_buffered(Arc::clone(&trace));
    let task = tokio::spawn(async move { collect_execution_response(Box::new(session)).await });
    tokio::task::yield_now().await;

    task.abort();
    let _ = task.await;
    tokio::task::yield_now().await;

    assert!(trace.is_cancelled());
    assert!(trace.delivery_errors().is_empty());
    assert!(!trace.snapshot().contains(&"commit"));
}

#[tokio::test]
async fn buffered_rate_limit_should_persist_the_returned_429_status() {
    let trace = Arc::new(Trace::default());
    let session = FakeSession::buffered(Arc::clone(&trace), Vec::new()).with_collect_error(
        EngineError::Provider(
            ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::NotSent)
                .with_status(429),
        ),
    );

    let response = collect_execution_response(Box::new(session)).await;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(trace.client_statuses(), vec![429]);
}

fn response_status_from_body(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    value.pointer("/error/code")?.as_str().map(str::to_owned)
}

const MODEL_REQUEST_ID: &str = "req_model_correlation";

struct SessionExecution {
    client: AuthenticatedClient,
    session: Mutex<Option<Box<dyn ExecutionSession>>>,
    digests: Mutex<Weak<StringDigests>>,
}

impl ExecutionService for SessionExecution {
    fn authenticate(&self, _: &str) -> Result<AuthenticatedClient, ClientAuthenticationError> {
        Ok(self.client.clone())
    }

    fn public_models(&self, _: &AuthenticatedClient) -> Vec<PublicModelId> {
        Vec::new()
    }

    fn contains_public_model(&self, _: &AuthenticatedClient, _: &PublicModelId) -> bool {
        true
    }

    fn start(
        &self,
        request: StartExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async move {
            if let Operation::Generate(generation) = &request.operation {
                *self.digests.lock().unwrap() = generation.string_digests();
            }
            Ok(StartedExecution {
                request_id: ModelRequestId::new(MODEL_REQUEST_ID).unwrap(),
                created_at: std::time::SystemTime::now(),
                stream: request.metadata.stream,
                session: self.session.lock().unwrap().take().expect("one execution"),
            })
        })
    }

    fn start_provider_endpoint(
        &self,
        _: StartProviderExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async { panic!("Responses must use model execution") })
    }
}

async fn response(
    provider: &str,
    session: FakeSession,
    streaming: bool,
) -> axum::response::Response {
    response_with_stream_field(provider, session, Some(streaming)).await
}

async fn response_with_stream_field(
    provider: &str,
    session: FakeSession,
    streaming: Option<bool>,
) -> axum::response::Response {
    let execution = Arc::new(SessionExecution {
        client: authenticated_client_for_provider("sk_correlation_test", provider),
        session: Mutex::new(Some(Box::new(session))),
        digests: Mutex::default(),
    });
    let mut body = json!({"model": "model-a", "input": "synthetic"});
    if let Some(streaming) = streaming {
        body["stream"] = json!(streaming);
    }
    api_router(execution)
        .await
        .oneshot(
            Request::post("/v1/responses")
                .header(AUTHORIZATION, "Bearer sk_correlation_test")
                .header("x-request-id", "caller-chosen-not-a-model-id")
                .header("user-agent", "AnotherTerminal/1.0")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn upload_digests_survive_first_event_wait_but_not_delivery_or_cancellation() {
    let output = "abc".repeat(64_000);
    let wire = Bytes::from(
        json!({"model":"model-a","stream":true,"input":[
            {"type":"function_call_output","call_id":"tool","output":output}
        ]})
        .to_string(),
    );
    for cancel in [false, true] {
        let trace = Arc::new(Trace::default());
        let session = FakeSession::streaming(
            trace.clone(),
            vec![
                NextStep::DelayedEvent(
                    Duration::from_secs(20),
                    delivery(started(), CommitRequirement::CommitBeforeDelivery),
                ),
                NextStep::Event(delivery(completed(), CommitRequirement::AlreadyCommitted)),
                NextStep::FinalizeSuccess,
            ],
        );
        let execution = Arc::new(SessionExecution {
            client: authenticated_client_for_provider("sk_correlation_test", "openai"),
            session: Mutex::new(Some(Box::new(session))),
            digests: Mutex::default(),
        });
        let chunks = [wire.slice(..8192), wire.slice(8192..)];
        let response = api_router(execution.clone())
            .await
            .oneshot(
                Request::post("/v1/responses")
                    .header(AUTHORIZATION, "Bearer sk_correlation_test")
                    .body(Body::from_stream(futures::stream::iter(
                        chunks.map(Ok::<_, std::io::Error>),
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body = response.into_body().into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap(), ": keep-alive\n\n");
        assert_eq!(trace.snapshot(), ["wait_event"]);
        let digests = execution.digests.lock().unwrap().clone();
        assert!(
            digests
                .upgrade()
                .expect("first attempt still pending")
                .lookup(output.as_bytes())
                .is_some()
        );
        if cancel {
            drop(body);
            assert!(trace.is_cancelled());
        } else {
            let frame = body.next().await.unwrap().unwrap();
            assert!(String::from_utf8_lossy(&frame).contains("response.created"));
            assert!(digests.upgrade().is_none());
            let frame = body.next().await.unwrap().unwrap();
            assert!(String::from_utf8_lossy(&frame).contains("response.completed"));
        }
        assert!(digests.upgrade().is_none());
    }
}

#[tokio::test]
async fn http_responses_should_only_stream_when_stream_is_explicitly_true() {
    for (streaming, expected_content_type) in [
        (None, "application/json"),
        (Some(false), "application/json"),
        (Some(true), "text/event-stream"),
    ] {
        let trace = Arc::new(Trace::default());
        let session = if streaming == Some(true) {
            FakeSession::streaming(
                trace,
                vec![
                    NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
                    NextStep::Event(delivery(completed(), CommitRequirement::AlreadyCommitted)),
                    NextStep::FinalizeSuccess,
                ],
            )
        } else {
            FakeSession::buffered(trace, vec![started(), completed()])
        };

        let response = response_with_stream_field("openai", session, streaming).await;

        assert_eq!(response.status(), StatusCode::OK, "stream={streaming:?}");
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            expected_content_type,
            "stream={streaming:?}"
        );
        let body = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("response body");
        if streaming == Some(true) {
            assert!(
                body.starts_with(b"event:") || body.starts_with(b"data:"),
                "streaming response must be SSE"
            );
        } else {
            serde_json::from_slice::<Value>(&body).expect("buffered response must be JSON");
        }
    }
}

fn headers(values: &[(&str, &'static str)]) -> Vec<ProviderResponseHeader> {
    values
        .iter()
        .map(|(name, value)| {
            ProviderResponseHeader::new(*name, Bytes::from_static(value.as_bytes()))
        })
        .collect()
}

fn failed_session(streaming: bool, error: EngineError) -> FakeSession {
    let trace = Arc::new(Trace::default());
    if streaming {
        FakeSession::streaming(trace, vec![NextStep::Error(error)])
    } else {
        FakeSession::buffered(trace, Vec::new()).with_collect_error(error)
    }
}

#[tokio::test]
async fn response_ids_are_provider_and_client_independent() {
    let cases: &[(&[(&str, &str)], &str)] = &[
        (&[], MODEL_REQUEST_ID),
        (&[("x-request-id", "upstream-primary")], "upstream-primary"),
        (&[("x-oai-request-id", "upstream-alias")], "upstream-alias"),
        (
            &[("x-openai-request-id", "upstream-openai")],
            "upstream-openai",
        ),
        (&[("x-ms-request-id", "upstream-ms")], "upstream-ms"),
        (&[("cf-ray", "trace-only")], MODEL_REQUEST_ID),
        (
            &[
                ("x-request-id", "upstream-primary"),
                ("x-oai-request-id", "upstream-alias"),
            ],
            "upstream-primary",
        ),
        (
            &[
                ("x-request-id", " "),
                ("x-oai-request-id", "upstream-alias"),
            ],
            "upstream-alias",
        ),
        (&[("x-request-id", "")], MODEL_REQUEST_ID),
        (
            &[
                ("x-request-id", "é"),
                ("x-oai-request-id", " "),
                ("x-openai-request-id", ""),
                ("x-ms-request-id", "upstream-ms"),
            ],
            "upstream-ms",
        ),
        (
            &[
                ("x-openai-request-id", "upstream-openai"),
                ("x-ms-request-id", "upstream-ms"),
            ],
            "upstream-openai",
        ),
    ];
    for provider in ["openai", "xai"] {
        for streaming in [false, true] {
            for (upstream_headers, expected) in cases {
                let trace = Arc::new(Trace::default());
                let session = if streaming {
                    FakeSession::streaming(
                        trace,
                        vec![
                            NextStep::Event(delivery(
                                started(),
                                CommitRequirement::CommitBeforeDelivery,
                            )),
                            NextStep::Event(delivery(
                                completed(),
                                CommitRequirement::AlreadyCommitted,
                            )),
                            NextStep::FinalizeSuccess,
                        ],
                    )
                } else {
                    FakeSession::buffered(trace, vec![started(), completed()])
                }
                .with_response_headers(headers(upstream_headers));
                let response = response(provider, session, streaming).await;
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(response.headers()["x-request-id"], *expected);
                assert_eq!(response.headers()["x-gateway-request-id"], MODEL_REQUEST_ID);
                for (name, value) in *upstream_headers {
                    if *name != "x-request-id" {
                        assert_eq!(response.headers()[*name].as_bytes(), value.as_bytes());
                    }
                }
                assert!(
                    !to_bytes(response.into_body(), 64 * 1024)
                        .await
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }
}

#[tokio::test]
async fn failure_ids_prefer_the_actual_error_over_session_headers() {
    for provider in ["openai", "xai"] {
        for streaming in [false, true] {
            for upstream_headers in [
                vec![],
                headers(&[("x-oai-request-id", "actual-error")]),
                headers(&[("x-openai-request-id", "actual-error")]),
                headers(&[("x-ms-request-id", "actual-error")]),
            ] {
                let expected = if upstream_headers.is_empty() {
                    MODEL_REQUEST_ID
                } else {
                    "actual-error"
                };
                let raw =
                    Bytes::from_static(br#"{"error":{"message":"synthetic upstream detail"}}"#);
                let mut error =
                    ProviderError::new(ProviderErrorKind::InvalidRequest, UpstreamSendState::Sent)
                        .with_client_visible_upstream_response(
                            ClientVisibleUpstreamResponse::new(
                                422,
                                Some(b"application/json".to_vec()),
                                raw.clone(),
                            )
                            .with_headers(upstream_headers),
                        );
                if expected == "actual-error" {
                    error = error.with_upstream_request_id(OpaqueUpstreamValue::new("stale-fact"));
                }
                let session = failed_session(streaming, EngineError::Provider(error))
                    .with_response_headers(headers(&[
                        ("x-request-id", "earlier-session"),
                        ("x-openai-request-id", "earlier-openai"),
                        ("x-ms-request-id", "earlier-ms"),
                    ]));
                let response = response(provider, session, streaming).await;
                assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
                assert_eq!(response.headers()["x-request-id"], expected);
                assert_eq!(response.headers()["x-gateway-request-id"], MODEL_REQUEST_ID);
                for name in ["x-openai-request-id", "x-ms-request-id"] {
                    if let Some(value) = response.headers().get(name) {
                        assert_eq!(value, "actual-error");
                    }
                }
                assert_eq!(to_bytes(response.into_body(), 4096).await.unwrap(), raw);
            }

            let error =
                ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
                    .with_status(503)
                    .with_upstream_request_id(OpaqueUpstreamValue::new("body-read-error"));
            let session = failed_session(streaming, EngineError::Provider(error))
                .with_response_headers(headers(&[
                    ("x-request-id", "earlier-session"),
                    ("x-oai-request-id", "earlier-alias"),
                    ("x-openai-request-id", "earlier-openai"),
                    ("x-ms-request-id", "earlier-ms"),
                ]));
            let response = response(provider, session, streaming).await;
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert_eq!(response.headers()["x-request-id"], "body-read-error");
            assert_eq!(response.headers().get_all("x-request-id").iter().count(), 1);
            for name in ["x-oai-request-id", "x-openai-request-id", "x-ms-request-id"] {
                assert!(response.headers().get(name).is_none());
            }
            assert_eq!(response.headers()["x-gateway-request-id"], MODEL_REQUEST_ID);
        }
    }
}

#[tokio::test]
async fn local_execution_failure_uses_the_existing_model_id() {
    for provider in ["openai", "xai"] {
        for streaming in [false, true] {
            let session =
                failed_session(streaming, EngineError::Deadline).with_response_headers(headers(&[
                    ("x-request-id", "opening-primary"),
                    ("x-oai-request-id", "opening-alias"),
                    ("x-codex-turn-state", "retained-turn-state"),
                ]));
            let response = response(provider, session, streaming).await;
            assert_eq!(response.headers()["x-request-id"], MODEL_REQUEST_ID);
            assert_eq!(response.headers()["x-gateway-request-id"], MODEL_REQUEST_ID);
            assert!(response.headers().get("x-oai-request-id").is_none());
            assert_eq!(
                response.headers()["x-codex-turn-state"],
                "retained-turn-state"
            );
        }
    }
}

#[tokio::test]
async fn streaming_errors_after_commit_preserve_upstream_retry_headers() {
    for (kind, code, expected) in [
        (
            ProviderErrorKind::UpstreamCapacityUnavailable,
            "server_is_overloaded",
            "server_error",
        ),
        (
            ProviderErrorKind::UpstreamCapacityUnavailable,
            "slow_down",
            "server_error",
        ),
        (
            ProviderErrorKind::QuotaExhausted,
            "previous_response_not_found",
            "previous_response_not_found",
        ),
    ] {
        let trace = Arc::new(Trace::default());
        let error = ProviderError::new(kind, UpstreamSendState::Sent)
            .with_client_visible_upstream_response(
                ClientVisibleUpstreamResponse::new(400, None, Bytes::new()).with_headers(vec![
                    ProviderResponseHeader::new("Retry-After", Bytes::from_static(b"309")),
                    ProviderResponseHeader::new("retry-after-ms", Bytes::from_static(b"309001")),
                    ProviderResponseHeader::new("x-unrelated", Bytes::from_static(b"omit")),
                ]),
            )
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "busy",
                Some(code.to_owned()),
                Some("service_unavailable_error".to_owned()),
            ));
        let session = FakeSession::streaming(
            Arc::clone(&trace),
            vec![
                NextStep::Event(delivery(started(), CommitRequirement::CommitBeforeDelivery)),
                NextStep::Error(EngineError::Provider(error)),
            ],
        );
        let response = stream_execution_response(Box::new(session), None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 16 * 1024)
            .await
            .expect("SSE body");
        let text = std::str::from_utf8(&body).expect("UTF-8");
        let events = parse_sse_events(text).expect("SSE");
        let failed = events
            .iter()
            .find(|event| event.event.as_deref() == Some("response.failed"))
            .expect("failed event");
        let failed: Value = serde_json::from_str(&failed.data).expect("JSON");
        assert_eq!(failed["response"]["error"]["code"], expected);
        assert_eq!(
            failed["response"]["error"]["headers"],
            json!({"retry-after": "309", "retry-after-ms": "309001"})
        );
        assert_eq!(failed["response"]["error"]["message"], "busy");
        assert_eq!(text.matches("event: response.failed").count(), 1);
        assert!(text.ends_with("data: [DONE]\n\n"));
    }
}
