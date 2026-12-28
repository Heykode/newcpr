use std::io::Read as _;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Decompress, FlushDecompress, read::DeflateDecoder};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use super::*;

#[derive(Debug)]
struct ClientFrame {
    first_byte: u8,
    masked: bool,
    mask_len: usize,
    payload: Vec<u8>,
}

#[tokio::test]
async fn official_websocket_wire_fingerprint_should_remain_aligned() {
    let mut request = encode_request_with_headers(
        json!({
            "model": "gpt-5.5",
            "instructions": "be brief",
            "input": [],
            "tools": [],
            "tool_choice": "auto",
            "parallel_tool_calls": true,
            "reasoning": {"effort": "medium", "summary": "auto"},
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "prompt_cache_key": "conversation-fingerprint",
            "generate": false,
            "client_metadata": {"request_kind": "prewarm"}
        })
        .as_object()
        .expect("request object")
        .clone(),
        &[
            ("x-codex-beta-features", "feature-a"),
            ("x-codex-exclude", "tools"),
            ("x-codex-exclude-stream-fields", "delta.sequence_number"),
        ],
    );
    request.use_websocket = true;
    request.local_conversation_id = Some("conversation-fingerprint".to_owned());
    request.turn_metadata = Some(r#"{"kind":"fingerprint"}"#.to_owned());
    request.version = Some("26.908.40834".to_owned());
    request.codex_window_id = Some("window-fingerprint".to_owned());
    let context = CodexRequestContext {
        turn_metadata: request.turn_metadata.as_deref(),
        version: request.version.as_deref(),
        codex_window_id: request.codex_window_id.as_deref(),
        session_id: Some("019b1234-5678-7abc-8def-0123456789ab"),
        thread_id: Some("019b1234-5679-7abc-8def-0123456789ab"),
        client_request_id: Some("019b1234-5678-7abc-8def-0123456789ab"),
        installation_id: Some("3b11bc82-c666-417d-b9ff-2a34fd040385"),
        ..request_context("req_wire_fingerprint", Some("account-fingerprint"))
    };
    let (opening, frames) = capture_response_create(&request, context, true).await;
    let [frame] = frames.as_slice() else {
        panic!("expected a single text frame")
    };
    let websocket_key = read_header_value(&opening, "sec-websocket-key").unwrap();
    assert_eq!(
        opening.lines().next(),
        Some("GET /backend-api/codex/responses HTTP/1.1")
    );
    // The real encoder supplies the conversation anchor from prompt_cache_key;
    // the selected thread owns the emitted conversation header.
    // Keep the native conversation_id/session_id aliases. With those additional
    // entries, HeaderMap emits a different order than the upstream-only fixture,
    // even though business header insertion follows the same official order.
    assert_eq!(
        read_header_names(&opening),
        vec![
            "host",
            "connection",
            "upgrade",
            "sec-websocket-version",
            "sec-websocket-key",
            "session_id",
            "conversation_id",
            "chatgpt-account-id",
            "authorization",
            "user-agent",
            "version",
            "x-codex-exclude-stream-fields",
            "x-codex-exclude",
            "x-codex-beta-features",
            "x-client-request-id",
            "session-id",
            "thread-id",
            "x-codex-window-id",
            "x-codex-turn-metadata",
            "x-codex-routing-hint",
            "openai-beta",
            "x-codex-installation-id",
            "originator",
            "sec-websocket-extensions",
        ]
    );
    assert_eq!(
        read_header_value(&opening, "conversation_id"),
        Some(
            reference_correlation(
                None,
                "3b11bc82-c666-417d-b9ff-2a34fd040385",
                context.thread_id.unwrap()
            )
            .as_str()
        )
    );
    assert_eq!(
        read_header_value(&opening, "x-codex-beta-features"),
        Some("feature-a")
    );
    assert_eq!(
        read_header_value(&opening, "x-responsesapi-include-timing-metrics"),
        None
    );
    assert_eq!(
        read_header_value(&opening, "sec-websocket-extensions"),
        Some("permessage-deflate; client_max_window_bits")
    );
    assert_eq!(
        (
            read_header_value(&opening, "chatgpt-account-id"),
            read_header_value(&opening, "authorization"),
            read_header_value(&opening, "originator"),
            read_header_value(&opening, "version"),
            read_header_value(&opening, "openai-beta"),
            read_header_value(&opening, "x-client-request-id"),
            read_header_value(&opening, "x-codex-routing-hint"),
        ),
        (
            Some("account-fingerprint"),
            Some("Bearer access-token"),
            Some("codex_cli_rs"),
            Some("1.2.3"),
            Some("responses_websockets=2026-02-06"),
            Some(
                reference_correlation(
                    None,
                    "3b11bc82-c666-417d-b9ff-2a34fd040385",
                    context.thread_id.unwrap()
                )
                .as_str()
            ),
            Some("model=gpt-5.5"),
        )
    );
    assert_eq!(
        STANDARD
            .decode(websocket_key)
            .expect("base64 WebSocket key")
            .len(),
        16
    );

    assert_eq!(frame.first_byte, 0b1100_0001, "FIN + RSV1 + text opcode");
    assert!(frame.masked, "official client frames are masked");
    assert_eq!(frame.mask_len, 4);
    let payload = decompress_permessage_deflate(&frame.payload);
    let payload: Value = serde_json::from_slice(&payload).expect("response.create JSON");
    assert_eq!(payload["type"], "response.create");
    assert_eq!(payload["generate"], false);
    assert_eq!(
        payload
            .as_object()
            .expect("response.create object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec![
            "type",
            "model",
            "instructions",
            "input",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "reasoning",
            "store",
            "stream",
            "include",
            "prompt_cache_key",
            "generate",
            "client_metadata",
        ]
    );
}

#[tokio::test]
async fn websocket_compression_threshold_keeps_negotiated_dictionary_and_pool_owner() {
    use gateway_core::provider_ports::ProviderUserAgentOverride;

    let sizes = [
        127, 128, 129, 127, 4096, 4096, 127, 4096, 511, 512, 513, 127,
    ];
    for selection in [
        ProviderUserAgentOverride::Default,
        ProviderUserAgentOverride::Custom {
            user_agent: provider_openai::transport::profile::qx::DEFAULT_USER_AGENT.to_owned(),
        },
    ] {
        for (extension, threshold, reset_dictionary) in [
            (None, None, false),
            (Some("permessage-deflate"), Some(128), false),
            (
                Some("permessage-deflate; client_no_context_takeover"),
                Some(512),
                true,
            ),
            (
                Some("permessage-deflate; server_no_context_takeover"),
                Some(128),
                false,
            ),
            (
                Some("permessage-deflate; server_no_context_takeover; client_no_context_takeover"),
                Some(512),
                true,
            ),
            (
                Some("permessage-deflate; client_max_window_bits=12"),
                Some(128),
                false,
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let opening = read_http_request(&mut stream).await;
                assert_eq!(
                    read_header_value(&opening, "sec-websocket-extensions"),
                    Some("permessage-deflate; client_max_window_bits"),
                );
                let key = read_header_value(&opening, "sec-websocket-key").unwrap();
                let mut reply = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {}\r\n",
                    derive_accept_key(key.as_bytes()),
                );
                if let Some(extension) = extension {
                    reply.push_str(&format!("Sec-WebSocket-Extensions: {extension}\r\n"));
                }
                reply.push_str("\r\n");
                stream.write_all(reply.as_bytes()).await.unwrap();

                let mut dictionary = Decompress::new(false);
                let mut models = Vec::new();
                for size in sizes {
                    let frame = read_client_frame(&mut stream).await;
                    let compressed = threshold.is_some_and(|threshold| size >= threshold);
                    assert_eq!(
                        frame.first_byte,
                        if compressed { 0xc1 } else { 0x81 },
                        "extension={extension:?}, payload bytes={size}",
                    );
                    assert!(frame.masked);
                    assert_eq!(frame.mask_len, 4);
                    let decoded = if compressed {
                        if reset_dictionary {
                            dictionary.reset(false);
                        }
                        let mut wire = frame.payload;
                        wire.extend_from_slice(&[0, 0, 0xff, 0xff]);
                        let before = dictionary.total_out();
                        let mut output = vec![0; 16 * 1024];
                        dictionary
                            .decompress(&wire, &mut output, FlushDecompress::Sync)
                            .expect(
                                "mixed compressed/uncompressed frames must keep dictionary sync",
                            );
                        output.truncate((dictionary.total_out() - before) as usize);
                        output
                    } else {
                        frame.payload
                    };
                    assert_eq!(
                        decoded.len(),
                        size,
                        "threshold uses uncompressed UTF-8 bytes"
                    );
                    let body: Value = serde_json::from_slice(&decoded).unwrap();
                    assert_eq!(body["type"], "response.create");
                    assert_eq!(body["stream"], true);
                    models.push(body["model"].as_str().unwrap().to_owned());
                    write_server_text_frame(
                        &mut stream,
                        &completed_websocket_response("resp_threshold", 1, 1),
                    )
                    .await;
                }
                models
            });

            let profile = test_wire_profile();
            profile.apply_user_agent_override(&selection).unwrap();
            let client = CodexBackendClient::new(
                reqwest::Client::builder().no_proxy().build().unwrap(),
                format!("http://{address}"),
                profile,
            )
            .with_websocket_pool(Arc::new(CodexWebSocketPool::new(Duration::from_secs(60))));
            let timestamp_digits = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
                .to_string()
                .len();
            let base_len = serde_json::to_vec(&json!({
                    "type": "response.create",
                    "model": "\u{4f60}",
                    "stream": true,
                    "client_metadata": {"x-codex-ws-stream-request-start-ms": "0".repeat(timestamp_digits)},
                }))
                .unwrap()
                .len();
            let mut expected_models = Vec::new();
            for (index, size) in sizes.into_iter().enumerate() {
                let model = format!("\u{4f60}{}", "x".repeat(size - base_len));
                expected_models.push(model.clone());
                // A minimal synthetic body exercises the actual 128-byte boundary
                // after the transport adds its ordinary stream/timestamp metadata.
                let request = websocket_only_request(CodexResponsesRequest::from_body(
                    json!({"model": model, "stream": false})
                        .as_object()
                        .unwrap()
                        .clone(),
                ));
                let original = request.body().clone();
                let result = timeout(
                    Duration::from_secs(5),
                    client.create_response(
                        &request,
                        request_context("compression-chain", Some("compression-account")),
                    ),
                )
                .await
                .expect("bounded compressed WS exchange")
                .expect("compressed WS exchange");
                assert_eq!(result.transport, CodexBackendTransport::WebSocket);
                assert_eq!(
                    result.websocket_pool_decision,
                    Some(if index == 0 {
                        WebSocketPoolDecision::new()
                    } else {
                        WebSocketPoolDecision::reuse()
                    }),
                );
                assert_eq!(request.body(), &original);
            }
            assert_eq!(
                timeout(Duration::from_secs(5), server)
                    .await
                    .unwrap()
                    .unwrap(),
                expected_models,
                "alternating compression must preserve every message on the same socket",
            );
        }
    }
}

