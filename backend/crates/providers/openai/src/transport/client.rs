//! Codex HTTP/SSE 上游客户端、请求头构造、TLS 与自定义 CA。

#[cfg(test)]
mod connection_tests {
    use super::super::protocol::responses::CodexResponsesRequest;
    use super::super::siwc as wire;
    use super::*;
    use gateway_core::engine::connection::ConnectionBudget;
    use serde_json::{Value, json};
    use std::{cell::Cell, time::Instant};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    thread_local! { static NOW: Cell<Instant> = Cell::new(Instant::now()); }
    fn now() -> Instant {
        NOW.with(Cell::get)
    }

    fn test_client(base: String, budget: ConnectionBudget) -> CodexBackendClient {
        let profile = super::super::profile::CodexWireProfile::parse_user_agent(
            "Codex Desktop/0.153.4 (Mac OS 15.7.1; arm64) unknown (Codex Desktop; 26.901.51231)",
        )
        .unwrap();
        CodexBackendClient::new(
            build_reqwest_client().unwrap(),
            base,
            CodexWireProfileState::new(profile),
        )
        .with_default_http_client()
        .with_connection_budget(budget)
    }

    async fn siwc_client(posts: u64) -> (MockServer, CodexBackendClient) {
        let server = MockServer::start().await;
        let mut client = test_client(server.uri(), ConnectionBudget::with_clock(now)).with_siwc();
        assert_eq!(client.base_url, "https://api.openai.com/v1");
        client.base_url = format!("{}/v1", server.uri());
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .insert_header("set-cookie", "oai-did=synthetic; Secure")
                    .insert_header("x-codex-turn-state", "synthetic")
                    .set_body_string("data: [DONE]\n\n"),
            )
            .expect(posts)
            .mount(&server)
            .await;
        (server, client)
    }

    #[test]
    fn siwc_effort_preserves_wire_type_and_only_inherits_on_native_continuation() {
        for effort in [
            json!("xhigh"),
            json!(0),
            json!(64),
            json!(null),
            json!(" "),
            json!(-1),
            json!(1.5),
            json!(true),
        ] {
            let mut request = json!({"previous_response_id":"resp_first","input":[
                {"type":"configuration_update","reasoning":{"effort":"medium"}},
                {"type":"configuration_update","reasoning":{"effort":effort}},
                {"type":"message","role":"user","content":"configuration_update"}
            ]});
            let value = wire::prepare(request.as_object_mut().unwrap(), Some(&json!("high")));
            assert_eq!(
                request["input"],
                json!([{"type":"message","role":"user","content":"configuration_update"}])
            );
            if !effort.is_u64() && effort != "xhigh" {
                assert!(value.is_none());
                assert!(request.get("reasoning").is_none());
                continue;
            }
            assert_eq!(value.as_ref(), Some(&effort));
            assert_eq!(request["reasoning"]["effort"], effort);
            for id in [json!("resp_next"), json!(" "), Value::Null] {
                let mut next = json!({"previous_response_id":id,"reasoning":{"effort":"low","summary":"auto"},"input":"next"});
                wire::prepare(next.as_object_mut().unwrap(), value.as_ref());
                let expected = if id == "resp_next" {
                    effort.clone()
                } else {
                    json!("low")
                };
                assert_eq!(
                    next["reasoning"],
                    json!({"effort":expected, "summary":"auto"})
                );
            }
        }
    }

    #[test]
    fn siwc_preserves_ws_continuation_and_output_limit_without_codex_metadata() {
        let mut body = json!({
            "previous_response_id":"resp_id", "client_metadata":{"session":"private"},
            "store":true, "max_output_tokens":16, "metadata":{"key":"value"},
            "input":[{"role":"system","content":"Guide"},{"type":"function_call_output","call_id":"call","output":"ok"}],
        });
        let input = body["input"].clone();
        wire::prepare(body.as_object_mut().unwrap(), None);
        assert_eq!(
            body,
            json!({"previous_response_id":"resp_id","store":false,"max_output_tokens":16,"input":input})
        );
        assert!(wire::validate(body.as_object().unwrap()).is_ok());
    }

    #[test]
    fn siwc_only_resumes_output_limit_with_an_id() {
        for (kind, reason, id, expected) in [
            (
                "response.incomplete",
                "max_output_tokens",
                "resp_limit",
                Some("resp_limit"),
            ),
            ("response.incomplete", "max_output_tokens", "", None),
            (
                "response.incomplete",
                "content_filter",
                "resp_filtered",
                None,
            ),
            ("response.incomplete", "unknown", "resp_unknown", None),
            ("response.failed", "max_output_tokens", "resp_failure", None),
        ] {
            let event =
                json!({"type":kind,"response":{"id":id,"incomplete_details":{"reason":reason}}});
            assert_eq!(wire::output_limit_id(&event), expected);
        }
    }

    #[tokio::test]
    async fn siwc_websocket_resumes_only_on_the_owner_after_output_limit() {
        use crate::transport::protocol::responses::PreviousResponseScope;
        use futures::{SinkExt, StreamExt};
        use tungstenite::{
            Message,
            handshake::server::{Request, Response},
            protocol::WebSocketConfig,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut config = WebSocketConfig::default();
            config.extensions.permessage_deflate = Some(Default::default());
            let mut ws = tokio_tungstenite::accept_hdr_async_with_config(
                stream,
                |req: &Request, mut response: Response| {
                    assert_eq!(req.uri().path(), "/v1/responses");
                    assert_eq!(req.headers()["authorization"], "Bearer synthetic");
                    for name in [
                        "cookie",
                        "chatgpt-account-id",
                        "x-codex-turn-state",
                        "session_id",
                        "originator",
                    ] {
                        assert!(!req.headers().contains_key(name), "{name}");
                    }
                    response
                        .headers_mut()
                        .insert("x-codex-turn-state", "ignored".parse().unwrap());
                    response
                        .headers_mut()
                        .insert("set-cookie", "ignored=1".parse().unwrap());
                    Ok(response)
                },
                Some(config),
            )
            .await
            .unwrap();
            for (content, event) in [
                (
                    "first",
                    json!({"type":"response.incomplete","response":{"id":"resp_limit","status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}}),
                ),
                (
                    "continue",
                    json!({"type":"response.completed","response":{"id":"resp_next","status":"completed","output":[]}}),
                ),
            ] {
                let text = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let frame: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(frame["type"], "response.create");
                assert_eq!(frame["input"], json!([{"role":"user","content":content}]));
                assert_eq!(frame["reasoning"], json!({"effort":64,"summary":"auto"}));
                assert_eq!(frame["store"], false);
                assert_eq!(frame["stream"], true);
                assert_eq!(frame["max_output_tokens"], 16);
                assert!(frame.get("client_metadata").is_none());
                assert_eq!(
                    frame.get("previous_response_id").and_then(Value::as_str),
                    (content == "continue").then_some("resp_limit")
                );
                ws.send(Message::Text(event.to_string().into()))
                    .await
                    .unwrap();
            }
        });
        let pool = Arc::new(CodexWebSocketPool::new(Duration::from_secs(60)));
        let mut client = test_client(base.clone(), ConnectionBudget::with_clock(now))
            .with_websocket_pool(pool.clone())
            .with_siwc();
        client.base_url = base;
        let mut context = CodexRequestContext::auxiliary(
            "Bearer synthetic",
            Some("fixture"),
            "req_ws",
            Some("installation"),
        );
        context.cookie_header = Some("ignored=1");
        context.turn_state = Some("ignored");
        context.session_id = Some("session");
        let mut owner = None;
        let mut previous_effort = None;
        tokio::time::timeout(Duration::from_secs(10), async {
            for (content, expected) in [("first","response.incomplete"), ("continue","response.completed")] {
                let mut body=json!({"model":"fixture","stream":false,"store":false,"input":content,"max_output_tokens":16,"client_metadata":{"fixture":true},"reasoning":{"effort":"low","summary":"auto"}});
                if owner.is_none() {
                    body["input"] = json!([
                        {"type":"configuration_update","reasoning":{"effort":"high"}},
                        {"role":"user","content":content},
                        {"type":"configuration_update","reasoning":{"effort":64}}
                    ]);
                }
                let mut request=CodexResponsesRequest::from_body(body.as_object().unwrap().clone());
                request.local_conversation_id=Some("fixture".to_owned());
                request.downstream_websocket_connection_id=Some("ws".to_owned());
                request.use_websocket=true;
                if owner.is_some() {
                    request.set_previous_response_id(Some("resp_limit".to_owned()));
                    request.previous_response_scope=Some(PreviousResponseScope::ConnectionLocal);
                }
                previous_effort = wire::prepare(request.body_mut(), previous_effort.as_ref());
                assert_eq!(previous_effort, Some(json!(64)));
                let mut response=client.create_response_stream_with_pool_account(&request,context,Some("fixture")).await.unwrap();
                assert!(response.set_cookie_headers.is_empty());
                assert!(response.turn_state.is_none());
                let id = response.websocket_connection_id.unwrap();
                assert_eq!(*owner.get_or_insert(id), id);
                let mut events=Vec::new();
                while let Some(chunk) = response.body.next().await {
                    events.extend_from_slice(&chunk.unwrap());
                }
                assert!(String::from_utf8(events).unwrap().contains(expected));
            }
            server.await.unwrap();
        }).await.unwrap();
        pool.shutdown().await;
    }

    #[tokio::test]
    async fn siwc_drops_account_and_turn_fields_without_touching_tool_output() {
        let (server, client) = siwc_client(1).await;
        let input =
            json!([{"type":"function_call_output","call_id":"call","output":"account_id=fixture"}]);
        let body = json!({
            "input":input,"model":"fixture","account_id":"old","cookie":"synthetic",
            "access_token":"synthetic","authorization":"synthetic","installationId":"old",
            "turnMetadata":{"account_id":"old"},"turn_state":"old","responseId":"old",
            "x-codex-turn-state":"old","client_metadata":{"installation_id":"old"}
        });
        let request = CodexResponsesRequest::from_body(body.as_object().unwrap().clone());
        let context = CodexRequestContext::auxiliary("Bearer synthetic", None, "req_fixture", None);
        client
            .create_response_stream_http_sse(&request, context)
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].body_json::<Value>().unwrap(),
            json!({"model":"fixture","input":input,"store":false,"stream":true})
        );
    }

    #[tokio::test]
    async fn siwc_http_applies_only_the_last_effort_without_touching_tool_history() {
        let (server, client) = siwc_client(1).await;
        let tool = json!({"type":"custom_tool_call_output","call_id":"call","output":"configuration_update"});
        let body = json!({
            "reasoning":{"effort":"low","summary":"auto","context":"all_turns"},
            "input":[
                {"type":"configuration_update","reasoning":{"effort":"medium"}},
                {"type":"message","role":"user","content":"hello"},
                {"type":"configuration_update","reasoning":{"effort":"xhigh"}},
                tool
            ]
        });
        let request = CodexResponsesRequest::from_body(body.as_object().unwrap().clone());
        let context = CodexRequestContext::auxiliary("Bearer synthetic", None, "req_effort", None);
        client
            .create_response_stream_http_sse(&request, context)
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let sent = requests[0].body_json::<Value>().unwrap();
        assert_eq!(
            sent["reasoning"],
            json!({"effort":"xhigh","summary":"auto","context":"all_turns"})
        );
        assert_eq!(sent["input"], json!([body["input"][1], tool]));
    }

    #[tokio::test]
    async fn siwc_http_normalizes_inputs_and_preserves_tool_history() {
        let (server, client) = siwc_client(2).await;
        let context = CodexRequestContext::auxiliary("Bearer synthetic", None, "req_fixture", None);
        let mut body = json!({"input":"Hello","store":true,"temperature":0.2,"max_output_tokens":200,"metadata":{"a":"b"}});
        let encode =
            |body: &Value| CodexResponsesRequest::from_body(body.as_object().unwrap().clone());
        client
            .create_response_stream_http_sse(&encode(&body), context)
            .await
            .unwrap();
        body["input"] = json!([{"type":"message","role":"system","content":"Guide"},{"type":"function_call_output","call_id":"call","output":"ok"},{"type":"message","role":"assistant","content":"Answer"}]);
        client
            .create_response_stream_http_sse(&encode(&body), context)
            .await
            .unwrap();
        body["previous_response_id"] = json!("resp_id");
        assert!(matches!(
            client
                .create_response_stream_http_sse(&encode(&body), context)
                .await,
            Err(CodexClientError::Privacy(_))
        ));
        body["previous_response_id"] = Value::Null;
        body["background"] = json!(true);
        assert!(matches!(
            client
                .create_response_stream_http_sse(&encode(&body), context)
                .await,
            Err(CodexClientError::Privacy(_))
        ));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].body_json::<Value>().unwrap(),
            json!({"input":[{"role":"user","content":"Hello"}],"store":false,"stream":true,"max_output_tokens":200})
        );
        body["input"][0] = json!({"role":"developer","content":"Guide"});
        assert_eq!(
            requests[1].body_json::<Value>().unwrap(),
            json!({"input":body["input"],"store":false,"stream":true,"max_output_tokens":200})
        );
    }

    #[tokio::test]
    async fn siwc_http_and_catalog_use_only_authorization_and_protocol_headers() {
        let (server, client) = siwc_client(1).await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":[{"id":"fixture","extra":"discard"}]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let mut context = CodexRequestContext::auxiliary(
            "Bearer synthetic",
            Some("fixture"),
            "req_fixture",
            Some("installation"),
        );
        context.cookie_header = Some("oai-did=synthetic");
        context.session_id = Some("session");
        let snapshot = client
            .fetch_models_with_context(context, Some("0.1.0"))
            .await
            .unwrap();
        let (models, archive, _) = snapshot.into_parts();
        assert_eq!(archive[0], 1);
        assert!(!String::from_utf8_lossy(&archive).contains("discard"));
        let restored = super::super::catalog::CodexModelCatalogSnapshot::restore(&archive).unwrap();
        assert_eq!(restored.models(), models.as_slice());
        let request = CodexResponsesRequest::from_body(
            json!({
                "model":"fixture","input":"hello".repeat(2000), "client_metadata":{"v":"fixture"},
                "metadata":{"a":1}, "store":true,"temperature":1,
                "account_id":"old","turn_state":"old","installation_id":"old","cookie":"synthetic"
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let response = client
            .create_response_stream_http_sse(&request, context)
            .await
            .unwrap();
        assert!(response.set_cookie_headers.is_empty() && response.turn_state.is_none());
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.headers["authorization"], "Bearer synthetic");
            assert!(request.url.query().is_none());
            for name in request.headers.keys() {
                assert!(
                    matches!(
                        name.as_str(),
                        "accept"
                            | "accept-encoding"
                            | "authorization"
                            | "host"
                            | "content-type"
                            | "content-length"
                            | "connection"
                    ),
                    "unexpected SIWC header: {name}"
                );
            }
        }
        let body = requests[1].body_json::<serde_json::Value>().unwrap();
        assert_eq!(
            body,
            json!({"model":"fixture","input":[{"role":"user","content":"hello".repeat(2000)}],"store":false,"stream":true})
        );
    }

    #[tokio::test]
    async fn shortened_connection_budget_preserves_injected_client_configuration() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let budget = ConnectionBudget::with_clock(now);
        budget.begin().unwrap();
        NOW.with(|clock| clock.set(clock.get() + Duration::from_secs(29)));
        let profile = test_client(base.clone(), budget.clone()).profile;
        let client = CodexBackendClient::new(
            Client::builder()
                .no_proxy()
                .user_agent("synthetic-injected-client")
                .build()
                .unwrap(),
            base.clone(),
            profile,
        )
        .with_connection_budget(budget);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                request.push(socket.read_u8().await.unwrap());
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8(request).unwrap()
        });
        tokio::time::timeout(
            Duration::from_secs(5),
            client.send_profiled(&client.profile.snapshot(), false, |http| http.get(base)),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            server
                .await
                .unwrap()
                .contains("user-agent: synthetic-injected-client\r\n")
        );
    }

    #[tokio::test]
    async fn subsecond_connection_budget_does_not_limit_response_duration() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let budget = ConnectionBudget::with_clock(now);
        budget.begin().unwrap();
        NOW.with(|clock| clock.set(clock.get() + Duration::from_millis(29_500)));
        let client = test_client(base.clone(), budget.clone());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let byte = socket.read_u8().await.unwrap();
                request.push(byte);
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            // Both response headers and body may arrive after the opening deadline.
            tokio::time::sleep(Duration::from_millis(650)).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(650)).await;
            socket.write_all(b"ok").await.unwrap();
        });
        let response = tokio::time::timeout(Duration::from_secs(5), async {
            client
                .send_profiled(&client.profile.snapshot(), false, |http| http.get(base))
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(response, "ok");
        assert!(budget.retry_delay(0, "req_connection").is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn exhausted_connection_budget_never_opens_http_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let budget = ConnectionBudget::default();
        for _ in 0..4 {
            budget.begin().unwrap();
        }
        let client = test_client(base, budget);
        let result = client
            .send_profiled(&client.profile.snapshot(), false, |_| {
                panic!("exhausted budget must not build or send a request")
            })
            .await;
        assert!(matches!(
            result,
            Err(CodexClientError::ConnectionBudgetExhausted)
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn shortened_connection_budget_preserves_account_proxy_and_headers() {
        use gateway_core::{
            account::{CredentialRevision, OutboundProxy, ProviderAccount, ProviderAccountId},
            routing::ProviderKind,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let account = ProviderAccount::new(
            ProviderAccountId::new("acct_connection_proxy").unwrap(),
            ProviderKind::new("openai").unwrap(),
            "synthetic".to_owned(),
            None,
            "oauth".to_owned(),
            CredentialRevision::new(1).unwrap(),
            None,
        )
        .with_outbound_proxy(Some(OutboundProxy::parse(&proxy).unwrap()));
        let budget = ConnectionBudget::with_clock(now);
        budget.begin().unwrap();
        NOW.with(|clock| clock.set(clock.get() + Duration::from_secs(29)));
        let client = test_client("http://upstream.invalid".to_owned(), budget)
            .for_account(&account)
            .unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                request.push(socket.read_u8().await.unwrap());
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            String::from_utf8(request).unwrap()
        });
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            client.send_profiled(&client.profile.snapshot(), false, |http| {
                http.get("http://upstream.invalid/responses")
                    .header("chatgpt-account-id", "synthetic-account")
                    .header("user-agent", client.profile.snapshot().user_agent())
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let request = server.await.unwrap();
        assert!(request.starts_with("GET http://upstream.invalid/responses HTTP/1.1\r\n"));
        assert!(request.contains("chatgpt-account-id: synthetic-account\r\n"));
        assert!(request.contains(&format!(
            "user-agent: {}\r\n",
            client.profile.snapshot().user_agent()
        )));
    }
}

use std::{
    collections::VecDeque,
    fmt,
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::transport::profile::CodexWireProfileState;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use gateway_core::runtime::RequestTuningHandle;
use gateway_core::time::DeploymentTimeZone;
use gateway_protocol::openai::{
    WS_REQUEST_HEADER_RESPONSES_LITE_CLIENT_METADATA_KEY, events::retry_after_seconds_from_body,
    sse::SseError,
};
use reqwest::{
    Client, Response as ReqwestResponse, StatusCode,
    header::{HeaderMap, RETRY_AFTER},
};
use serde_json::{Value, map::Map};
use thiserror::Error;
use uuid::Uuid;

use crate::transport::protocol::responses::{
    CodexResponsesRequest, TransportRequirement, X_CODEX_TURN_STATE_CLIENT_METADATA_KEY,
};

use super::diagnostics::{CodexUpstreamDiagnostics, CodexUpstreamFailure, CodexUpstreamSendPhase};
use super::egress::{CodexEgressError, CodexEgressRoute, CodexEgressRuntime};
use super::response_meta::CodexResponseMetadata;
use super::tls::{
    CustomCaError, build_reqwest_native_client_with_custom_ca, custom_ca_env_cache_key,
};
use super::websocket::{
    CodexWebSocketExchangeError, CodexWebSocketPool, CodexWebSocketPoolKey,
    CodexWebSocketRateLimitUpdates, CodexWebSocketRequest, CodexWebSocketResponseMetadataUpdates,
    PreparedWebSocket, WebSocketOriginBreaker, WebSocketPoolDecision,
};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const UPSTREAM_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub(super) const X_CODEX_WS_STREAM_REQUEST_START_MS_CLIENT_METADATA_KEY: &str =
    "x-codex-ws-stream-request-start-ms";
const MAX_CACHED_REQWEST_CLIENTS: usize = 256;
type ReqwestClientCacheKey = (Option<String>, String, String, Duration);

struct ReqwestClientCacheEntry {
    account_id: String,
    key: ReqwestClientCacheKey,
    client: Client,
}

#[derive(Default)]
struct ReqwestClientCache {
    entries: VecDeque<ReqwestClientCacheEntry>,
}

impl ReqwestClientCache {
    fn get(&mut self, key: &ReqwestClientCacheKey) -> Option<Client> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(index)?;
        let client = entry.client.clone();
        self.entries.push_back(entry);
        Some(client)
    }

    fn insert(&mut self, entry: ReqwestClientCacheEntry) -> Client {
        if let Some(client) = self.get(&entry.key) {
            return client;
        }
        while self.entries.len() >= MAX_CACHED_REQWEST_CLIENTS {
            self.entries.pop_front();
        }
        let client = entry.client.clone();
        self.entries.push_back(entry);
        client
    }

    fn evict_account(&mut self, account_id: &str) {
        self.entries.retain(|entry| entry.account_id != account_id);
    }

    fn evict_account_entries(&mut self) {
        self.entries.retain(|entry| entry.account_id.is_empty());
    }
}

static REQWEST_CLIENTS: OnceLock<Mutex<ReqwestClientCache>> = OnceLock::new();

fn reqwest_clients() -> &'static Mutex<ReqwestClientCache> {
    REQWEST_CLIENTS.get_or_init(|| Mutex::new(ReqwestClientCache::default()))
}

/// 构建复用连接池的 Codex HTTP 客户端。
pub fn build_reqwest_client() -> Result<Client, CustomCaError> {
    build_account_http_client("", None, "")
}

pub fn build_account_http_client(
    account_id: &str,
    proxy: Option<&gateway_core::account::OutboundProxy>,
    profile_identity: &str,
) -> Result<Client, CustomCaError> {
    build_account_http_client_with_timeout(
        account_id,
        proxy,
        profile_identity,
        UPSTREAM_CONNECT_TIMEOUT,
    )
}

fn build_account_http_client_with_timeout(
    account_id: &str,
    proxy: Option<&gateway_core::account::OutboundProxy>,
    profile_identity: &str,
    timeout: Duration,
) -> Result<Client, CustomCaError> {
    let cache_key = (
        custom_ca_env_cache_key(),
        egress_key(account_id, proxy),
        profile_identity.to_owned(),
        timeout,
    );
    if let Some(client) = reqwest_clients()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&cache_key)
    {
        return Ok(client);
    }

    // a5a844a: 普通 HTTP 的连接池与 TCP/H2 保活沿用 reqwest 默认值。
    // 保留账号出口、TLS、重定向与连接超时策略；源绑定 IPv6 独立管理连接池。
    let builder = gateway_egress::http_client(proxy)
        .map_err(|_| CustomCaError::ProxyConfiguration)?
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout);
    let client = build_reqwest_native_client_with_custom_ca(builder)?;
    let mut clients = reqwest_clients()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(clients.insert(ReqwestClientCacheEntry {
        account_id: account_id.to_owned(),
        key: cache_key,
        client,
    }))
}

pub fn evict_account_http_clients(account_id: &str) {
    reqwest_clients()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .evict_account(account_id);
}

pub fn evict_all_account_http_clients() {
    reqwest_clients()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .evict_account_entries();
}

fn egress_key(account_id: &str, proxy: Option<&gateway_core::account::OutboundProxy>) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(account_id.as_bytes());
    hash.update([0]);
    hash.update(
        proxy
            .map_or("deployment", |proxy| proxy.expose_url())
            .as_bytes(),
    );
    hex::encode(hash.finalize())
}

// ---------------------------------------------------------------------------
// 错误类型
// ---------------------------------------------------------------------------

/// 当前 Responses 请求最终失败时可原样返回给客户端的上游 HTTP 响应。
#[derive(Clone, PartialEq, Eq)]
pub struct CodexClientVisibleUpstreamResponse {
    status: u16,
    content_type: Option<Vec<u8>>,
    client_headers: Vec<(String, Bytes)>,
    body: Bytes,
}

pub(crate) struct CodexClientVisibleUpstreamResponseParts {
    pub(crate) status: u16,
    pub(crate) content_type: Option<Vec<u8>>,
    pub(crate) client_headers: Vec<(String, Bytes)>,
    pub(crate) body: Bytes,
}

impl CodexClientVisibleUpstreamResponse {
    pub(super) fn new(
        status: StatusCode,
        content_type: Option<Vec<u8>>,
        client_headers: Vec<(String, Bytes)>,
        body: Bytes,
    ) -> Self {
        Self {
            status: status.as_u16(),
            content_type,
            client_headers,
            body,
        }
    }

    pub const fn status(&self) -> u16 {
        self.status
    }

    pub fn content_type(&self) -> Option<&[u8]> {
        self.content_type.as_deref()
    }

    pub fn client_headers(&self) -> &[(String, Bytes)] {
        &self.client_headers
    }

    pub const fn body(&self) -> &Bytes {
        &self.body
    }

    pub(crate) fn into_parts(self) -> CodexClientVisibleUpstreamResponseParts {
        CodexClientVisibleUpstreamResponseParts {
            status: self.status,
            content_type: self.content_type,
            client_headers: self.client_headers,
            body: self.body,
        }
    }
}

impl fmt::Debug for CodexClientVisibleUpstreamResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexClientVisibleUpstreamResponse")
            .field("status", &self.status)
            .field(
                "content_type",
                &self.content_type.as_ref().map(|_| "<present>"),
            )
            .field("client_header_count", &self.client_headers.len())
            .field("body", &"<redacted>")
            .finish()
    }
}

