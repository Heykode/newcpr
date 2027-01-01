use super::*;
use gateway_core::diagnostics::request_capture::{RequestCaptureFactory, RequestCaptureObserver};

#[derive(Default)]
struct Evidence {
    bodies: Mutex<Vec<(&'static str, Vec<u8>)>>,
    facts: Mutex<Vec<(&'static str, Value)>>,
}
impl RequestCaptureObserver for Evidence {
    fn body(&self, stage: &'static str, _: u32, _: Option<u64>, bytes: &[u8]) {
        self.bodies.lock().unwrap().push((stage, bytes.to_vec()));
    }
    fn fact(&self, stage: &'static str, _: u32, data: &Value) {
        self.facts.lock().unwrap().push((stage, data.clone()));
    }
}
#[derive(Default)]
struct Captures(Mutex<Vec<Arc<Evidence>>>);
impl RequestCaptureFactory for Captures {
    fn start(&self, _: &str, _: &str, _: &[&str]) -> Option<Arc<dyn RequestCaptureObserver>> {
        let evidence = Arc::new(Evidence::default());
        self.0.lock().unwrap().push(evidence.clone());
        Some(evidence)
    }
}

struct Admissions(ClientAdmissionDecision);
impl ClientAdmissionPort for Admissions {
    fn admit(
        &self,
        _: ClientAdmissionRequest,
    ) -> BoxFuture<'_, Result<ClientAdmissionDecision, ClientAdmissionError>> {
        Box::pin(async { Ok(self.0) })
    }
    fn release<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a ModelRequestId,
    ) -> BoxFuture<'a, Result<bool, ClientAdmissionError>> {
        Box::pin(async { Ok(true) })
    }
    fn restore(
        &self,
        _: ClientAdmissionRecovery,
    ) -> BoxFuture<'_, Result<ClientAdmissionRestoreResult, ClientAdmissionError>> {
        Box::pin(async { unreachable!("capture fixture has no recovery") })
    }
}

struct CaptureProvider {
    calls: AtomicUsize,
    reject_odd: bool,
}
#[async_trait]
impl Provider for CaptureProvider {
    fn name(&self) -> &'static str {
        "openai"
    }
    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        Default::default()
    }
    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }
    async fn execute(
        &self,
        request: ProviderRequest,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        let round = self.calls.fetch_add(1, Ordering::SeqCst);
        let trace = context.trace();
        trace.record(
            "account.selection",
            json!({"selectedAccountId":"acct_api_test"}),
        );
        trace.capture_request(
            "upstream.request.body",
            &serde_json::to_vec(&json!({"round":round})).unwrap(),
        );
        if self.reject_odd && round % 2 == 1 {
            trace.capture(
                "upstream.error.body",
                br#"{"error":{"message":"fixture rejection"}}"#,
            );
            return Err(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::Sent,
            )
            .with_status(422));
        }
        let response = format!("resp_capture_{round}");
        let meta = ResponseMeta::new(&response, "model-a");
        let events = [
            ProviderEvent::canonical_with_wire(
                vec![GatewayEvent::Started(meta.clone())],
                ProtocolWireEvent::json("openai", Some("response.created".into()),
                    json!({"type":"response.created","response":{"id":response,"model":"model-a","status":"in_progress"}})).unwrap(),
            ),
            ProviderEvent::canonical_with_wire(
                vec![GatewayEvent::Completed(meta)],
                ProtocolWireEvent::json("openai", Some("response.completed".into()),
                    json!({"type":"response.completed","response":{"id":response,"model":"model-a","status":"completed","output":[]}})).unwrap(),
            ),
        ];
        Ok(ProviderStream::new(
            ProviderCallMetadata::new(
                request.candidate().provider().clone(),
                request.candidate().upstream_model().unwrap().clone(),
                ProviderAccountId::new("acct_api_test").unwrap(),
                UpstreamTransport::new("http_sse").unwrap(),
            ),
            futures::stream::iter(events.map(Ok)),
            (),
        ))
    }
}

async fn app(captures: Arc<Captures>, first_round: usize) -> axum::Router {
    app_with_admissions(
        captures,
        first_round,
        Arc::new(SettlementPorts::default()),
        ClientAdmissionDecision::Granted,
    )
    .await
}

async fn app_with_admissions(
    captures: Arc<Captures>,
    first_round: usize,
    store: Arc<SettlementPorts>,
    decision: ClientAdmissionDecision,
) -> axum::Router {
    api_router(Arc::new(
        DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(snapshot("sk_capture_fixture", "openai")),
            store.clone(),
            ProviderRegistry::new([Arc::new(CaptureProvider {
                calls: AtomicUsize::new(first_round),
                reject_odd: true,
            }) as Arc<dyn Provider>])
            .unwrap(),
            Arc::new(Admissions(decision)),
            store,
            Arc::new(UnusedContinuation),
            Arc::new(IgnoredClientApiKeyUsage),
        )
        .with_captures(captures),
    ))
    .await
}