#[tokio::test]
async fn large_responses_use_continuation_frames_for_one_text_message() {
    const MIB: usize = 1024 * 1024;
    let make_request = |instructions: &str| {
        let mut request = codex_request("gpt-test", instructions, Vec::new());
        request.use_websocket = true;
        request.local_conversation_id = Some("fragment-test".to_owned());
        request
    };
    let context = request_context("fragment-test", Some("account-test"));

    // 用实际序列化的空指令测量 JSON 开销，边界包含元数据
    let (_, baseline) = capture_response_create(&make_request(""), context, false).await;
    let empty_payload = std::str::from_utf8(&baseline[0].payload).unwrap();
    let instructions_key = r#""instructions":""#;
    let start = empty_payload.find(instructions_key).unwrap() + instructions_key.len();
    // FIN 只在末帧，文本操作码和压缩标记只在首帧
    for (size, deflate, headers) in [
        (MIB, false, &[0x81][..]),
        (MIB + 1, false, &[0x01, 0x80]),
        (MIB + 1, true, &[0x41, 0x80]),
        (2 * MIB + 1, true, &[0x41, 0x00, 0x80]),
    ] {
        let mut instructions = "a".repeat(size - empty_payload.len());
        if size > 2 * MIB {
            // 分帧边界穿过一个 UTF-8 字符
            instructions.replace_range(MIB - start - 1..MIB - start + 3, "🌱");
        }
        let request = make_request(&instructions);
        let (_, frames) = capture_response_create(&request, context, deflate).await;
        let actual_headers: Vec<_> = frames.iter().map(|frame| frame.first_byte).collect();
        assert_eq!(actual_headers, headers);
        let mut payload = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            assert!(frame.masked);
            if !deflate {
                assert_eq!(frame.payload.len(), (size - index * MIB).min(MIB));
            }
            payload.extend_from_slice(&frame.payload);
        }
        if deflate {
            payload = decompress_permessage_deflate(&payload);
        }
        assert_eq!(payload.len(), size);
        let decoded: Value = serde_json::from_slice(&payload).unwrap();
        assert!(decoded["instructions"].as_str() == Some(&instructions));
    }
}

