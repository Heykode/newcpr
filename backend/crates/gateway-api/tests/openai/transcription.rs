//! 听写表单与响应原文、上传预算和中间件交付

use axum::{
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode, header::CONTENT_TYPE},
};
use futures::StreamExt;
use gateway_core::error::ProviderError;
use gateway_core::event::ProviderResponseHeader;
use gateway_core::operation::{HttpUploadError, Operation};
use gateway_core::upstream::UpstreamSendState;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

use super::api_router;
use super::live::{LIVE_KEY, LiveCapture};

const PATH: &str = "/v1/audio/transcriptions";

const FORM_TYPE: &str = r#"multipart/form-data; boundary="client""#;

fn form(audio: &[u8], fields: &[(&str, &str)]) -> Bytes {
    let mut data = Vec::new();
    for &(name, value) in fields {
        data.extend_from_slice(
            format!(
                "--client\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    data.extend_from_slice(b"--client\r\nContent-Disposition: form-data; name=\"file\"; filename=\"private.wav\"\r\nContent-Type: application/octet-stream\r\n\r\n");
    data.extend_from_slice(audio);
    data.extend_from_slice(b"\r\n--client--\r\n");
    Bytes::from(data)
}

fn upload(body: impl Into<Body>) -> Request<Body> {
    Request::post(PATH)
        .header("authorization", format!("Bearer {LIVE_KEY}"))
        .header(CONTENT_TYPE, FORM_TYPE)
        .body(body.into())
        .unwrap()
}

#[tokio::test]
async fn transcription_forwards_multipart_and_response_verbatim() {
    let response = Bytes::from_static(br#"{ "asset_pointer":"opaque", "text":"yes\n", "conversation_detail_metadata":{"n":1.00}, "extra":[1,2] }"#);
    let capture = LiveCapture::with_json(response.clone());
    let body = form(
        &vec![0xff; 2 * 1024 * 1024 + 1],
        &[
            ("language", "zh"),
            ("model", "whisper-1"),
            ("prompt", "请保留空格 "),
            ("response_format", "text"),
            ("stream", "true"),
            ("extension[]", "one"),
            ("extension[]", "two"),
        ],
    );
    let result = api_router(capture.clone())
        .await
        .oneshot(upload(body.clone()))
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    assert!(result.headers().contains_key("x-gateway-request-id"));
    assert_eq!(result.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(to_bytes(result.into_body(), 1024).await.unwrap(), response);
    let (Operation::ProviderHttp(http), meta) = capture.operation().unwrap() else {
        panic!("expected HTTP");
    };
    assert_eq!(meta.endpoint, PATH);
    assert!(!meta.stream);
    assert_eq!(http.endpoint(), "transcribe");
    let [header] = http.headers() else {
        panic!("expected only content type")
    };
    assert_eq!(header.name(), "content-type");
    assert_eq!(header.value(), FORM_TYPE);
    assert_eq!(http.payload().body(), &body);
}

#[tokio::test]
async fn transcription_preserves_upstream_status_and_raw_body_with_safe_headers() {
    let capture = LiveCapture::with_session(super::endpoint::BufferedJsonSession::raw_success(
        Bytes::from_static(b"v=0\r\n"),
        201,
        vec![
            ProviderResponseHeader::new(
                "content-type",
                Bytes::from_static(b"text/plain; charset=utf-8"),
            ),
            ProviderResponseHeader::new("set-cookie", Bytes::from_static(b"private=1")),
        ],
    ));
    let response = api_router(capture)
        .await
        .oneshot(upload(form(b"audio", &[])))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers().get_all(CONTENT_TYPE).iter().count(), 1);
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert!(!response.headers().contains_key("set-cookie"));
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap(),
        "v=0\r\n"
    );
}

#[tokio::test]
async fn transcription_raw_response_mode_does_not_extend_to_json_endpoints() {
    let capture = LiveCapture::with_session(super::endpoint::BufferedJsonSession::raw_success(
        Bytes::from_static(b"v=0\r\n"),
        201,
        vec![ProviderResponseHeader::new(
            "content-type",
            Bytes::from_static(b"text/plain"),
        )],
    ));
    let response = api_router(capture.clone())
        .await
        .oneshot(
            Request::post("/v1/alpha/search")
                .header("authorization", format!("Bearer {LIVE_KEY}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"id":"search","commands":{"search_query":[{"q":"test"}]}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(capture.operation().is_some());
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1024).await.unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "invalid_upstream_response");
}

#[tokio::test]
async fn transcription_checks_authentication_and_multipart_boundary() {
    let capture = LiveCapture::new();
    let app = api_router(capture.clone()).await;
    let result = app
        .clone()
        .oneshot(Request::post(PATH).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::UNAUTHORIZED);
    let mut duplicate = upload("body");
    duplicate
        .headers_mut()
        .append(CONTENT_TYPE, FORM_TYPE.parse().unwrap());
    for request in [
        duplicate,
        upload(Body::empty()),
        {
            let mut request = upload("{}");
            request
                .headers_mut()
                .insert(CONTENT_TYPE, "application/json".parse().unwrap());
            request
        },
        {
            let mut request = upload("body");
            request
                .headers_mut()
                .insert(CONTENT_TYPE, "multipart/form-data".parse().unwrap());
            request
        },
    ] {
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
        assert!(capture.operation().is_none());
    }
}

#[tokio::test]
async fn transcription_forwards_late_fields_without_waiting_for_the_whole_upload() {
    const FIRST: &[u8] = b"--client\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nstart";
    const LAST: &[u8] = b"end\r\n--client\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\nsrt\r\n--client--\r\n";
    let reply = Bytes::from_static(br#"{"asset_pointer":"opaque","extra":true}"#);
    let mut capture = LiveCapture::with_json(reply.clone());
    Arc::get_mut(&mut capture).unwrap().inspect_upload = Some(|upload| {
        Box::pin(async move {
            let mut tail = upload.take().unwrap();
            assert!(upload.clone().take().is_none());
            assert_eq!(tail.next().await.unwrap().unwrap().as_ref(), LAST);
            assert!(tail.next().await.is_none());
        })
    });
    let entered = Arc::downgrade(&capture);
    let request = upload(Body::from_stream(async_stream::stream! {
        yield Ok::<_, std::io::Error>(Bytes::from_static(FIRST));
        let (Operation::ProviderHttp(http), _) = entered.upgrade().unwrap().operation().expect("execution before next chunk") else { panic!("expected HTTP") };
        assert_eq!(http.payload().body().as_ref(), FIRST);
        yield Ok(Bytes::from_static(LAST));
    }));
    let response = api_router(capture).await.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), reply);
}

#[tokio::test]
async fn transcription_enforces_the_frozen_limit_with_or_without_content_length() {
    let mut capture = LiveCapture::new();
    Arc::get_mut(&mut capture).unwrap().client = Some(
        super::authenticated_client_with_response_limit(LIVE_KEY, "openai", 1024),
    );

    let app = api_router(capture.clone()).await;
    let mut declared = upload(form(b"audio", &[]));
    declared.headers_mut().insert("content-length", 1025.into());
    for request in [declared, upload(form(&[0; 1024], &[]))] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "request_too_large");
        assert!(capture.operation().is_none());
    }
    let chunked = Body::from_stream(futures::stream::iter([
        Ok::<_, std::io::Error>(Bytes::from_static(b"--client\r\n")),
        Ok(Bytes::from(vec![b'a'; 1014])),
        Ok(Bytes::from_static(b"x")),
    ]));
    app.oneshot(upload(chunked)).await.unwrap();
    let (Operation::ProviderHttp(http), _) = capture.operation().unwrap() else {
        panic!("expected HTTP");
    };
    let mut stream = http.payload().upload().unwrap().take().unwrap();
    assert_eq!(stream.next().await.unwrap().unwrap().len(), 1014);
    assert!(matches!(
        stream.next().await,
        Some(Err(HttpUploadError::TooLarge))
    ));
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn denied_transcription_never_polls_the_upload() {
    let snapshot = super::snapshot_with_permissions(
        LIVE_KEY,
        "openai",
        "key_api_test",
        &["acct_api_test"],
        Default::default(),
        gateway_core::account::GroupPermissions {
            transcription: false,
            ..Default::default()
        },
    );
    let mut capture = LiveCapture::new();
    Arc::get_mut(&mut capture).unwrap().client = Some(super::authenticated_client_from_snapshot(
        LIVE_KEY, snapshot,
    ));
    let mut request = upload(Body::empty());
    *request.body_mut() = Body::from_stream(futures::stream::poll_fn::<
        Result<Bytes, std::io::Error>,
        _,
    >(|_| {
        panic!("denied transcription must not read the body")
    }));
    let response = api_router(capture.clone())
        .await
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1024).await.unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "transcription_disabled");
    assert!(capture.operation().is_none());
}

