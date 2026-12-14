//! Responses WebSocket endpoint、opening handshake 与请求发送

use std::{error::Error as _, io, time::Duration};

use bytes::Bytes;
use gateway_core::error::ProxyConnectionHint;
use gateway_protocol::openai::events;
use tokio::io::BufWriter;
use tokio::time::timeout;
use tokio_tungstenite::{Connector, MaybeTlsStream, client_async_tls_with_config};
use tungstenite::{
    self,
    extensions::{ExtensionsConfig, compression::deflate::DeflateConfig},
    handshake::client::Request as WsRequest,
    http::Response as WsResponse,
    protocol::WebSocketConfig,
};

use crate::{
    transport::protocol::{
        responses::CodexResponsesRequest, websocket::websocket_response_create_payload_text,
    },
    transport::{
        client::CodexClientVisibleUpstreamResponse, diagnostics::CodexUpstreamSendPhase,
        endpoints::CODEX_RESPONSES_PATH, response_meta, tls,
    },
};

use super::{
    error::{CodexWebSocketExchangeError, CodexWebSocketUpstreamError},
    model::{
        CodexWebSocketConnection, CodexWebSocketRequest, ResponseCreateOpening,
        WebSocketContinuationRequirement,
    },
    pool::CodexWebSocketConnectionMetadata,
    pump::{PumpLogContext, PumpedWebSocket, RawWsStream},
};

const WEBSOCKET_EXTENSIONS: &str = "permessage-deflate; client_max_window_bits";
pub(crate) const WEBSOCKET_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) async fn send_websocket_request(
    websocket: &PumpedWebSocket,
    payload: &str,
) -> Result<(), CodexWebSocketExchangeError> {
    timeout(
        super::control::WEBSOCKET_SEND_TIMEOUT,
        websocket.send(tungstenite::Message::Text(payload.to_owned().into())),
    )
    .await
    .map_err(|_| CodexWebSocketExchangeError::SendTimeout {
        timeout: super::control::WEBSOCKET_SEND_TIMEOUT,
    })?
}

impl CodexWebSocketConnection {
    /// 构造 Responses WebSocket 连接描述。
    pub fn responses(
        base_url: &str,
        websocket_key: &str,
        business_headers: Vec<(String, String)>,
    ) -> Self {
        Self::at_endpoint(
            responses_websocket_endpoint(base_url),
            websocket_key,
            business_headers,
        )
    }

    fn at_endpoint(
        endpoint: String,
        websocket_key: &str,
        business_headers: Vec<(String, String)>,
    ) -> Self {
        let mut headers = Vec::new();
        if let Some(host) = websocket_host_header(&endpoint) {
            headers.push(("Host".to_string(), host));
        }
        headers.extend([
            ("Connection".to_string(), "Upgrade".to_string()),
            ("Upgrade".to_string(), "websocket".to_string()),
            ("Sec-WebSocket-Version".to_string(), "13".to_string()),
            ("Sec-WebSocket-Key".to_string(), websocket_key.to_string()),
        ]);
        headers.extend(business_headers);
        headers.push((
            "sec-websocket-extensions".to_string(),
            WEBSOCKET_EXTENSIONS.to_string(),
        ));
        Self {
            endpoint,
            headers,
            live_headers: None,
            outbound_proxy: None,
            egress_source: None,
            session_proxy: None,
        }
    }

    /// 构造 Responses WebSocket opening 与首条 `response.create` 消息
    pub fn responses_create_request(
        base_url: &str,
        websocket_key: &str,
        business_headers: Vec<(String, String)>,
        request: &CodexResponsesRequest,
    ) -> Result<CodexWebSocketRequest, serde_json::Error> {
        Ok(
            Self::response_create_opening(
                base_url,
                websocket_key,
                business_headers,
                request,
                false,
            )
            .with_payload(websocket_response_create_payload_text(request)?),
        )
    }

    pub(crate) fn response_create_opening(
        base_url: &str,
        websocket_key: &str,
        business_headers: Vec<(String, String)>,
        request: &CodexResponsesRequest,
        siwc: bool,
    ) -> ResponseCreateOpening {
        let path = if siwc {
            "/responses"
        } else {
            CODEX_RESPONSES_PATH
        };
        let connection = Self::at_endpoint(
            websocket_endpoint(base_url, path),
            websocket_key,
            business_headers,
        );
        ResponseCreateOpening {
            connection,
            continuation: WebSocketContinuationRequirement::from_request(request),
            codex_search_declared: crate::compat::declares_hosted_search(request.body()),
            generate: request.generate(),
        }
    }
}