#[tokio::test]
async fn passthrough_keeps_exclusion_headers_in_extension_order_on_http_and_ws() {
    for websocket in [false, true] {
        let mut profile = test_wire_profile().snapshot();
        profile.passthrough = true;
        let profile = CodexWireProfileState::new(profile);
        let mut request = encode_request_with_headers(
            codex_request_body("gpt-test", "", Vec::new()),
            &[
                ("version", "4.5.6"),
                ("user-agent", "test-client/4.5.6"),
                ("x-codex-exclude", "tools"),
                ("x-codex-exclude-stream-fields", "delta.sequence_number"),
            ],
        );
        request.use_websocket = websocket;
        request.force_http_sse = !websocket;
        let context = request_context("req_passthrough", Some("account-passthrough"));
        let opening = if websocket {
            capture_profiled_response(&request, context, true, profile)
                .await
                .0
        } else {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let request = read_http_request(&mut stream).await;
                write_completed_sse_response(&mut stream).await;
                request
            });
            CodexBackendClient::new(
                reqwest::Client::builder().no_proxy().build().unwrap(),
                format!("http://{address}"),
                profile,
            )
            .create_response(&request, context)
            .await
            .unwrap();
            server.await.unwrap()
        };
        assert_eq!(read_header_value(&opening, "version"), Some("4.5.6"));
        assert_eq!(
            read_header_value(&opening, "user-agent"),
            Some("test-client/4.5.6")
        );
        assert_eq!(
            read_header_value(&opening, "x-codex-exclude"),
            Some("tools")
        );
        assert_eq!(
            read_header_value(&opening, "x-codex-exclude-stream-fields"),
            Some("delta.sequence_number")
        );
        // 透传保留原有扩展头位置；HTTP 会话投影和 WS 握手的序列化顺序不同。
        let expected = if websocket {
            [
                "x-codex-exclude",
                "x-codex-exclude-stream-fields",
                "user-agent",
                "version",
            ]
        } else {
            [
                "x-codex-exclude-stream-fields",
                "version",
                "user-agent",
                "x-codex-exclude",
            ]
        };
        let mut names = read_header_names(&opening);
        names.retain(|name| expected.contains(&name.as_str()));
        assert_eq!(names, expected);
    }
}

