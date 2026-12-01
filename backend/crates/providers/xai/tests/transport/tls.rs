//! 原生 Grok TLS ClientHello 的回环代理契约。

use std::sync::Arc;
use std::time::Duration;

use provider_xai::{
    GrokInferenceRequest, GrokInferenceTransport, GrokSessionBinding, OfficialGrokEndpointPolicy,
    ReqwestGrokInferenceTransport,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

#[tokio::test]
async fn official_inference_tls_should_match_grok_cli_client_hello() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = gateway_core::account::OutboundProxy::parse(&format!(
        "http://{}",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let capture = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut connect = Vec::new();
        while !connect.ends_with(b"\r\n\r\n") {
            assert!(connect.len() < 8192);
            connect.push(socket.read_u8().await.unwrap());
        }
        assert!(connect.starts_with(b"CONNECT cli-chat-proxy.grok.com:443 HTTP/1.1\r\n"));
        socket
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .unwrap();
        // 只读取公开的 ClientHello 后关闭连接，不发送证书，也不接收认证和模型请求
        let mut handshake = Vec::new();
        loop {
            assert_eq!(socket.read_u8().await.unwrap(), 22);
            let _record_version = socket.read_u16().await.unwrap();
            let record_len = usize::from(socket.read_u16().await.unwrap());
            assert!(record_len <= 16384);
            let start = handshake.len();
            handshake.resize(start + record_len, 0);
            socket.read_exact(&mut handshake[start..]).await.unwrap();
            assert!(handshake.len() <= 65536);
            if handshake.len() >= 4 {
                assert_eq!(handshake[0], 1);
                let size = u32::from_be_bytes([0, handshake[1], handshake[2], handshake[3]]);
                if handshake.len() >= 4 + size as usize {
                    return client_hello_fingerprint(&handshake[4..]);
                }
            }
        }
    });
    let transport =
        ReqwestGrokInferenceTransport::new(Arc::new(OfficialGrokEndpointPolicy)).unwrap();
    let request = GrokInferenceRequest::new(
        Url::parse("https://cli-chat-proxy.grok.com/v1/responses").unwrap(),
        Vec::new(),
        b"{}".to_vec(),
        GrokSessionBinding::new("tls-contract")
            .unwrap()
            .with_outbound_proxy(Some(proxy)),
    );
    let (response, fingerprint) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(transport.execute(request), capture)
    })
    .await
    .unwrap();
    assert!(response.is_err(), "捕获端在 TLS 握手后主动关闭");
    // 对照本机 Grok 1.0.92 的 ClientHello，随机值和扩展排列顺序不属于稳定画像
    assert_eq!(
        fingerprint.unwrap(),
        TlsClientHelloFingerprint {
            cipher_suites: vec![
                4866, 4865, 4867, 49196, 49195, 52393, 49200, 49199, 52392, 255
            ],
            extensions: vec![0, 5, 10, 11, 13, 16, 23, 35, 43, 45, 51],
            groups: vec![4588, 29, 23, 24],
            signature_algorithms: vec![1283, 1027, 1539, 2055, 2054, 2053, 2052, 1537, 1281, 1025],
            versions: vec![772, 771],
            key_share_groups: vec![4588, 29],
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        }
    );
}

#[derive(Debug, Default, PartialEq, Eq)]
struct TlsClientHelloFingerprint {
    cipher_suites: Vec<u16>,
    extensions: Vec<u16>,
    groups: Vec<u16>,
    signature_algorithms: Vec<u16>,
    versions: Vec<u16>,
    key_share_groups: Vec<u16>,
    alpn: Vec<Vec<u8>>,
}

fn client_hello_fingerprint(mut hello: &[u8]) -> TlsClientHelloFingerprint {
    fn take<'a>(input: &mut &'a [u8], len: usize) -> &'a [u8] {
        let (value, rest) = input.split_at(len);
        *input = rest;
        value
    }
    fn vector<'a>(input: &mut &'a [u8], prefix: usize) -> &'a [u8] {
        let len = take(input, prefix)
            .iter()
            .fold(0_usize, |len, byte| len * 256 + usize::from(*byte));
        take(input, len)
    }
    fn words(input: &[u8]) -> Vec<u16> {
        input
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| u16::from_be_bytes(*bytes))
            .collect()
    }
    take(&mut hello, 34);
    vector(&mut hello, 1);
    let mut profile = TlsClientHelloFingerprint {
        cipher_suites: words(vector(&mut hello, 2)),
        ..Default::default()
    };
    vector(&mut hello, 1);
    let mut extensions = vector(&mut hello, 2);
    while !extensions.is_empty() {
        let kind = u16::from_be_bytes(take(&mut extensions, 2).try_into().unwrap());
        profile.extensions.push(kind);
        let mut data = vector(&mut extensions, 2);
        match kind {
            10 => profile.groups = words(vector(&mut data, 2)),
            13 => profile.signature_algorithms = words(vector(&mut data, 2)),
            16 => {
                let mut protocols = vector(&mut data, 2);
                while !protocols.is_empty() {
                    profile.alpn.push(vector(&mut protocols, 1).to_vec());
                }
            }
            43 => profile.versions = words(vector(&mut data, 1)),
            51 => {
                let mut shares = vector(&mut data, 2);
                while !shares.is_empty() {
                    profile
                        .key_share_groups
                        .push(u16::from_be_bytes(take(&mut shares, 2).try_into().unwrap()));
                    vector(&mut shares, 2);
                }
            }
            _ => {}
        }
    }
    profile.extensions.sort_unstable();
    profile
}