/// 将 Codex backend base URL 转换为 Responses WebSocket endpoint。
pub fn responses_websocket_endpoint(base_url: &str) -> String {
    websocket_endpoint(base_url, CODEX_RESPONSES_PATH)
}

fn websocket_endpoint(base_url: &str, path: &str) -> String {
    let endpoint = format!("{}{}", base_url.trim_end_matches('/'), path);
    if let Some(rest) = endpoint.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = endpoint.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        endpoint
    }
}

/// Live sideband 复用同一条拨号路径；不计入请求连接预算。
pub(super) async fn connect_sideband_websocket(
    connection: &CodexWebSocketConnection,
) -> Result<(RawWsStream, WsResponse<Option<Vec<u8>>>), CodexWebSocketExchangeError> {
    connect_websocket(connection, None).await
}

pub(super) async fn connect_pumped_websocket(
    connection: &CodexWebSocketConnection,
    context: PumpLogContext,
    connection_budget: Option<&gateway_core::engine::connection::ConnectionBudget>,
    proxy_permit: Option<super::pool::proxy_capacity::ProxyConnectionPermit>,
) -> Result<(PumpedWebSocket, WsResponse<Option<Vec<u8>>>), CodexWebSocketExchangeError> {
    let (raw, response) = connect_websocket(connection, connection_budget).await?;
    let compression_threshold = negotiated_compression_threshold(&response);
    Ok((
        PumpedWebSocket::new(raw, context, compression_threshold, proxy_permit),
        response,
    ))
}

fn negotiated_compression_threshold(response: &WsResponse<Option<Vec<u8>>>) -> Option<usize> {
    // Tungstenite has already validated these extensions. Only the negotiated
    // client dictionary lifetime changes our outbound small-message threshold.
    response
        .headers()
        .get_all("sec-websocket-extensions")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .find_map(|extension| {
            let mut parameters = extension.split(';').map(str::trim);
            if parameters.next() != Some("permessage-deflate") {
                return None;
            }
            Some(
                if parameters.any(|value| value == "client_no_context_takeover") {
                    512
                } else {
                    128
                },
            )
        })
}

pub(super) fn websocket_connection_metadata(
    connection: &CodexWebSocketConnection,
    response: &WsResponse<Option<Vec<u8>>>,
) -> CodexWebSocketConnectionMetadata {
    CodexWebSocketConnectionMetadata {
        max_message_bytes: response
            .headers()
            .get("x-codex-websocket-max-message-bytes")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok()),
        routing_affinity: crate::transport::routing_affinity::ChatGptRoutingAffinity::from_response(
            &connection.endpoint,
            response.headers(),
        ),
        session_proxy: None,
        turn_state: response_meta::turn_state(response.headers()),
        set_cookie_headers: response_meta::set_cookie_headers(response.headers()),
        rate_limit_headers: response_meta::rate_limit_headers(response.headers()),
        rate_limit_observed_at: std::time::SystemTime::now(),
        response_metadata: response_meta::response_metadata(response.headers()),
        diagnostics: response_meta::diagnostics(
            Some(response.status().as_u16()),
            response.headers(),
        ),
    }
}