async fn capture_response_create(
    request: &CodexResponsesRequest,
    context: CodexRequestContext<'_>,
    deflate: bool,
) -> (String, Vec<ClientFrame>) {
    capture_profiled_response(request, context, deflate, test_wire_profile()).await
}

async fn capture_profiled_response(
    request: &CodexResponsesRequest,
    context: CodexRequestContext<'_>,
    deflate: bool,
    profile: CodexWireProfileState,
) -> (String, Vec<ClientFrame>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fingerprint server");
    let address = listener.local_addr().expect("fingerprint server address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept fingerprint client");
        let opening = upgrade_raw_socket(&mut stream, deflate).await;
        let mut frames = Vec::new();
        loop {
            let frame = read_client_frame(&mut stream).await;
            let finished = frame.first_byte & 0x80 != 0;
            frames.push(frame);
            if finished {
                break;
            }
        }
        write_server_text_frame(
            &mut stream,
            &completed_websocket_response("resp_wire_fingerprint", 1, 1),
        )
        .await;
        (opening, frames)
    });

    let client = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{address}/backend-api"),
        profile,
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::new(Duration::from_mins(1))));
    client
        .create_response(request, context)
        .await
        .expect("fingerprint WebSocket response");
    server.await.expect("fingerprint server task")
}

