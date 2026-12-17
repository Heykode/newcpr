//! 图像生成的首帧提交、原生 SSE 交付和单文档兼容测试

use super::*;
use futures::StreamExt;

const REQUEST: &str =
    r#"{ "model":"gpt-image-2","prompt":"a tree","stream":true,"partial_images":1 }"#;
const PREVIEW: &[u8] =
    b"event: image_generation.partial_image\r\ndata: {\"b64_json\":\"AAEC\"}\r\n\r\n";
const COMPLETED: &[u8] = b"data: {\"type\":\"image_generation.completed\",\"b64_json\":\"AQI=\",\"usage\":{\"total_tokens\":7}}\n\n";

async fn generate(
    execution: Arc<ImageExecution>,
    request: &'static str,
) -> axum::response::Response {
    api_router(execution)
        .await
        .oneshot(
            Request::post("/v1/images/generations")
                .header(AUTHORIZATION, "Bearer sk_images_test")
                .header("content-type", "application/json")
                .body(Body::from(request))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn image_stream_delivers_previews_and_completion_without_extra_bytes() {
    let mut execution = ImageExecution::new();
    let fixture = Arc::get_mut(&mut execution).unwrap();
    fixture.stream_frames = vec![Bytes::from_static(PREVIEW), Bytes::from_static(COMPLETED)];
    let response = generate(execution.clone(), REQUEST).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["x-image-rate-limit"], "42");
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    assert_eq!(
        response.headers()["x-gateway-request-id"],
        "req_images_test"
    );
    let mut frames = response.into_body().into_data_stream();
    assert_eq!(frames.next().await.unwrap().unwrap().as_ref(), PREVIEW);
    assert_eq!(frames.next().await.unwrap().unwrap().as_ref(), COMPLETED);
    while let Some(chunk) = frames.next().await {
        assert!(chunk.unwrap().is_empty());
    }
    let captured = execution.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].transport, ClientTransport::HttpSse);
    assert_eq!(captured[0].body, REQUEST);
    assert_eq!(execution.committed_statuses(), vec![201]);
    assert!(!execution.cancelled.load(Ordering::Acquire));
}

#[tokio::test]
async fn dropping_image_stream_after_preview_cancels_unfinished_execution() {
    let mut execution = ImageExecution::new();
    Arc::get_mut(&mut execution).unwrap().stream_frames =
        vec![Bytes::from_static(PREVIEW), Bytes::from_static(COMPLETED)];
    let response = generate(execution.clone(), REQUEST).await;
    let mut frames = response.into_body().into_data_stream();
    assert_eq!(frames.next().await.unwrap().unwrap().as_ref(), PREVIEW);
    assert!(!execution.cancelled.load(Ordering::Acquire));
    drop(frames);
    assert!(execution.cancelled.load(Ordering::Acquire));
    assert_eq!(execution.committed_statuses(), vec![201]);
}

#[tokio::test]
async fn image_stream_request_preserves_json_and_precommit_errors() {
    for request in [REQUEST, r#"{"stream":false}"#] {
        let execution = ImageExecution::new();
        let response = generate(execution.clone(), request).await;
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            IMAGE_RESPONSE
        );
        assert_eq!(execution.committed_statuses(), vec![201]);
    }
    let execution = ImageExecution::failing();
    let response = generate(execution.clone(), REQUEST).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    assert_eq!(response.headers()["x-future-image-error"], "preserved");
    assert!(execution.committed_statuses().is_empty());
}

#[tokio::test]
async fn image_json_errors_keep_200_and_original_bytes_except_for_capacity_codes() {
    const ORIGINAL: &[u8] = br#"{ "error":{"message":"failed"}, "future":9007199254740993 }"#;
    fn failure(body: &'static [u8]) -> ProviderError {
        ProviderError::new(ProviderErrorKind::Protocol, UpstreamSendState::Sent)
            .with_retry_prohibited()
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                200,
                Some(b"application/json".to_vec()),
                Bytes::from_static(body),
            ))
    }
    let capacity: [fn() -> ProviderError; 2] = [
        || failure(br#"{"error":{"code":"slow_down"}}"#),
        || failure(br#"{"error":{"code":"server_is_overloaded"}}"#),
    ];
    for request in [REQUEST, r#"{"stream":false}"#] {
        let mut execution = ImageExecution::new();
        Arc::get_mut(&mut execution).unwrap().failure = Some(|| failure(ORIGINAL));
        let response = generate(execution.clone(), request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(
            to_bytes(response.into_body(), 1024).await.unwrap(),
            ORIGINAL
        );
        assert!(execution.committed_statuses().is_empty());

        for rejected in capacity {
            let mut execution = ImageExecution::new();
            Arc::get_mut(&mut execution).unwrap().failure = Some(rejected);
            let response = generate(execution.clone(), request).await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            let body = serde_json::from_slice::<Value>(&bytes).unwrap();
            assert_eq!(body["error"]["code"], "server_error");
            assert!(execution.committed_statuses().is_empty());
        }
    }
}