async fn connect_websocket(
    connection: &CodexWebSocketConnection,
    connection_budget: Option<&gateway_core::engine::connection::ConnectionBudget>,
) -> Result<(RawWsStream, WsResponse<Option<Vec<u8>>>), CodexWebSocketExchangeError> {
    let request = websocket_handshake_request(connection)?;
    let connector = tls::maybe_build_rustls_client_config_with_custom_ca()
        .map_err(|error| CodexWebSocketExchangeError::Connect {
            source: tungstenite::Error::Io(std::io::Error::other(error)),
            proxy_hint: None,
        })?
        .map(Connector::Rustls);
    let remaining = connection_budget
        .map(|budget| budget.begin())
        .transpose()
        .map_err(|error| CodexWebSocketExchangeError::Connect {
            source: tungstenite::Error::Io(std::io::Error::other(error)),
            proxy_hint: None,
        })?
        .flatten();
    let connect_timeout = remaining.map_or(WEBSOCKET_CONNECT_TIMEOUT, |remaining| {
        remaining.min(WEBSOCKET_CONNECT_TIMEOUT)
    });
    // 超时会取消拨号 future，当前阶段留给外层生成准确的代理诊断
    let mut proxy_hint = None;
    let result = timeout(connect_timeout, async {
        // Match upstream's native connector without bypassing explicit account routes.
        let stream = dial_account(connection, &mut proxy_hint).await?;
        match stream {
            MaybeTlsStream::Plain(tcp) => {
                let (websocket, response) =
                    client_async_tls_with_config(request, tcp, Some(websocket_config()), connector)
                        .await?;
                Ok((Box::new(websocket) as RawWsStream, response))
            }
            stream => {
                let (websocket, response) = client_async_tls_with_config(
                    request,
                    stream,
                    Some(websocket_config()),
                    connector,
                )
                .await?;
                Ok((Box::new(websocket) as RawWsStream, response))
            }
        }
    })
    .await
    .map_err(|_| {
        if connect_timeout < WEBSOCKET_CONNECT_TIMEOUT {
            CodexWebSocketExchangeError::Connect {
                source: tungstenite::Error::Io(std::io::Error::other(
                    gateway_core::engine::connection::ConnectionBudgetExhausted,
                )),
                proxy_hint,
            }
        } else {
            CodexWebSocketExchangeError::ConnectTimeout {
                timeout: connect_timeout,
                proxy_hint,
            }
        }
    })?;
    match result {
        Ok((websocket, response)) => Ok((websocket, response)),
        Err(tungstenite::Error::Http(response)) => Err(websocket_opening_error(response.as_ref())),
        Err(error @ tungstenite::Error::Io(_)) => {
            let egress = match &error {
                tungstenite::Error::Io(io) => io.get_ref().and_then(|source| {
                    source
                        .downcast_ref::<crate::transport::egress::CodexEgressError>()
                        .copied()
                }),
                _ => None,
            };
            egress.map_or_else(
                || {
                    Err(CodexWebSocketExchangeError::Connect {
                        source: error,
                        proxy_hint,
                    })
                },
                |error| Err(CodexWebSocketExchangeError::Egress(error)),
            )
        }
        Err(error) => Err(CodexWebSocketExchangeError::Connect {
            source: error,
            proxy_hint,
        }),
    }
}

async fn dial_account(
    connection: &CodexWebSocketConnection,
    proxy_hint: &mut Option<ProxyConnectionHint>,
) -> Result<MaybeTlsStream<tokio::net::TcpStream>, tungstenite::Error> {
    use tokio::net::lookup_host;
    use tungstenite::proxy::ProxyConfig;
    let invalid =
        || tungstenite::Error::Io(std::io::Error::other("account WebSocket egress failed"));
    let endpoint = url::Url::parse(connection.endpoint()).map_err(|_| invalid())?;
    let host = endpoint.host_str().ok_or_else(invalid)?;
    let dns_host = match endpoint.host() {
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        _ => host.to_owned(),
    };
    let port = endpoint.port_or_known_default().ok_or_else(invalid)?;
    *proxy_hint = Some(ProxyConnectionHint::InvalidConfiguration);
    let proxy = if connection.egress_source.is_some() {
        connection.outbound_proxy.as_ref()
    } else {
        gateway_egress::for_destination(connection.outbound_proxy.as_ref(), &endpoint)
            .map_err(|_| invalid())?
    };
    let Some(proxy) = proxy else {
        *proxy_hint = None;
        if let Some(source) = connection.egress_source {
            return Ok(MaybeTlsStream::Plain(
                crate::transport::egress::connect_source_bound(&dns_host, port, source)
                    .await
                    .map_err(|error| tungstenite::Error::Io(std::io::Error::other(error)))?,
            ));
        }
        return Ok(MaybeTlsStream::Plain(connect_tcp(&dns_host, port).await?));
    };
    if connection.egress_source.is_some() {
        return Err(tungstenite::Error::Io(std::io::Error::other(
            crate::transport::egress::CodexEgressError::ProxyConflict,
        )));
    }
    *proxy_hint = Some(ProxyConnectionHint::InvalidConfiguration);
    let mut proxy_url = url::Url::parse(proxy.expose_url()).map_err(|_| invalid())?;
    let tls_proxy = proxy_url.scheme() == "https";
    let proxy_port = proxy_url.port_or_known_default().ok_or_else(invalid)?;
    if tls_proxy {
        proxy_url.set_scheme("http").map_err(|_| invalid())?;
        proxy_url
            .set_port(Some(proxy_port))
            .map_err(|_| invalid())?;
    }
    let config = ProxyConfig::parse(proxy_url.as_str()).map_err(|_| invalid())?;
    let proxy_host = match proxy_url.host() {
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        _ => config.host.clone(),
    };
    *proxy_hint = Some(ProxyConnectionHint::Unreachable);
    let tcp = connect_tcp(&proxy_host, config.port).await?;
    let stream = if tls_proxy {
        *proxy_hint = None;
        let tls = tls::account_proxy_tls_config().map_err(|_| invalid())?;
        let name = rustls_pki_types::ServerName::try_from(proxy_host).map_err(|_| invalid())?;
        *proxy_hint = Some(ProxyConnectionHint::CheckProxy);
        MaybeTlsStream::Rustls(
            tokio_rustls::TlsConnector::from(tls)
                .connect(name, tcp)
                .await?,
        )
    } else {
        MaybeTlsStream::Plain(tcp)
    };
    // The pinned tungstenite fork sends domains remotely for both SOCKS schemes.
    *proxy_hint = None;
    let target = if proxy_url.scheme() == "socks5" {
        lookup_host((dns_host.as_str(), port))
            .await?
            .next()
            .ok_or_else(invalid)?
            .ip()
            .to_string()
    } else if proxy_url.scheme() == "socks5h" {
        dns_host
    } else {
        host.to_owned()
    };
    *proxy_hint = Some(ProxyConnectionHint::TunnelFailed);
    let stream =
        tokio_tungstenite::proxy::connect_via_proxy(BufWriter::new(stream), &config, &target, port)
            .await?;
    *proxy_hint = Some(ProxyConnectionHint::CheckProxy);
    Ok(stream.into_inner())
}