async fn upgrade_raw_socket(stream: &mut TcpStream, deflate: bool) -> String {
    let opening = read_http_request(stream).await;
    let websocket_key = read_header_value(&opening, "sec-websocket-key").expect("WebSocket key");
    let extension = if deflate {
        "Sec-WebSocket-Extensions: permessage-deflate\r\n"
    } else {
        ""
    };
    let response = format!(
        concat!(
            "HTTP/1.1 101 Switching Protocols\r\n",
            "Connection: Upgrade\r\n",
            "Upgrade: websocket\r\n",
            "Sec-WebSocket-Accept: {}\r\n",
            "{}",
            "\r\n"
        ),
        derive_accept_key(websocket_key.as_bytes()),
        extension
    );
    stream
        .write_all(response.as_bytes())
        .await
        .expect("write upgrade response");

    opening
}

async fn read_client_frame(stream: &mut TcpStream) -> ClientFrame {
    let first_byte = stream.read_u8().await.expect("frame first byte");
    let second_byte = stream.read_u8().await.expect("frame second byte");
    let payload_len = match second_byte & 0x7f {
        len @ 0..=125 => u64::from(len),
        126 => u64::from(stream.read_u16().await.expect("16-bit frame length")),
        127 => stream.read_u64().await.expect("64-bit frame length"),
        _ => unreachable!(),
    };
    let masked = second_byte & 0x80 != 0;
    let mut mask = [0_u8; 4];
    if masked {
        stream.read_exact(&mut mask).await.expect("frame mask");
    }
    let mut payload = vec![0_u8; usize::try_from(payload_len).expect("frame length fits usize")];
    stream
        .read_exact(&mut payload)
        .await
        .expect("frame payload");
    if masked {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % mask.len()];
        }
    }
    ClientFrame {
        first_byte,
        masked,
        mask_len: if masked { mask.len() } else { 0 },
        payload,
    }
}

fn decompress_permessage_deflate(payload: &[u8]) -> Vec<u8> {
    let mut compressed = payload.to_vec();
    // 补回 permessage-deflate 的同步刷新尾部，再加空终止块供完整流解码器读取
    compressed.extend_from_slice(&[0, 0, 0xff, 0xff, 1, 0, 0, 0xff, 0xff]);
    let mut output = Vec::new();
    DeflateDecoder::new(compressed.as_slice())
        .read_to_end(&mut output)
        .unwrap();
    output
}

async fn write_server_text_frame(stream: &mut TcpStream, payload: &str) {
    stream
        .write_all(&server_text_frame(payload))
        .await
        .expect("write server text frame");
}

