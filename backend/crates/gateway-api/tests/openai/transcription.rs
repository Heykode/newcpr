//! 听写表单转换、返回格式、身份隔离与错误交付

use axum::{
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode, header::CONTENT_TYPE},
};
use futures::StreamExt;
use gateway_core::error::ProviderError;
use gateway_core::operation::{HttpUploadError, HttpUploadFrame, Operation};
use gateway_core::upstream::UpstreamSendState;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

use super::api_router;
use super::live::{LIVE_KEY, LiveCapture};

const PATH: &str = "/v1/audio/transcriptions";

fn upload(files: &[&[u8]], fields: &[(&str, &str)]) -> Request<Body> {
    let mut data = Vec::new();
    for &(name, value) in fields {
        data.extend_from_slice(
            format!(
                "--client\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for file in files {
        data.extend_from_slice(b"--client\r\nContent-Disposition: form-data; name=\"file\"; filename=\"private.wav\"\r\nContent-Type: application/octet-stream\r\n\r\n");
        data.extend_from_slice(file);
        data.extend_from_slice(b"\r\n");
    }
    data.extend_from_slice(b"--client--\r\n");
    Request::post(PATH)
        .header("authorization", format!("Bearer {LIVE_KEY}"))
        .header(CONTENT_TYPE, "multipart/form-data; boundary=client")
        .body(Body::from(data))
        .unwrap()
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
    let mut request = upload(&[], &[]);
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
async fn transcription_enforces_the_frozen_limit_with_or_without_content_length() {
    let mut capture = LiveCapture::new();
    Arc::get_mut(&mut capture).unwrap().client = Some(
        super::authenticated_client_with_response_limit(LIVE_KEY, "openai", 1024),
    );
    let app = api_router(capture.clone()).await;
    let mut declared = upload(&[b"audio"], &[]);
    declared.headers_mut().insert("content-length", 1025.into());
    let mut chunked = upload(&[], &[]);
    *chunked.body_mut() = Body::from_stream(futures::stream::iter([
        Ok::<_, std::io::Error>(Bytes::from_static(
            b"--client\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\n",
        )),
        Ok(Bytes::from(vec![b'a'; 1000])),
    ]));
    for request in [declared, chunked, upload(&[&[0; 1024]], &[])] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "request_too_large");
        assert!(capture.operation().is_none());
    }
}

#[tokio::test]
async fn transcription_rejects_overflow_past_the_closing_boundary_and_accepts_exact_limit() {
    let mut request = upload(&[b"audio"], &[]);
    let complete = to_bytes(std::mem::take(request.body_mut()), 1024)
        .await
        .unwrap();
    let mut capture = LiveCapture::with_json(Bytes::from_static(br#"{"text":"ok"}"#));
    Arc::get_mut(&mut capture).unwrap().client = Some(
        super::authenticated_client_with_response_limit(LIVE_KEY, "openai", complete.len()),
    );
    let app = api_router(capture.clone()).await;
    let result = app.clone().oneshot(upload(&[b"audio"], &[])).await.unwrap();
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
            .oneshot(upload(&[b"audio"], &[]))
            .await
            .unwrap();
        assert_eq!(result.status(), status);
        assert!(result.headers().contains_key("x-gateway-request-id"));
        let body: Value =
            serde_json::from_slice(&to_bytes(result.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], code);
    }
}

#[tokio::test]
async fn transcription_sends_only_audio_and_language_and_returns_only_text() {
    let text = " 听写\n第二行 ";
    let response = json!({"text":text,"asset_pointer":"private","conversation_detail_metadata":{"id":"foreign"}});
    let capture = LiveCapture::with_json(response.to_string().into());
    let app = api_router(capture.clone()).await;
    let audio = vec![0xff; 2 * 1024 * 1024 + 1];
    for format in [None, Some("json"), Some("text")] {
        let mut fields = vec![
            ("language", "zh"),
            ("model", "whisper-1"),
            ("prompt", "secret"),
        ];
        if let Some(format) = format {
            fields.push(("response_format", format));
        }
        let result = app
            .clone()
            .oneshot(upload(&[&audio], &fields))
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::OK);
        assert!(result.headers().contains_key("x-gateway-request-id"));
        let mime = result.headers()[CONTENT_TYPE].clone();
        let bytes = to_bytes(result.into_body(), 1024).await.unwrap();
        if format == Some("text") {
            assert_eq!(mime, "text/plain; charset=utf-8");
            assert_eq!(&bytes[..], text.as_bytes());
        } else {
            assert_eq!(mime, "application/json");
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"text":text})
            );
        }
        let (Operation::ProviderHttp(http), meta) = capture.operation().unwrap() else {
            panic!("expected HTTP");
        };
        assert_eq!(meta.endpoint, PATH);
        assert!(!meta.stream);
        assert_eq!(http.endpoint(), "transcribe");
        assert!(http.headers().is_empty());
        let mut received = http.payload().body().to_vec();
        assert!(received.len() < audio.len());
        let upload = http.payload().upload().unwrap();
        let mut tail = upload.take().unwrap();
        assert!(upload.clone().take().is_none());
        while let Some(frame) = tail.next().await {
            match frame.unwrap() {
                HttpUploadFrame::Data(chunk) => received.extend_from_slice(&chunk),
                HttpUploadFrame::Fields(fields) => assert!(fields.is_empty()),
            }
        }
        assert_eq!(received, audio);
        let context = http.payload().context();
        assert_eq!(context["file_extension"], "wav");
        assert_eq!(context["file_type"], "application/octet-stream");
        assert_eq!(context["language"], "zh");
        let encoded = serde_json::to_string(context).unwrap();
        for secret in ["private", "secret", "whisper-1", "response_format"] {
            assert!(!encoded.contains(secret));
        }
    }
}