/// Codex 上游 HTTP 客户端错误。
#[derive(Error)]
pub enum CodexClientError {
    #[error("privacy policy rejected the request: {0}")]
    Privacy(#[from] gateway_core::settings::privacy::PrivacyError),
    #[error("connection recovery budget exhausted")]
    ConnectionBudgetExhausted,
    /// Reqwest 传输失败。
    #[error("http transport error: {0}")]
    Http(#[from] reqwest::Error),
    /// 非流式 JSON 请求的 Reqwest 传输失败。
    #[error("HTTP JSON transport error: {0}")]
    HttpJson(#[source] reqwest::Error),
    /// 已收到错误响应头，但未能读取完整正文；不能作为可透传的 HTTP 原响应。
    #[error("upstream error response body read failed for status {status}")]
    ErrorBodyRead {
        #[source]
        source: reqwest::Error,
        status: StatusCode,
        diagnostics: Box<CodexUpstreamDiagnostics>,
        transport: CodexBackendTransport,
        transport_metrics: Box<CodexTransportMetrics>,
    },
    /// 自定义 CA 构建失败。
    #[error("custom CA transport error: {0}")]
    CustomCa(#[from] CustomCaError),
    /// 本地出口配置错误；不得被当作上游账号额度或认证错误。
    #[error("Codex egress configuration error: {0}")]
    Egress(#[from] CodexEgressError),
    /// 请求头名字无效。
    #[error("invalid request header name: {0}")]
    InvalidHeaderName(#[from] reqwest::header::InvalidHeaderName),
    /// 请求头值无效。
    #[error("invalid request header value: {0}")]
    InvalidHeaderValue(#[from] reqwest::header::InvalidHeaderValue),
    /// SSE 响应解析失败。
    #[error("invalid upstream SSE response: {0}")]
    InvalidSse(#[from] SseError),
    /// 模型目录不是一个完整、安全的官方快照。
    #[error("invalid Codex model catalog: {0}")]
    ModelCatalog(#[from] super::catalog::CodexModelCatalogError),
    /// HTTP/SSE 上游在空闲窗口内没有发送任何数据。
    #[error("upstream HTTP/SSE stream idle for {timeout:?}")]
    StreamIdleTimeout {
        /// 相邻数据块允许的最大空闲时间。
        timeout: Duration,
    },
    /// WebSocket 请求编码失败。
    #[error("failed to encode websocket request: {0}")]
    WebSocketEncode(#[source] serde_json::Error),
    /// 上游请求体 JSON 序列化失败。
    #[error("failed to encode upstream request body: {0}")]
    RequestBodyEncode(#[source] serde_json::Error),
    /// 上游请求体 zstd 压缩失败。
    #[error("failed to compress upstream request body: {0}")]
    RequestCompression(#[source] std::io::Error),
    /// WebSocket 请求失败。
    #[error("websocket request failed: {0}")]
    WebSocket(#[from] CodexWebSocketExchangeError),
    /// 上游返回非成功响应。
    #[error("upstream returned status {status}")]
    Upstream {
        /// 上游状态码。
        status: StatusCode,
        /// 上游错误体。
        body: String,
        /// 仅供当前 Responses 请求最终失败时原样返回的响应。
        client_response: Option<Box<CodexClientVisibleUpstreamResponse>>,
        /// 推导出的重试秒数。
        retry_after_seconds: Option<u64>,
        /// 上游诊断元数据。
        diagnostics: Box<CodexUpstreamDiagnostics>,
        /// 上游透传的 `set-cookie` 列表。
        set_cookie_headers: Vec<String>,
        /// 上游错误响应携带的限流头。
        rate_limit_headers: Vec<(String, String)>,
        /// 实际收到该上游响应的 transport。
        transport: CodexBackendTransport,
        /// 错误响应前已经确认的 transport 与 HTTP 阶段事实。
        transport_metrics: Box<CodexTransportMetrics>,
        /// 上游拒绝发生时业务 payload 的发送阶段。
        send_phase: CodexUpstreamSendPhase,
    },
}

impl fmt::Debug for CodexClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Privacy(error) => formatter
                .debug_tuple("CodexClientError::Privacy")
                .field(error)
                .finish(),
            Self::ConnectionBudgetExhausted => {
                formatter.write_str("CodexClientError::ConnectionBudgetExhausted")
            }
            Self::Http(_) => formatter.write_str("CodexClientError::Http([REDACTED])"),
            Self::HttpJson(_) => formatter.write_str("CodexClientError::HttpJson([REDACTED])"),
            Self::ErrorBodyRead {
                status, transport, ..
            } => formatter
                .debug_struct("CodexClientError::ErrorBodyRead")
                .field("status", status)
                .field("transport", transport)
                .finish_non_exhaustive(),
            Self::CustomCa(_) => formatter.write_str("CodexClientError::CustomCa([REDACTED])"),
            Self::Egress(_) => formatter.write_str("CodexClientError::Egress([REDACTED])"),
            Self::InvalidHeaderName(_) => {
                formatter.write_str("CodexClientError::InvalidHeaderName([REDACTED])")
            }
            Self::InvalidHeaderValue(_) => {
                formatter.write_str("CodexClientError::InvalidHeaderValue([REDACTED])")
            }
            Self::InvalidSse(_) => formatter.write_str("CodexClientError::InvalidSse([REDACTED])"),
            Self::ModelCatalog(error) => formatter
                .debug_tuple("CodexClientError::ModelCatalog")
                .field(error)
                .finish(),
            Self::StreamIdleTimeout { timeout } => formatter
                .debug_struct("CodexClientError::StreamIdleTimeout")
                .field("timeout", timeout)
                .finish(),
            Self::WebSocketEncode(_) => {
                formatter.write_str("CodexClientError::WebSocketEncode([REDACTED])")
            }
            Self::RequestBodyEncode(_) => {
                formatter.write_str("CodexClientError::RequestBodyEncode([REDACTED])")
            }
            Self::RequestCompression(_) => {
                formatter.write_str("CodexClientError::RequestCompression([REDACTED])")
            }
            Self::WebSocket(_) => formatter.write_str("CodexClientError::WebSocket([REDACTED])"),
            Self::Upstream {
                status,
                retry_after_seconds,
                transport,
                send_phase,
                ..
            } => formatter
                .debug_struct("CodexClientError::Upstream")
                .field("status", status)
                .field("retry_after_seconds", retry_after_seconds)
                .field("transport", transport)
                .field("send_phase", send_phase)
                .field("body", &"[REDACTED]")
                .finish(),
        }
    }
}

impl CodexClientError {
    /// 返回错误实际发生的 transport；请求编码等本地错误没有 transport。
    pub fn transport(&self) -> Option<CodexBackendTransport> {
        match self {
            Self::Http(_)
            | Self::StreamIdleTimeout { .. }
            | Self::InvalidSse(_)
            | Self::ModelCatalog(_) => Some(CodexBackendTransport::HttpSse),
            Self::HttpJson(_) => Some(CodexBackendTransport::HttpJson),
            Self::WebSocket(_) => Some(CodexBackendTransport::WebSocket),
            Self::Upstream { transport, .. } | Self::ErrorBodyRead { transport, .. } => {
                Some(*transport)
            }
            Self::ConnectionBudgetExhausted
            | Self::CustomCa(_)
            | Self::Egress(_)
            | Self::InvalidHeaderName(_)
            | Self::InvalidHeaderValue(_)
            | Self::WebSocketEncode(_)
            | Self::RequestBodyEncode(_)
            | Self::RequestCompression(_)
            | Self::Privacy(_) => None,
        }
    }

    pub(crate) fn upstream_failure(&self) -> Option<CodexUpstreamFailure> {
        match self {
            Self::Upstream {
                status,
                body,
                retry_after_seconds,
                diagnostics,
                client_response,
                set_cookie_headers,
                rate_limit_headers,
                send_phase,
                ..
            } => Some(CodexUpstreamFailure::from_response(
                *status,
                body,
                *retry_after_seconds,
                diagnostics,
                client_response.as_deref(),
                set_cookie_headers,
                rate_limit_headers,
                *send_phase,
            )),
            Self::WebSocket(error)
                if matches!(error.classified(), CodexWebSocketExchangeError::Upstream(_)) =>
            {
                let CodexWebSocketExchangeError::Upstream(upstream) = error.classified() else {
                    unreachable!("websocket error was checked above")
                };
                Some(CodexUpstreamFailure::from_response(
                    StatusCode::from_u16(upstream.status_code).unwrap_or(StatusCode::BAD_GATEWAY),
                    &upstream.body,
                    upstream.retry_after_seconds,
                    &upstream.diagnostics,
                    upstream.client_response.as_deref(),
                    &upstream.set_cookie_headers,
                    &upstream.rate_limit_headers,
                    upstream.send_phase,
                ))
            }
            _ => None,
        }
    }
}

/// Codex 客户端结果类型。
pub type CodexClientResult<T> = Result<T, CodexClientError>;

/// Codex SSE 字节流。
pub type CodexBackendSseStream =
    Pin<Box<dyn Stream<Item = CodexClientResult<Bytes>> + Send + 'static>>;

// ---------------------------------------------------------------------------
// 请求上下文与响应类型
// ---------------------------------------------------------------------------

/// 账号亲和决策传给 transport 的不可变遥测快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodexAccountSelectionTelemetry<'a> {
    affinity_hit: bool,
    escape_reason: Option<&'a str>,
    account_switch: bool,
}

impl<'a> CodexAccountSelectionTelemetry<'a> {
    pub const NONE: Self = Self {
        affinity_hit: false,
        escape_reason: None,
        account_switch: false,
    };

    #[must_use]
    pub const fn new(
        affinity_hit: bool,
        escape_reason: Option<&'a str>,
        account_switch: bool,
    ) -> Self {
        Self {
            affinity_hit,
            escape_reason,
            account_switch,
        }
    }

    #[must_use]
    pub const fn affinity_hit(self) -> bool {
        self.affinity_hit
    }

    #[must_use]
    pub const fn escape_reason(self) -> Option<&'a str> {
        self.escape_reason
    }

    #[must_use]
    pub const fn account_switch(self) -> bool {
        self.account_switch
    }
}

/// 单次 Codex 上游请求的上下文。
#[derive(Clone, Copy)]
pub struct CodexRequestContext<'a> {
    pub response_control: Option<&'a gateway_core::engine::response_control::ResponseControl>,
    /// 显式传递的请求诊断上下文，跨连接任务共享。
    pub trace: Option<&'a gateway_core::diagnostics::TraceContext>,
    /// Provider 已构造并脱敏持有的完整 Authorization 值。
    pub authorization: &'a str,
    /// ChatGPT 账号 ID。
    pub account_id: Option<&'a str>,
    /// 代理请求 ID。
    pub request_id: &'a str,
    /// 当前账号同一 turn 内的 opaque sticky-routing 状态。
    pub turn_state: Option<&'a str>,
    /// 客户端 turn metadata；其中 installation ID 已按当前账号处理。
    pub turn_metadata: Option<&'a str>,
    /// 下游 `version` 扩展头；存在时上游值由 Desktop 版本画像统一生成。
    pub version: Option<&'a str>,
    /// 客户端 window ID。
    pub codex_window_id: Option<&'a str>,
    /// 客户端 parent thread ID。
    pub parent_thread_id: Option<&'a str>,
    /// cookie 头。
    pub cookie_header: Option<&'a str>,
    /// 当前账号稳定派生的 installation ID。
    pub installation_id: Option<&'a str>,
    /// 客户端 session ID。
    pub session_id: Option<&'a str>,
    /// 客户端 thread ID。
    pub thread_id: Option<&'a str>,
    /// 客户端逻辑 request ID；缺失时使用代理请求 ID。
    pub client_request_id: Option<&'a str>,
    /// 账号亲和选择结果；仅用于结构化遥测，不参与 transport 决策。
    pub account_selection: CodexAccountSelectionTelemetry<'a>,
}

impl<'a> CodexRequestContext<'a> {
    #[must_use]
    pub const fn auxiliary(
        authorization: &'a str,
        account_id: Option<&'a str>,
        request_id: &'a str,
        installation_id: Option<&'a str>,
    ) -> Self {
        Self {
            response_control: None,
            trace: None,
            authorization,
            account_id,
            request_id,
            turn_state: None,
            turn_metadata: None,
            version: None,
            codex_window_id: None,
            parent_thread_id: None,
            cookie_header: None,
            installation_id,
            session_id: None,
            thread_id: None,
            client_request_id: None,
            account_selection: CodexAccountSelectionTelemetry::NONE,
        }
    }

    #[must_use]
    pub const fn with_response_control(
        mut self,
        control: Option<&'a gateway_core::engine::response_control::ResponseControl>,
    ) -> Self {
        self.response_control = control;
        self
    }

    #[must_use]
    pub const fn with_trace(mut self, trace: &'a gateway_core::diagnostics::TraceContext) -> Self {
        self.trace = Some(trace);
        self
    }
}

impl fmt::Debug for CodexRequestContext<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexRequestContext")
            .field("authorization", &"[REDACTED]")
            .field("account_id", &self.account_id.map(|_| "[REDACTED]"))
            .field("request_id", &self.request_id)
            .field("turn_state", &self.turn_state.map(|_| "[REDACTED]"))
            .field("turn_metadata", &self.turn_metadata.map(|_| "[REDACTED]"))
            .field("cookie_header", &self.cookie_header.map(|_| "[REDACTED]"))
            .field(
                "installation_id",
                &self.installation_id.map(|_| "[PSEUDONYM]"),
            )
            .field("account_selection", &self.account_selection)
            .finish_non_exhaustive()
    }
}

/// Codex Responses 实际使用的上游传输。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexBackendTransport {
    /// HTTP SSE 传输。
    HttpSse,
    /// 非流式 HTTP JSON 传输。
    HttpJson,
    /// WebSocket 传输。
    WebSocket,
}

/// transport owner 最终做出的稳定决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexTransportDecision {
    HttpRequired,
    ReusedWebSocket,
    ConnectedWebSocket,
    ExactWebSocket,
    RequiredWebSocket,
    Http2WebSocketBudgetExhausted,
    Http2WebSocketMessageTooLarge,
    Http2BreakerOpen,
    Http2PoolUnavailable,
}

impl CodexTransportDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HttpRequired => "http_required",
            Self::ReusedWebSocket => "ws_reused",
            Self::ConnectedWebSocket => "ws_connected_fast",
            Self::ExactWebSocket => "ws_exact_required",
            Self::RequiredWebSocket => "ws_required",
            Self::Http2WebSocketBudgetExhausted => "http2_ws_budget_exhausted",
            Self::Http2WebSocketMessageTooLarge => "http2_ws_message_too_large",
            Self::Http2BreakerOpen => "http2_breaker_open",
            Self::Http2PoolUnavailable => "http2_pool_unavailable",
        }
    }
}