#[tokio::test]
#[ignore = "explicit native benchmark only"]
async fn bench_native_requests() {
    use hyper_util::rt::TokioIo;
    use std::time::Instant;

    let samples: usize = std::env::var("CPR_BENCH_SAMPLES").unwrap().parse().unwrap();
    let store = Arc::new(SettlementPorts::default());
    let provider = Arc::new(CaptureProvider {
        calls: AtomicUsize::new(0),
        reject_odd: false,
    });
    let router = api_router(Arc::new(DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot("sk_capture_fixture", "openai")),
        store.clone(),
        ProviderRegistry::new([provider.clone() as Arc<dyn Provider>]).unwrap(),
        Arc::new(Admissions(ClientAdmissionDecision::Granted)),
        store.clone(),
        Arc::new(UnusedContinuation),
        Arc::new(IgnoredClientApiKeyUsage),
    )))
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    let client = tokio::spawn(connection);
    let mut upgrade = format!("ws://{address}/v1/responses")
        .into_client_request()
        .unwrap();
    upgrade
        .headers_mut()
        .insert(AUTHORIZATION, "Bearer sk_capture_fixture".parse().unwrap());
    let (mut socket, _) = connect_async(upgrade).await.unwrap();
    let mut ids = std::collections::BTreeSet::new();
    for round in 0..=samples {
        for kind in ["http", "sse", "ws"] {
            let started = Instant::now();
            let (first, response) = tokio::time::timeout(Duration::from_secs(10), async {
                let mut first = None;
                let body = json!({"model":"model-a","input":"synthetic","stream":kind != "http"});
                if kind == "ws" {
                    let mut frame = body;
                    frame["type"] = json!("response.create");
                    socket
                        .send(ClientMessage::Text(frame.to_string().into()))
                        .await
                        .unwrap();
                    loop {
                        let msg = socket.next().await.unwrap().unwrap();
                        if !msg.is_text() {
                            continue;
                        }
                        first.get_or_insert_with(|| started.elapsed());
                        let value: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                        assert_ne!(value["type"], "error");
                        if value["type"] == "response.completed" {
                            return (first.unwrap(), value["response"].clone());
                        }
                    }
                }
                let req = Request::post("/v1/responses")
                    .header("host", address.to_string())
                    .header(AUTHORIZATION, "Bearer sk_capture_fixture")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap();
                let result = sender.send_request(req).await.unwrap();
                assert_eq!(result.status(), StatusCode::OK);
                let mut body = Body::new(result.into_body()).into_data_stream();
                let mut data = Vec::new();
                while let Some(chunk) = body.next().await {
                    first.get_or_insert_with(|| started.elapsed());
                    data.extend_from_slice(&chunk.unwrap());
                }
                let response = if kind == "sse" {
                    std::str::from_utf8(&data)
                        .unwrap()
                        .lines()
                        .filter_map(|line| line.strip_prefix("data:"))
                        .filter(|s| s.trim() != "[DONE]")
                        .map(|s| serde_json::from_str::<Value>(s).unwrap())
                        .find(|v| v["type"] == "response.completed")
                        .unwrap()["response"]
                        .clone()
                } else {
                    serde_json::from_slice(&data).unwrap()
                };
                (first.unwrap(), response)
            })
            .await
            .expect("request timed out");
            let elapsed = started.elapsed();
            assert_eq!(response["status"], "completed");
            assert!(ids.insert(response["id"].as_str().unwrap().to_owned()));
            if round > 0 {
                println!(
                    "CPR_SAMPLE {kind} {} {}",
                    elapsed.as_nanos(),
                    first.as_nanos()
                );
            }
        }
        let finished = std::mem::take(&mut *store.finalizations.lock().unwrap());
        assert_eq!(finished.len(), 3);
        assert!(finished.iter().all(|f| f.outcome
            == gateway_core::engine::ExecutionOutcome::Succeeded
            && f.attempt_count == 1));
    }
    assert_eq!(provider.calls.load(Ordering::SeqCst), (samples + 1) * 3);
    socket.close(None).await.unwrap();
    client.abort();
    server.abort();
}

async fn limited_app(captures: Arc<Captures>, store: Arc<SettlementPorts>) -> axum::Router {
    use gateway_core::engine::admission::ClientAdmissionRejection;
    app_with_admissions(
        captures,
        0,
        store,
        ClientAdmissionDecision::Rejected(ClientAdmissionRejection::RateLimited),
    )
    .await
}