#[tokio::test]
async fn transcription_rejects_invalid_uploads_before_execution() {
    let capture = LiveCapture::new();
    let app = api_router(capture.clone()).await;
    let result = app
        .clone()
        .oneshot(Request::post(PATH).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::UNAUTHORIZED);
    for request in [
        upload(&[], &[("language", "en")]),
        upload(&[b""], &[]),
        upload(&[b"a", b"b"], &[]),
        upload(&[b"a"], &[("language", "en"), ("language", "zh")]),
        upload(&[b"a"], &[("conversation_id", "foreign")]),
        upload(&[b"a"], &[("response_format", "srt")]),
        upload(&[b"a"], &[("stream", "true")]),
        Request::post(PATH)
            .header("authorization", format!("Bearer {LIVE_KEY}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    ] {
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
        assert!(capture.operation().is_none());
    }
}

#[tokio::test]
async fn transcription_rejects_success_without_a_string_transcript() {
    let capture = LiveCapture::with_json(Bytes::from_static(
        br#"{"text":null,"asset_pointer":"private"}"#,
    ));
    let result = api_router(capture)
        .await
        .oneshot(upload(&[b"audio"], &[]))
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::BAD_GATEWAY);
    let body = to_bytes(result.into_body(), 1024).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("private"));
}

#[tokio::test]
async fn transcription_allows_empty_plain_text_for_silence() {
    let capture = LiveCapture::with_json(Bytes::from_static(br#"{"text":""}"#));
    let result = api_router(capture)
        .await
        .oneshot(upload(&[b"silence"], &[("response_format", "text")]))
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    assert_eq!(result.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(to_bytes(result.into_body(), 1024).await.unwrap().is_empty());
}

#[tokio::test]
async fn transcription_validates_fields_after_audio_during_execution() {
    let mut capture = LiveCapture::with_json(Bytes::from_static(br#"{"text":"yes"}"#));
    Arc::get_mut(&mut capture).unwrap().inspect_upload = Some(|upload| {
        Box::pin(async move {
            let mut tail = upload.take().unwrap();
            let mut end = Vec::new();
            while let Some(frame) = tail.next().await {
                match frame.unwrap() {
                    HttpUploadFrame::Data(chunk) => end.extend_from_slice(&chunk),
                    HttpUploadFrame::Fields(fields) => {
                        assert_eq!(end, b"end");
                        assert_eq!(Value::Object(fields), json!({"language":"en"}));
                        return;
                    }
                }
            }
            panic!("missing fields");
        })
    });
    let mut request = upload(&[], &[]);
    let entered = Arc::downgrade(&capture);
    *request.body_mut() = Body::from_stream(async_stream::stream! {
        yield Ok::<_, std::io::Error>(Bytes::from_static(b"--client\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nstart"));
        let (Operation::ProviderHttp(http), _) = entered.upgrade().unwrap().operation().expect("execution before next chunk") else { panic!("expected HTTP") };
        assert_eq!(http.payload().body().as_ref(), b"start");
        yield Ok(Bytes::from_static(b"end\r\n--client\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nen\r\n--client\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\ntext\r\n--client--\r\n"));
    });
    let response = api_router(capture).await.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), "yes");
}

#[tokio::test]
async fn transcription_counts_metadata_and_rejects_duplicate_files_across_chunks() {
    let capture = LiveCapture::new();
    let app = api_router(capture.clone()).await;
    let response = app
        .clone()
        .oneshot(upload(&[b"audio"], &[("prompt", &"a".repeat(65536))]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(capture.operation().is_none());
    let mut unterminated = upload(&[], &[]);
    *unterminated.body_mut() = Body::from(vec![b'a'; 256 * 1024]);
    assert_eq!(
        app.clone().oneshot(unterminated).await.unwrap().status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    let audio = vec![0xff; 96 * 1024];
    app.oneshot(upload(&[&audio, b"second"], &[]))
        .await
        .unwrap();
    let (Operation::ProviderHttp(http), _) = capture.operation().unwrap() else {
        panic!("expected HTTP")
    };
    let mut stream = http.payload().upload().unwrap().take().unwrap();
    while let Some(frame) = stream.next().await {
        match frame {
            Ok(HttpUploadFrame::Data(_)) => {}
            Err(HttpUploadError::Invalid("Duplicate transcription field.")) => return,
            _ => panic!("expected duplicate field rejection"),
        }
    }
    panic!("accepted a second file");
}