/// transport 决策与握手阶段观测值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexTransportMetrics {
    pub decision: Option<CodexTransportDecision>,
    pub ws_connect_ms: Option<i64>,
    pub transport_decision_wait_ms: Option<i64>,
    pub upstream_headers_ms: Option<i64>,
    pub first_event_ms: Option<i64>,
    pub http_version: Option<String>,
}

/// 响应头之后在 live 流中采集的结构化限流更新。
pub type CodexRateLimitUpdates = CodexWebSocketRateLimitUpdates;

/// 响应头之后在 live 流中采集的请求级 metadata 更新。
pub type CodexResponseMetadataUpdates = CodexWebSocketResponseMetadataUpdates;

/// Codex Responses 上游 live SSE 响应。
pub struct CodexBackendStreamingResponse {
    pub(crate) routing_affinity: Option<super::routing_affinity::ChatGptRoutingAffinity>,
    /// 上游 SSE 字节流。
    pub body: CodexBackendSseStream,
    /// 实际使用的上游传输。
    pub transport: CodexBackendTransport,
    /// WebSocket 响应所绑定的连接；HTTP transport 为 `None`。
    pub websocket_connection_id: Option<Uuid>,
    /// 响应头或 metadata 事件里最先确认的 turn state。
    pub turn_state: Option<String>,
    /// 上游透传的 `set-cookie` 列表。
    pub set_cookie_headers: Vec<String>,
    /// 上游透传的限流头。
    pub rate_limit_headers: Vec<(String, String)>,
    /// 响应头的原始采集时刻；不随缓冲或连接复用刷新。
    pub rate_limit_observed_at: std::time::SystemTime,
    /// live stream 期间捕获的结构化限流更新。
    pub rate_limit_updates: Option<CodexRateLimitUpdates>,
    /// live stream 期间捕获的请求级 metadata 更新。
    pub response_metadata_updates: Option<CodexResponseMetadataUpdates>,
    /// WebSocket 连接池决策。
    pub websocket_pool_decision: Option<WebSocketPoolDecision>,
    /// 上游诊断元数据。
    pub diagnostics: CodexUpstreamDiagnostics,
    /// 安全响应元数据。
    pub response_metadata: CodexResponseMetadata,
    /// 传输选择与低延迟阶段耗时。
    pub transport_metrics: CodexTransportMetrics,
    /// terminal completed 后是否由池中 WebSocket 保留 connection-local continuation。
    pub connection_local_continuation: bool,
}