#[tokio::test]
async fn http_key_limit_keeps_one_failed_ingress_capture_and_one_rejection() {
    for stream in [false, true] {
        let captures = Arc::new(Captures::default());
        let store = Arc::new(SettlementPorts::default());
        let response = limited_app(captures.clone(), store.clone())
            .await
            .oneshot(
                Request::post("/v1/responses")
                    .header(AUTHORIZATION, "Bearer sk_capture_fixture")
                    .body(Body::from(
                        json!({"model":"model-a","input":"test","stream":stream}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        {
            let rejected = store.rejected.lock().unwrap();
            assert_eq!(rejected.len(), 1);
            assert_eq!(
                response.headers()["x-gateway-request-id"],
                rejected[0].as_str()
            );
        }
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let requests = captures.0.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let facts = requests[0].facts.lock().unwrap();
        assert!(facts.iter().any(|(stage, fact)| {
            *stage == "request.finished" && fact["outcome"] == "Failed" && fact["status"] == 429
        }));
        let bodies = requests[0].bodies.lock().unwrap();
        assert!(bodies.iter().any(|(stage, bytes)| {
            *stage == "ingress.response.body" && bytes.as_slice() == body.as_ref()
        }));
    }
}

#[tokio::test]
async fn websocket_key_limit_uses_the_recorded_id_for_each_rejected_turn() {
    let store = Arc::new(SettlementPorts::default());
    let router = limited_app(Arc::default(), store.clone()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut request = format!("ws://{address}/v1/responses")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert(AUTHORIZATION, "Bearer sk_capture_fixture".parse().unwrap());
    let (mut socket, _) = connect_async(request).await.unwrap();
    for turn in 0..2 {
        let create = json!({"type":"response.create","model":"model-a","input":"test"});
        socket
            .send(ClientMessage::Text(create.to_string().into()))
            .await
            .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(event["status"], 429);
        let rejected = store.rejected.lock().unwrap();
        assert_eq!(rejected.len(), turn + 1);
        let id = rejected[turn].as_str();
        assert_eq!(event["request_id"], id);
        assert_eq!(event["headers"]["x-request-id"], id);
        assert_eq!(event["headers"]["x-gateway-request-id"], id);
    }
    socket.close(None).await.unwrap();
    server.abort();
}

#[tokio::test]
async fn capture_real_core_http_error_keeps_body_status_and_finalization() {
    let captures = Arc::new(Captures::default());
    let response = app(captures.clone(), 1)
        .await
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header(AUTHORIZATION, "Bearer sk_capture_fixture")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"model":"model-a","input":"capture input","stream":false}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response.status().is_client_error());
    let status = response.status().as_u16();
    let downstream = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let requests = captures.0.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]
            .facts
            .lock()
            .unwrap()
            .iter()
            .any(|(stage, value)| *stage == "request.finished" && value["outcome"] == "Succeeded")
    );
    assert!(
        !requests[0]
            .bodies
            .lock()
            .unwrap()
            .iter()
            .any(|(stage, _)| *stage == "ingress.response.body")
    );
    let bodies = requests[1].bodies.lock().unwrap();
    assert!(
        bodies
            .iter()
            .any(|(stage, _)| *stage == "client.request.body")
    );
    assert!(
        bodies
            .iter()
            .any(|(stage, body)| *stage == "downstream.body" && body == &downstream)
    );
    let facts = requests[1].facts.lock().unwrap();
    assert!(
        facts
            .iter()
            .any(|(stage, value)| *stage == "downstream.status" && value["status"] == status)
    );
    assert!(facts.iter().any(|(stage, _)| *stage == "request.finished"));
}

#[tokio::test]
async fn capture_real_core_websocket_rounds_keep_separate_bodies_and_completion_facts() {
    let captures = Arc::new(Captures::default());
    let router = app(captures.clone(), 0).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut request = format!("ws://{address}/v1/responses")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert(AUTHORIZATION, "Bearer sk_capture_fixture".parse().unwrap());
    let (mut socket, _) = connect_async(request).await.unwrap();
    for round in 0..3 {
        socket
            .send(ClientMessage::Text(
                json!({"type":"response.create","model":"model-a",
            "input":format!("capture round {round}")})
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let ClientMessage::Text(text) = message else {
                continue;
            };
            let value: Value = serde_json::from_str(&text).unwrap();
            if matches!(value["type"].as_str(), Some("response.completed" | "error")) {
                assert_eq!(
                    value["type"],
                    if round == 1 {
                        "error"
                    } else {
                        "response.completed"
                    }
                );
                break;
            }
        }
    }
    socket.close(None).await.unwrap();
    let requests = captures.0.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[0]
            .facts
            .lock()
            .unwrap()
            .iter()
            .any(|(stage, value)| *stage == "request.finished" && value["outcome"] == "Succeeded")
    );
    for (round, request) in requests[1..].iter().enumerate() {
        let bodies = request.bodies.lock().unwrap();
        let input: Vec<_> = bodies
            .iter()
            .filter(|(stage, _)| *stage == "client.request.body")
            .collect();
        assert_eq!(input.len(), 1);
        assert_eq!(
            serde_json::from_slice::<Value>(&input[0].1).unwrap()["input"],
            format!("capture round {round}")
        );
        let downstream: Vec<_> = bodies
            .iter()
            .filter(|(stage, _)| *stage == "downstream.event")
            .map(|(_, bytes)| serde_json::from_slice::<Value>(bytes).unwrap())
            .collect();
        assert!(downstream.iter().any(|value| value["type"]
            == if round == 1 {
                "error"
            } else {
                "response.completed"
            }));
        assert_eq!(
            request
                .facts
                .lock()
                .unwrap()
                .iter()
                .any(|(stage, _)| *stage == "upstream.completed"),
            round != 1
        );
    }
    server.abort();
}