async fn connect_tcp(host: &str, port: u16) -> io::Result<tokio::net::TcpStream> {
    use hyper_util::client::legacy::connect::HttpConnector;
    use tower_service::Service;

    // 显式直连和代理端点复用 Hyper 的 DNS 与 Happy Eyeballs 连接器
    let authority = host.parse::<std::net::IpAddr>().map_or_else(
        |_| format!("{host}:{port}"),
        |ip| std::net::SocketAddr::new(ip, port).to_string(),
    );
    let uri = format!("http://{authority}")
        .parse::<hyper::Uri>()
        .map_err(|_| io::Error::other("invalid egress endpoint"))?;
    let mut connector = HttpConnector::new();
    connector
        .call(uri)
        .await
        .map(|stream| stream.into_inner())
        .map_err(|error| {
            // 保留系统错误码或 I/O 类型，不把 Hyper 记录的目标地址带入诊断
            let Some(cause) = error.source().and_then(|e| e.downcast_ref::<io::Error>()) else {
                return io::Error::other("account WebSocket connection failed");
            };
            cause
                .raw_os_error()
                .map_or_else(|| cause.kind().into(), io::Error::from_raw_os_error)
        })
}

fn websocket_handshake_request(
    connection: &CodexWebSocketConnection,
) -> Result<WsRequest, tungstenite::http::Error> {
    let mut builder = WsRequest::builder()
        .method("GET")
        .uri(connection.endpoint());
    if connection.live_headers.is_some() {
        if let Some(host) = websocket_host_header(connection.endpoint()) {
            builder = builder.header("host", host);
        }
        builder = builder
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header(
                "sec-websocket-key",
                tungstenite::handshake::client::generate_key(),
            );
    }
    for (name, value) in connection.headers() {
        if name.eq_ignore_ascii_case("sec-websocket-extensions") {
            continue;
        }
        builder = builder.header(name.as_str(), value.as_str());
    }
    let mut request = builder.body(())?;
    if let Some(headers) = &connection.live_headers {
        for name in headers.keys() {
            request.headers_mut().remove(name);
            for value in headers.get_all(name) {
                // Tungstenite serializes header values as text, as in Responses.
                if value.to_str().is_ok() {
                    request.headers_mut().append(name.clone(), value.clone());
                }
            }
        }
    }
    Ok(request)
}

fn websocket_config() -> WebSocketConfig {
    let mut extensions = ExtensionsConfig::default();
    extensions.permessage_deflate = Some(DeflateConfig::default());

    let mut config = WebSocketConfig::default();
    // 上游 Responses 事件属于 Codex 协议数据，不能沿用 tungstenite 的私有
    // 64 MiB message / 16 MiB frame 默认限制提前中断本可继续的响应。
    config.max_message_size = None;
    config.max_frame_size = None;
    config.extensions = extensions;
    config
}