/// Codex 上游非流式 JSON 响应。
pub struct CodexBackendJsonResponse {
    /// 未经解析或重编码的完整响应正文。
    pub body: Bytes,
    /// 上游透传的 `set-cookie` 列表。
    pub set_cookie_headers: Vec<String>,
    /// 上游透传的限流头。
    pub rate_limit_headers: Vec<(String, String)>,
    pub rate_limit_observed_at: std::time::SystemTime,
    /// 上游诊断元数据。
    pub diagnostics: CodexUpstreamDiagnostics,
    /// 已筛选、可交给客户端的响应头。
    pub response_metadata: CodexResponseMetadata,
    /// HTTP 阶段耗时与版本。
    pub transport_metrics: CodexTransportMetrics,
}

// ---------------------------------------------------------------------------
// CodexBackendClient
// ---------------------------------------------------------------------------

/// Frozen transport identity for a single native payload-repair attempt.
#[derive(Clone)]
pub(super) struct RecoveryAttemptRoute {
    pub(super) profile: CodexWireProfileState,
    pub(super) egress: Option<CodexEgressRoute>,
    pub(super) pool_key: Option<CodexWebSocketPoolKey>,
}

/// Codex HTTP/SSE 上游客户端。
#[derive(Clone)]
pub struct CodexBackendClient {
    pub(super) siwc: bool,
    pub(super) privacy: Option<(
        Arc<dyn gateway_core::settings::privacy::CompiledPrivacyPolicy>,
        gateway_core::lifecycle::CancellationToken,
        Option<String>,
    )>,
    pub(super) fedramp_routing: bool,
    pub(super) routing_affinity: Option<super::routing_affinity::ChatGptRoutingAffinity>,
    pub(super) connection_budget: Option<gateway_core::engine::connection::ConnectionBudget>,
    pub(super) session_proxy:
        Option<Arc<dyn gateway_core::provider_ports::session_proxy::SessionProxyLease>>,
    pub(super) client: Client,
    pub(super) default_client: Client,
    pub(super) uses_deployment_client: bool,
    pub(super) base_url: String,
    pub(super) profile: CodexWireProfileState,
    pub(super) websocket_pool: Option<Arc<CodexWebSocketPool>>,
    pub(super) websocket_origin_breaker: WebSocketOriginBreaker,
    pub(super) websocket_origin_key: String,
    pub(super) outbound_proxy: Option<gateway_core::account::OutboundProxy>,
    pub(super) egress_key: String,
    pub(super) egress_runtime: Option<Arc<CodexEgressRuntime>>,
    pub(super) egress_route: Option<CodexEgressRoute>,
    pub(super) egress_account: Option<gateway_core::account::ProviderAccount>,
    pub(super) attempt_pinned: bool,
    pub(super) recovery_route: Option<Arc<OnceLock<RecoveryAttemptRoute>>>,
    pub(super) forced_pool_key: Option<CodexWebSocketPoolKey>,
    pub(super) request_tuning: Option<RequestTuningHandle>,
    pub(super) timezone: DeploymentTimeZone,
}