fn server_text_frame(payload: &str) -> Vec<u8> {
    let payload = payload.as_bytes();
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x81);
    match payload.len() {
        len @ 0..=125 => frame.push(u8::try_from(len).expect("short frame length")),
        len @ 126..=65_535 => {
            frame.push(126);
            frame.extend_from_slice(
                &u16::try_from(len)
                    .expect("16-bit frame length")
                    .to_be_bytes(),
            );
        }
        len => {
            frame.push(127);
            frame.extend_from_slice(
                &u64::try_from(len)
                    .expect("64-bit frame length")
                    .to_be_bytes(),
            );
        }
    }
    frame.extend_from_slice(payload);
    frame
}

fn large_upload_client(addr: std::net::SocketAddr) -> (CodexBackendClient, CodexResponsesRequest) {
    let client = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
    let mut request = codex_request("gpt-test", "x".repeat(16 * 1024 * 1024), vec![]);
    request.use_websocket = true;
    request.local_conversation_id = Some("fragmented-create".into());
    (client, request)
}

#[tokio::test]
async fn fragmented_upload_can_outlast_five_minutes_with_write_progress() {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(65536).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let (client, request) = large_upload_client(listener.local_addr().unwrap());
    let (completed, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        upgrade_raw_socket(&mut socket, false).await;
        let mut frames = 0;
        loop {
            let frame = read_client_frame(&mut socket).await;
            frames += 1;
            if frames == 1 || frames == 8 {
                // 两次推进之间排空多个正文分片，让总耗时超过发送时限
                tokio::time::pause();
                tokio::time::sleep(Duration::from_secs(170)).await;
                tokio::time::resume();
            }
            if frame.first_byte == 0x80 {
                break;
            }
            assert!(matches!(frame.first_byte, 0x00 | 0x01));
        }
        assert!(frames > 8);
        write_server_text_frame(
            &mut socket,
            &completed_websocket_response("resp_slow_upload", 1, 1),
        )
        .await;
        received.await.unwrap();
    });
    let response = client
        .create_response(&request, request_context("slow-upload", None))
        .await
        .unwrap();
    assert!(response.body.contains("resp_slow_upload"));
    completed.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn fragmented_upload_sends_pong_before_final_continuation() {
    // 重复文本压缩后可以装入发送缓冲区，同线程的对端仍应能在上传中途发出 Ping
    for deflate in [false, true] {
        assert_pong_during_upload(deflate).await;
    }
}