fn websocket_opening_error(response: &WsResponse<Option<Vec<u8>>>) -> CodexWebSocketExchangeError {
    let status_code = response.status().as_u16();
    let raw_body = response
        .body()
        .as_ref()
        .map_or_else(Bytes::new, |body| Bytes::copy_from_slice(body));
    let body = String::from_utf8_lossy(&raw_body).into_owned();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|value| value.as_bytes().to_vec());
    let client_headers = response_meta::client_headers(response.headers());
    let retry_after_seconds = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(gateway_protocol::openai::parse_retry_after_seconds)
        .or_else(|| events::retry_after_seconds_from_body(&body));
    CodexWebSocketExchangeError::Upstream(Box::new(CodexWebSocketUpstreamError {
        status_code,
        retry_after_seconds,
        body,
        client_response: reqwest::StatusCode::from_u16(status_code)
            .ok()
            .map(|status| {
                Box::new(CodexClientVisibleUpstreamResponse::new(
                    status,
                    content_type,
                    client_headers,
                    raw_body,
                ))
            }),
        set_cookie_headers: response_meta::set_cookie_headers(response.headers()),
        rate_limit_headers: response_meta::rate_limit_headers(response.headers()),
        diagnostics: response_meta::diagnostics(Some(status_code), response.headers()),
        send_phase: CodexUpstreamSendPhase::BeforePayload,
    }))
}

fn websocket_host_header(endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(endpoint).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

#[cfg(test)]
mod live_header_tests {
    use super::*;
    use tungstenite::Message;

    struct VerifyBusinessHeaders;

    impl tungstenite::handshake::server::Callback for VerifyBusinessHeaders {
        fn on_request(
            self,
            request: &WsRequest,
            mut response: tungstenite::handshake::server::Response,
        ) -> Result<
            tungstenite::handshake::server::Response,
            tungstenite::handshake::server::ErrorResponse,
        > {
            assert_eq!(request.headers()["x-session-id"], "voice-reference");
            assert_eq!(
                request
                    .headers()
                    .get_all("x-business")
                    .iter()
                    .map(|value| value.as_bytes())
                    .collect::<Vec<_>>(),
                vec![b"second".as_slice(), b"third".as_slice()]
            );
            response.headers_mut().insert(
                "sec-websocket-extensions",
                "permessage-deflate".parse().unwrap(),
            );
            Ok(response)
        }
    }

    #[tokio::test]
    async fn live_sideband_opens_with_representable_business_headers_on_wire() {
        use futures::{SinkExt, StreamExt};
        use reqwest::header::{HeaderMap, HeaderValue};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}/v1/live/call_test", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut websocket = tokio_tungstenite::accept_hdr_async_with_config(
                stream,
                VerifyBusinessHeaders,
                Some(websocket_config()),
            )
            .await
            .unwrap();
            websocket
                .send(Message::Text("live-ready".into()))
                .await
                .unwrap();
        });
        let mut headers = HeaderMap::new();
        headers.append("x-business", HeaderValue::from_bytes(b"first\xff").unwrap());
        headers.append("x-business", HeaderValue::from_static("second"));
        headers.append("x-business", HeaderValue::from_static("third"));
        headers.insert("x-session-id", HeaderValue::from_static("voice-reference"));
        let connection = CodexWebSocketConnection::live(&endpoint, headers, None, None);
        timeout(Duration::from_secs(10), async {
            let (mut socket, response) = connect_sideband_websocket(&connection).await.unwrap();
            assert_eq!(response.status().as_u16(), 101);
            assert_eq!(
                socket.next().await.unwrap().unwrap(),
                Message::Text("live-ready".into())
            );
            server.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn live_handshake_retains_representable_multivalue_business_headers() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let mut headers = HeaderMap::new();
        headers.append("x-business", HeaderValue::from_bytes(b"first\xff").unwrap());
        headers.append("x-business", HeaderValue::from_static("second"));
        headers.append("x-business", HeaderValue::from_static("third"));
        headers.insert("x-session-id", HeaderValue::from_static("voice-reference"));
        let connection = CodexWebSocketConnection::live(
            "wss://example.test/v1/live/call_test",
            headers,
            None,
            None,
        );
        let request = websocket_handshake_request(&connection).unwrap();
        assert_eq!(request.headers()["host"], "example.test");
        assert_eq!(request.headers()["connection"], "Upgrade");
        assert_eq!(request.headers()["upgrade"], "websocket");
        assert_eq!(request.headers()["sec-websocket-version"], "13");
        assert_eq!(request.headers()["sec-websocket-key"].as_bytes().len(), 24);
        assert_eq!(
            request
                .headers()
                .get_all("x-business")
                .iter()
                .map(|v| v.as_bytes())
                .collect::<Vec<_>>(),
            vec![b"second".as_slice(), b"third".as_slice()]
        );
        assert_eq!(request.headers()["x-session-id"], "voice-reference");
    }
}