impl CodexBackendClient {
    pub(crate) fn with_siwc(mut self) -> Self {
        self.siwc = true;
        self.base_url = crate::SIWC_RESOURCE.to_owned();
        self.websocket_origin_key = format!(
            "{}:{}",
            websocket_origin_key(&self.base_url),
            self.egress_key
        );
        self.routing_affinity = None;
        self.fedramp_routing = false;
        self
    }
    pub(crate) fn with_fedramp_routing(mut self, enabled: bool) -> Self {
        self.fedramp_routing = enabled;
        self
    }

    pub(crate) fn with_routing_affinity(
        mut self,
        affinity: Option<super::routing_affinity::ChatGptRoutingAffinity>,
    ) -> Self {
        self.routing_affinity = affinity;
        self
    }

    pub(crate) fn with_default_http_client(mut self) -> Self {
        self.uses_deployment_client = true;
        self
    }

    pub(crate) fn has_connection_budget(&self) -> bool {
        self.connection_budget.is_some()
    }

    pub(crate) fn with_connection_budget(
        mut self,
        budget: gateway_core::engine::connection::ConnectionBudget,
    ) -> Self {
        self.connection_budget = Some(budget);
        self
    }
    // Shared only by a leased response and its sequential payload-repair retry.
    pub(crate) fn with_same_attempt_recovery(mut self) -> Self {
        self.recovery_route = Some(Arc::new(OnceLock::new()));
        self
    }