#[tokio::test]
async fn transcription_rejects_overflow_past_the_closing_boundary_and_accepts_exact_limit() {
    let mut request = upload(form(b"audio", &[]));
    let complete = to_bytes(std::mem::take(request.body_mut()), 1024)
        .await
        .unwrap();
    let mut capture = LiveCapture::with_json(Bytes::from_static(br#"{"text":"ok"}"#));
    Arc::get_mut(&mut capture).unwrap().client = Some(
        super::authenticated_client_with_response_limit(LIVE_KEY, "openai", complete.len()),
    );
    let app = api_router(capture.clone()).await;
    let result = app
        .clone()
        .oneshot(upload(form(b"audio", &[])))
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    let (Operation::ProviderHttp(http), _) = capture.operation().unwrap() else {
        panic!("expected HTTP")
    };
    assert!(http.payload().upload().is_none());

    *request.body_mut() = Body::from_stream(futures::stream::iter([
        Ok::<_, std::io::Error>(complete),
        Ok(Bytes::from_static(b"!")),
    ]));
    app.oneshot(request).await.unwrap();
    let (Operation::ProviderHttp(http), _) = capture.operation().unwrap() else {
        panic!("expected HTTP")
    };
    let mut tail = http.payload().upload().unwrap().take().unwrap();
    assert!(matches!(
        tail.next().await,
        Some(Err(HttpUploadError::TooLarge))
    ));
}

#[tokio::test]
async fn transcription_reports_late_client_errors_before_response_commit() {
    for (too_large, status, code) in [
        (true, StatusCode::PAYLOAD_TOO_LARGE, "request_too_large"),
        (false, StatusCode::BAD_REQUEST, "invalid_request"),
    ] {
        let mut error = ProviderError::invalid_request_with_send_state(
            "Invalid transcription upload.",
            UpstreamSendState::Ambiguous,
        )
        .with_retry_prohibited();
        if too_large {
            error = error.with_request_details("request_too_large", None);
        }
        let capture =
            LiveCapture::with_session(super::endpoint::BufferedJsonSession::failure(error));
        let result = api_router(capture)
            .await
            .oneshot(upload(form(b"audio", &[])))
            .await
            .unwrap();
        assert_eq!(result.status(), status);
        assert!(result.headers().contains_key("x-gateway-request-id"));
        let body: Value =
            serde_json::from_slice(&to_bytes(result.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], code);
    }
}