async fn assert_pong_during_upload(deflate: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (client, request) = large_upload_client(listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.set_nodelay(true).unwrap();
        upgrade_raw_socket(&mut stream, deflate).await;
        let first = read_client_frame(&mut stream).await;
        assert_eq!(first.first_byte, if deflate { 0x41 } else { 0x01 });
        stream.write_all(&[0x89, 1, b'p']).await.unwrap();
        let mut pong = false;
        loop {
            let frame = read_client_frame(&mut stream).await;
            match frame.first_byte {
                0x8a => {
                    assert_eq!(frame.payload, b"p");
                    pong = true;
                }
                0x00 => {}
                0x80 => {
                    assert!(pong, "Pong must precede the final data frame");
                    break;
                }
                byte => panic!("unexpected frame {byte:x}"),
            }
        }
        write_server_text_frame(
            &mut stream,
            &completed_websocket_response("resp_ping_upload", 1, 1),
        )
        .await;
    });
    timeout(
        Duration::from_secs(15),
        client.create_response(&request, request_context("upload-ping", None)),
    )
    .await
    .unwrap()
    .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn partial_upload_honors_peer_reply_and_keeps_bare_disconnect_ambiguous() {
    for case in ["size_close", "error_then_close", "disconnect"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (client, request) = large_upload_client(listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            upgrade_raw_socket(&mut stream, false).await;
            // 只读首帧的第一个字节，让客户端余下的写入遇到背压
            assert_eq!(stream.read_u8().await.unwrap(), 0x01);
            if case == "disconnect" {
                return;
            }
            if case == "error_then_close" {
                write_server_text_frame(
                    &mut stream,
                    r#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"quota"}}"#,
                )
                .await;
            }
            stream.write_all(&[0x88, 2, 0x03, 0xf1]).await.unwrap();
            if case == "size_close" {
                let (mut http, _) = listener.accept().await.unwrap();
                let body = read_http_request_with_body(&mut http).await;
                assert!(body.starts_with(b"POST /codex/responses "));
                write_completed_sse_response(&mut http).await;
            } else {
                tokio::io::copy(&mut stream, &mut tokio::io::sink())
                    .await
                    .ok();
            }
        });
        let result = timeout(
            Duration::from_secs(15),
            client.create_response_stream(&request, request_context(case, None)),
        )
        .await
        .expect("upload must not wait for its write timeout");
        match case {
            "size_close" => {
                let mut response = result.unwrap();
                assert_eq!(
                    response.transport_metrics.decision,
                    Some(CodexTransportDecision::Http2WebSocketMessageTooLarge)
                );
                assert_eq!(response.transport, CodexBackendTransport::HttpSse);
                while let Some(chunk) = response.body.next().await {
                    chunk.unwrap();
                }
            }
            "error_then_close" => {
                let mut response = result.unwrap();
                let chunk = response.body.next().await.unwrap().unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&chunk).unwrap()["error"]["code"],
                    "rate_limit_exceeded"
                );
                assert!(response.body.next().await.is_none());
            }
            _ => {
                let err = match result {
                    Err(error) => error,
                    Ok(mut response) => response.body.next().await.unwrap().unwrap_err(),
                };
                let CodexClientError::WebSocket(error) = err else {
                    panic!("expected WebSocket failure")
                };
                assert!(error.close_before_terminal().is_none());
                let source = match &error {
                    CodexWebSocketExchangeError::ConnectionObserved { source, .. } => {
                        source.as_ref()
                    }
                    other => other,
                };
                assert!(matches!(
                    source,
                    CodexWebSocketExchangeError::PostSendAmbiguous { .. }
                ));
            }
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn upload_timeout_delivers_buffered_upstream_error() {
    let listener = tokio::net::TcpSocket::new_v4().unwrap();
    listener.set_recv_buffer_size(256 * 1024).unwrap();
    listener.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let listener = listener.listen(1).unwrap();
    let (client, request) = large_upload_client(listener.local_addr().unwrap());
    let (release, released) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        upgrade_raw_socket(&mut socket, false).await;
        // 首字节确认上传已开始。先把错误和 Ping 连续写出，再读取首片以解除背压。
        let mut opcode = [0];
        assert_eq!(socket.peek(&mut opcode).await.unwrap(), 1);
        assert_eq!(opcode, [0x01]);
        let mut reply = server_text_frame(
            r#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"quota"}}"#,
        );
        reply.extend_from_slice(&[0x89, 1, b'p']);
        socket.write_all(&reply).await.unwrap();
        assert_eq!(read_client_frame(&mut socket).await.first_byte, 0x01);
        timeout(Duration::from_secs(10), async {
            loop {
                let frame = read_client_frame(&mut socket).await;
                if frame.first_byte == 0x8a {
                    break;
                }
                assert_eq!(frame.first_byte, 0x00);
            }
        })
        .await
        .expect("peer error and following Ping should be read during upload");
        // Pong 证明此前的业务错误已经入队，保留连接直到写超时和错误交付均已完成
        tokio::time::pause();
        // 已进入内核的分片仍可刷新时限，让时钟在停读后随实际等待自动推进
        timeout(Duration::from_secs(610), released)
            .await
            .expect("stalled upload must deliver the buffered error")
            .unwrap();
        tokio::time::resume();
    });
    let mut response = client
        .create_response_stream(&request, request_context("upload_timeout_reply", None))
        .await
        .unwrap();
    let frame = response.body.next().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&frame).unwrap()["error"]["code"],
        "rate_limit_exceeded"
    );
    assert!(response.body.next().await.is_none());
    release.send(()).unwrap();
    server.await.unwrap();
}