    pub(crate) fn quality_probe_scope(
        &self,
        account: &gateway_core::account::ProviderAccount,
    ) -> Result<serde_json::Value, gateway_core::operation::quality_probe::StateProbeReason> {
        use gateway_core::operation::quality_probe::StateProbeReason;
        // Keep the configured proxy and IPv6 policy. Rotating modes intentionally
        // select each probe request through the account's ordinary egress policy.
        let egress = if let Some(runtime) = &self.egress_runtime
            && account.outbound_proxy().is_none()
        {
            let state = runtime
                .snapshot()
                .map_err(|_| StateProbeReason::UnverifiedEgress)?;
            let mode = state
                .account_overrides
                .get(account.id())
                .copied()
                .flatten()
                .unwrap_or(state.default_mode);
            serde_json::json!({
                "mode": mode.as_str(),
                "binding": state.fixed_bindings.get(account.id()).map(ToString::to_string),
            })
        } else {
            serde_json::Value::Null
        };
        Ok(serde_json::json!({
            "proxy": account.outbound_proxy().map(gateway_core::account::OutboundProxy::expose_url),
            "profile": self.request_profile().map_err(|_| StateProbeReason::MissingEvidence)?.into_inner(),
            "egress": egress,
        }))
    }

    pub(crate) fn request_profile(
        &self,
    ) -> Result<gateway_core::account::OpaqueProviderData, serde_json::Error> {
        self.profile.request_snapshot()
    }

    pub(crate) fn with_request_profile(&self, profile: CodexWireProfileState) -> Self {
        let mut client = self.clone();
        client.profile = profile;
        client
    }

