use super::interrupt::{InterruptAdmissions, Server, next, send};
use super::*;
use gateway_core::engine::client_retry::{ClientRetryKey, ClientRetryStore};
use gateway_core::error::{ClientVisibleUpstreamResponse, TransientRetryPolicy};

#[derive(Default)]
struct Marker(Mutex<Option<ModelRequestId>>);

impl ClientRetryStore for Marker {
    fn load<'a>(
        &'a self,
        _: &'a ClientRetryKey,
    ) -> BoxFuture<'a, Result<Option<ModelRequestId>, StoreError>> {
        Box::pin(async { Ok(self.0.lock().unwrap().clone()) })
    }

    fn record_failure<'a>(
        &'a self,
        _: &'a ClientRetryKey,
        version: &'a ModelRequestId,
        _: Duration,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            *self.0.lock().unwrap() = Some(version.clone());
            Ok(())
        })
    }

    fn clear_failure<'a>(
        &'a self,
        _: &'a ClientRetryKey,
        expected: &'a ModelRequestId,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let mut marker = self.0.lock().unwrap();
            if marker.as_ref() == Some(expected) {
                *marker = None;
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct RetryProvider(AtomicUsize);

#[async_trait]
impl Provider for RetryProvider {
    fn name(&self) -> &'static str {
        "openai"
    }
    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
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
        let number = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        if matches!(number, 6 | 9) {
            return ChargedWebSocketProvider.execute(request, context).await;
        }
        let error = ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
            .with_status(503)
            .with_replay_safe()
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                503,
                Some(b"application/json".to_vec()),
                Bytes::from_static(
                    br#"{"error":{"code":"server_error","message":"synthetic unavailable"}}"#,
                ),
            ))
            .with_transient_retry_policy(
                Duration::ZERO,
                Duration::ZERO,
                Duration::ZERO,
                TransientRetryPolicy::RetryThenReturnError,
            );
        Ok(ProviderStream::new(
            ProviderCallMetadata::new(
                request.candidate().provider().clone(),
                request.candidate().upstream_model().unwrap().clone(),
                ProviderAccountId::new("acct_api_test").unwrap(),
                UpstreamTransport::new("websocket").unwrap(),
            ),
            futures::stream::iter([Err(error)]),
            (),
        ))
    }
}

#[tokio::test]
async fn client_retry_budget_should_flow_through_http_and_live_websocket() {
    for websocket in [false, true] {
        let provider = Arc::new(RetryProvider::default());
        let marker = Arc::new(Marker::default());
        let execution = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(snapshot("sk_retry_fixture", "openai")),
            Arc::new(SettlementPorts::default()),
            ProviderRegistry::new([provider.clone() as Arc<dyn Provider>]).unwrap(),
            Arc::new(InterruptAdmissions::default()),
            Arc::new(SettlementPorts::default()),
            Arc::new(UnusedContinuation),
            Arc::new(IgnoredClientApiKeyUsage),
        )
        .with_client_retry(marker.clone());
        let app = api_router(Arc::new(execution)).await;
        let mut body = json!({"model":"model-a","input":"hello","stream":true,"client_metadata":{
            "thread_id":"thread","turn_id":"turn","x-codex-turn-metadata":r#"{"request_kind":"turn"}"#
        }});
        let mut socket = None;
        let mut server = None;
        if websocket {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = app.clone();
            server = Some(Server(tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap()
            })));
            let mut request = format!("ws://{address}/v1/responses")
                .into_client_request()
                .unwrap();
            request.headers_mut().insert(
                AUTHORIZATION,
                HeaderValue::from_static("Bearer sk_retry_fixture"),
            );
            socket = Some(connect_async(request).await.unwrap().0);
            body["type"] = json!("response.create");
        }
        // Default three retries, one suppressed retry, success clears the marker, then normal retries.
        for (attempts, success) in [(4, false), (5, false), (6, true), (9, true)] {
            if let Some(socket) = &mut socket {
                send(socket, body.clone()).await;
                loop {
                    match next(socket).await["type"].as_str() {
                        Some("response.completed") => {
                            assert!(success);
                            break;
                        }
                        Some("response.failed" | "error") => {
                            assert!(!success);
                            break;
                        }
                        _ => {}
                    }
                }
            } else {
                let request = Request::post("/v1/responses")
                    .header(AUTHORIZATION, "Bearer sk_retry_fixture")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap();
                let response = app.clone().oneshot(request).await.unwrap();
                assert_eq!(
                    response.status(),
                    if success {
                        StatusCode::OK
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                );
                let payload = axum::body::to_bytes(response.into_body(), 65536)
                    .await
                    .unwrap();
                assert!(String::from_utf8_lossy(&payload).contains(if success {
                    "response.completed"
                } else {
                    "server_error"
                }));
            }
            assert_eq!(provider.0.load(Ordering::SeqCst), attempts);
            assert_eq!(marker.0.lock().unwrap().is_none(), success);
        }
        if let Some(mut socket) = socket {
            socket.close(None).await.unwrap();
        }
        drop(server);
    }
}