    pub(crate) const fn profile_state(&self) -> &CodexWireProfileState {
        &self.profile
    }
    pub fn for_account(
        &self,
        account: &gateway_core::account::ProviderAccount,
    ) -> Result<Self, CodexClientError> {
        let mut client = self.clone();
        client.session_proxy = None;
        client.fedramp_routing = false;
        client.profile = self.profile.frozen();
        client.outbound_proxy = account.outbound_proxy().cloned();
        client.egress_key = egress_key(account.id().as_str(), account.outbound_proxy());
        client
            .egress_key
            .push_str(&crate::credential::oauth_identity_key(account));
        client.egress_account = Some(account.clone());
        client.egress_route = None;
        client.attempt_pinned = false;
        client.recovery_route = None;
        client.forced_pool_key = None;
        client.websocket_origin_key = format!(
            "{}:{}",
            websocket_origin_key(&self.base_url),
            client.egress_key
        );
        client.client = if account.outbound_proxy().is_some() {
            let profile_identity = client.profile.snapshot().user_agent();
            build_account_http_client(
                account.id().as_str(),
                account.outbound_proxy(),
                &profile_identity,
            )?
        } else {
            self.default_client.clone()
        };
        Ok(client)
    }

    pub fn with_egress_runtime(mut self, runtime: Arc<CodexEgressRuntime>) -> Self {
        self.egress_runtime = Some(runtime);
        self
    }

    pub(crate) fn session_proxy_lease(
        &self,
    ) -> Option<Arc<dyn gateway_core::provider_ports::session_proxy::SessionProxyLease>> {
        self.session_proxy.clone()
    }

    pub(crate) fn for_session_proxy(
        &self,
        account: &gateway_core::account::ProviderAccount,
        lease: Arc<dyn gateway_core::provider_ports::session_proxy::SessionProxyLease>,
    ) -> Result<Self, CodexClientError> {
        let mut client = self.clone();
        client.profile = self.profile.frozen();
        client.attempt_pinned = false;
        client.recovery_route = None;
        client.forced_pool_key = None;
        client.client = build_account_http_client(
            account.id().as_str(),
            Some(lease.proxy()),
            &client.profile.snapshot().user_agent(),
        )?;
        client.outbound_proxy = Some(lease.proxy().clone());
        client.egress_key = egress_key(account.id().as_str(), Some(lease.proxy()));
        client
            .egress_key
            .push_str(&crate::credential::oauth_identity_key(account));
        client.websocket_origin_key = format!(
            "{}:{}",
            websocket_origin_key(&self.base_url),
            client.egress_key
        );
        // Explicit account source wins only for this attempt. The saved IPv6/proxy
        // configuration and its original native-route client remain unchanged.
        client.egress_runtime = None;
        client.egress_route = None;
        client.egress_account = Some(account.clone());
        client.session_proxy = Some(lease);
        Ok(client)
    }

    pub fn with_request_tuning(mut self, request_tuning: RequestTuningHandle) -> Self {
        self.websocket_origin_breaker = self
            .websocket_origin_breaker
            .clone()
            .with_request_tuning(request_tuning.clone());
        self.request_tuning = Some(request_tuning);
        self
    }

    pub(crate) fn with_timezone(mut self, timezone: DeploymentTimeZone) -> Self {
        self.timezone = timezone;
        self
    }

    pub(super) fn request_tuning(&self) -> gateway_core::routing::RequestTuning {
        self.request_tuning.as_ref().map_or_else(
            gateway_core::routing::RequestTuning::default,
            RequestTuningHandle::load,
        )
    }

    fn request_client(
        &self,
        profile: &super::profile::CodexWireProfile,
        timeout: Duration,
    ) -> CodexClientResult<Client> {
        if let Some(runtime) = &self.egress_runtime {
            if let Some(account) = &self.egress_account {
                runtime.check_account(account.id())?;
            }
            let selected = match (&self.egress_route, &self.egress_account) {
                (Some(route), _) => Some(route.clone()),
                (None, Some(account)) if !self.attempt_pinned => runtime.select(account)?,
                _ => None,
            };
            if let Some(route) = selected {
                return Ok(runtime.http_client_with_timeout(&route, profile, timeout)?);
            }
        }
        // Caller-injected clients may carry trust, DNS or other configuration
        // that reqwest cannot clone into a new builder. Only rebuild our own clients.
        if timeout < UPSTREAM_CONNECT_TIMEOUT
            && (self.uses_deployment_client || self.outbound_proxy.is_some())
        {
            return Ok(build_account_http_client_with_timeout(
                self.egress_account
                    .as_ref()
                    .map_or("", |account| account.id().as_str()),
                self.outbound_proxy.as_ref(),
                &profile.user_agent(),
                timeout,
            )?);
        }
        Ok(self.client.clone())
    }

    pub(super) async fn send_profiled<F>(
        &self,
        profile: &super::profile::CodexWireProfile,
        json: bool,
        build: F,
    ) -> CodexClientResult<ReqwestResponse>
    where
        F: FnOnce(Client) -> reqwest::RequestBuilder + Send,
    {
        let remaining = self
            .connection_budget
            .as_ref()
            .map(|budget| budget.begin())
            .transpose()
            .map_err(|_| CodexClientError::ConnectionBudgetExhausted)?
            .flatten();
        // Only shorten connect timeout. A response may legitimately take much longer.
        let connect_timeout = remaining.map_or(UPSTREAM_CONNECT_TIMEOUT, |remaining| {
            remaining.min(UPSTREAM_CONNECT_TIMEOUT)
        });
        if connect_timeout.is_zero() {
            return Err(CodexClientError::ConnectionBudgetExhausted);
        }
        let response = build(self.request_client(profile, connect_timeout)?)
            .send()
            .await;
        if (response.is_ok() || response.as_ref().is_err_and(|error| !error.is_connect()))
            && let Some(budget) = &self.connection_budget
        {
            budget.complete();
        }
        if let Some(lease) = &self.session_proxy {
            use gateway_core::provider_ports::session_proxy::SessionProxyOutcome;
            match &response {
                Ok(response) if response.status().is_server_error() => {
                    lease.report(SessionProxyOutcome::UpstreamFailure)
                }
                Err(error) if error.is_connect() || error.is_timeout() => {
                    lease.report(SessionProxyOutcome::NetworkFailure)
                }
                _ => {}
            }
        }
        response.map_err(|error| self.http_send_error(error, json))
    }

    pub(super) fn http_send_error(&self, error: reqwest::Error, json: bool) -> CodexClientError {
        let explicit_egress = self.egress_route.is_some()
            || self
                .egress_runtime
                .as_ref()
                .zip(self.egress_account.as_ref())
                .is_some_and(|(runtime, account)| runtime.active(account));
        // A typed TLS handshake failure is past source binding. Keep its cause
        // for the normal transient-I/O and certificate/protocol checks.
        if explicit_egress && error.is_connect() && !has_tls_cause(&error) {
            CodexClientError::Egress(CodexEgressError::ConnectFailed)
        } else if json {
            CodexClientError::HttpJson(error)
        } else {
            CodexClientError::Http(error)
        }
    }
}

fn has_tls_cause(error: &reqwest::Error) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if cause.is::<native_tls::Error>() || cause.is::<rustls::Error>() {
            return true;
        }
        source = cause.source();
    }
    false
}

/// 已完成账号级 opening 准备、但尚未发送 payload 的 transport。
pub(crate) struct PreparedResponseTransport {
    pub(super) requirement: TransportRequirement,
    pub(super) route: PreparedResponseRoute,
    pub(super) metrics: CodexTransportMetrics,
    pub(super) attempt_client: Option<Box<CodexBackendClient>>,
}

pub(super) enum PreparedResponseRoute {
    Http,
    WebSocket(Box<PreparedWebSocketRoute>),
}

pub(super) struct PreparedWebSocketRoute {
    pub(super) request: CodexWebSocketRequest,
    pub(super) prepared: PreparedWebSocket,
}

// ---------------------------------------------------------------------------
// 响应辅助函数
// ---------------------------------------------------------------------------

pub(super) fn log_websocket_pool_decision(
    context: CodexRequestContext<'_>,
    pool_account_id: Option<&str>,
    pool_context: Option<&WebSocketPoolLogContext>,
    decision: Option<WebSocketPoolDecision>,
) {
    let Some(decision) = decision else {
        return;
    };
    let rid_short = context.request_id.chars().take(8).collect::<String>();
    tracing::info!(
        request_id = %context.request_id,
        rid = %rid_short,
        account_id = pool_account_id.or(context.account_id).unwrap_or_default(),
        ws_pool = decision.kind(),
        affinity_hit = context.account_selection.affinity_hit(),
        escape_reason = context.account_selection.escape_reason().unwrap_or_default(),
        account_switch = context.account_selection.account_switch(),
        conversation_id_hash = pool_context.map_or("", |context| context.conversation_id_hash.as_str()),
        ws_pool_key_hash = pool_context.map_or("", |context| context.pool_key_hash.as_str()),
        "WebSocket pool decision"
    );
}

#[derive(Debug, Clone)]
pub(super) struct WebSocketPoolLogContext {
    conversation_id_hash: String,
    pool_key_hash: String,
}

impl WebSocketPoolLogContext {
    pub(super) fn from_key(key: &CodexWebSocketPoolKey) -> Self {
        Self {
            conversation_id_hash: key.conversation_id_hash(),
            pool_key_hash: key.stable_hash(),
        }
    }
}

pub(super) fn retry_after_seconds(headers: &HeaderMap, body: Option<&str>) -> Option<u64> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(gateway_protocol::openai::parse_retry_after_seconds)
        .or_else(|| body.and_then(retry_after_seconds_from_body))
}

pub(super) fn truncate_for_error(body: &str) -> String {
    body.chars().take(200).collect()
}

pub(super) struct CappedResponseBody {
    bytes: Vec<u8>,
    limit_exceeded: bool,
}

impl CappedResponseBody {
    pub(super) const fn limit_exceeded(&self) -> bool {
        self.limit_exceeded
    }

    pub(super) fn into_string(self) -> String {
        String::from_utf8_lossy_owned(self.bytes)
    }
}

pub(super) async fn read_capped_response_body(
    response: ReqwestResponse,
    max_bytes: usize,
) -> Result<CappedResponseBody, reqwest::Error> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Ok(CappedResponseBody {
            bytes: Vec::new(),
            limit_exceeded: true,
        });
    }

    let mut bytes = Vec::with_capacity(
        response
            .content_length()
            .and_then(|length| usize::try_from(length).ok())
            .map_or(0, |length| length.min(max_bytes)),
    );
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await.transpose()? {
        let remaining = max_bytes.saturating_sub(bytes.len());
        if chunk.len() > remaining {
            bytes.extend_from_slice(&chunk[..remaining]);
            return Ok(CappedResponseBody {
                bytes,
                limit_exceeded: true,
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(CappedResponseBody {
        bytes,
        limit_exceeded: false,
    })
}

pub(super) async fn read_error_response_body(
    response: ReqwestResponse,
) -> Result<Bytes, reqwest::Error> {
    response.bytes().await
}

// ---------------------------------------------------------------------------
// 请求辅助函数
// ---------------------------------------------------------------------------

pub(super) fn websocket_upstream_request(
    request: &CodexResponsesRequest,
    siwc: bool,
) -> CodexResponsesRequest {
    let mut request = request.clone();
    if !siwc {
        super::request::normalize_generate_upstream_body(request.body_mut());
        project_websocket_client_metadata(&mut request);
    }
    // 上游通过流式事件执行，下游仍按客户端原来的偏好返回响应。
    if !request.stream() {
        request
            .body_mut()
            .insert("stream".to_owned(), Value::Bool(true));
    }
    request
}

fn project_websocket_client_metadata(request: &mut CodexResponsesRequest) {
    let mut metadata = match request.client_metadata() {
        Some(Value::Object(metadata)) => metadata.clone(),
        None => Map::new(),
        Some(_) => return,
    };
    if let Some(responses_lite) = request.responses_lite.clone() {
        metadata
            .entry(WS_REQUEST_HEADER_RESPONSES_LITE_CLIENT_METADATA_KEY.to_owned())
            .or_insert(Value::String(responses_lite));
    }
    let turn_state = request.turn_state.clone();
    match turn_state {
        Some(turn_state) => {
            metadata.insert(
                X_CODEX_TURN_STATE_CLIENT_METADATA_KEY.to_owned(),
                Value::String(turn_state),
            );
        }
        None => {
            metadata.remove(X_CODEX_TURN_STATE_CLIENT_METADATA_KEY);
        }
    }
    metadata.insert(
        X_CODEX_WS_STREAM_REQUEST_START_MS_CLIENT_METADATA_KEY.to_string(),
        Value::String(now_unix_timestamp_millis().to_string()),
    );
    request.set_client_metadata(Some(Value::Object(metadata)));
}

pub(super) fn now_unix_timestamp_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

pub(super) fn openai_subagent_from_metadata(client_metadata: Option<&Value>) -> Option<String> {
    Some(
        client_metadata?
            .as_object()?
            .get("x-openai-subagent")?
            .as_str()?
            .to_owned(),
    )
}

// ---------------------------------------------------------------------------
// 错误转换辅助函数
// ---------------------------------------------------------------------------

pub(super) fn websocket_exchange_error_to_client_error(
    error: CodexWebSocketExchangeError,
) -> CodexClientError {
    if error.connection_budget_exhausted() {
        return CodexClientError::ConnectionBudgetExhausted;
    }
    match error {
        CodexWebSocketExchangeError::Egress(error) => CodexClientError::Egress(error),
        CodexWebSocketExchangeError::Upstream(upstream) => {
            let upstream = *upstream;
            CodexClientError::Upstream {
                status: StatusCode::from_u16(upstream.status_code)
                    .unwrap_or(StatusCode::BAD_GATEWAY),
                body: upstream.body,
                client_response: upstream.client_response,
                retry_after_seconds: upstream.retry_after_seconds,
                diagnostics: Box::new(upstream.diagnostics),
                set_cookie_headers: upstream.set_cookie_headers,
                rate_limit_headers: Vec::new(),
                transport: CodexBackendTransport::WebSocket,
                transport_metrics: Box::default(),
                send_phase: upstream.send_phase,
            }
        }
        error => CodexClientError::WebSocket(error),
    }
}

pub(super) fn websocket_success_decision(
    requirement: TransportRequirement,
    prepared: &PreparedWebSocket,
) -> CodexTransportDecision {
    match requirement {
        TransportRequirement::ExactWebSocketContinuation => CodexTransportDecision::ExactWebSocket,
        TransportRequirement::ExplicitWebSocketWarmup | TransportRequirement::WebSocketNewChain => {
            CodexTransportDecision::RequiredWebSocket
        }
        _ if prepared.reused() => CodexTransportDecision::ReusedWebSocket,
        _ => CodexTransportDecision::ConnectedWebSocket,
    }
}

pub(super) fn local_http_fallback_decision(
    error: &CodexWebSocketExchangeError,
) -> Option<CodexTransportDecision> {
    match error.classified() {
        CodexWebSocketExchangeError::OriginCircuitOpen
        | CodexWebSocketExchangeError::OriginHalfOpenBusy => {
            Some(CodexTransportDecision::Http2BreakerOpen)
        }
        CodexWebSocketExchangeError::ContinuationUnavailable { .. } => {
            Some(CodexTransportDecision::Http2PoolUnavailable)
        }
        _ => None,
    }
}

pub(super) fn merge_preparation_metrics(
    response: &mut CodexTransportMetrics,
    preparation: CodexTransportMetrics,
) {
    response.decision = preparation.decision;
    response.ws_connect_ms = preparation.ws_connect_ms;
    response.transport_decision_wait_ms = preparation.transport_decision_wait_ms;
}

pub(super) fn elapsed_duration_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis())
        .unwrap_or(i64::MAX)
        .max(1)
}

pub(super) fn http_version_name(version: reqwest::Version) -> &'static str {
    match version {
        reqwest::Version::HTTP_09 => "HTTP/0.9",
        reqwest::Version::HTTP_10 => "HTTP/1.0",
        reqwest::Version::HTTP_11 => "HTTP/1.1",
        reqwest::Version::HTTP_2 => "HTTP/2",
        reqwest::Version::HTTP_3 => "HTTP/3",
        _ => "unknown",
    }
}

pub(super) fn websocket_origin_key(base_url: &str) -> String {
    let origin = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(format!(
                "{}://{}:{}",
                url.scheme(),
                host,
                url.port_or_known_default().unwrap_or_default()
            ))
        })
        .unwrap_or_else(|| base_url.trim_end_matches('/').to_string());
    match custom_ca_env_cache_key() {
        Some(tls_profile) => format!("{origin}\0{tls_profile}"),
        None => origin,
    }
}
