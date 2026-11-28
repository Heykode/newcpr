//! 使用与 Provider 请求一致的显式代理协议，执行有超时和响应大小限制的出口测试。

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use gateway_admin::{
    model::proxies::{
        ProxyLocationDetection, ProxyTestResult, TargetProbeOutcome, TargetProbeResult,
    },
    ports::proxy::{ProbeRoute, ProxyProbe},
};
use gateway_core::account::RequestLocation;
use serde::Deserialize;

fn probe_client(route: ProbeRoute<'_>) -> Result<reqwest::ClientBuilder, &'static str> {
    match route {
        ProbeRoute::Direct => Ok(reqwest::Client::builder().no_proxy()),
        ProbeRoute::Deployment => gateway_egress::http_client(None),
        ProbeRoute::Proxy(proxy) => gateway_egress::http_client(Some(proxy)),
    }
    .map_err(|_| "代理地址不合法")
}

enum ProbeStrategy {
    Single(String),
    Dual {
        ipv4_endpoint: String,
        ipv6_endpoint: String,
    },
}

pub struct HttpProxyProbe {
    strategy: ProbeStrategy,
    location_endpoint: String,
    build_client: Arc<ProxyClientBuilder>,
}

type ProxyClientBuilder =
    dyn Fn(reqwest::ClientBuilder) -> Result<reqwest::Client, &'static str> + Send + Sync;

impl Default for HttpProxyProbe {
    fn default() -> Self {
        Self::new_dual(
            "https://api.ipify.org?format=json",
            "https://api6.ipify.org?format=json",
        )
    }
}

async fn read_probe_body(mut response: reqwest::Response) -> Result<Vec<u8>, &'static str> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "出口检测响应读取失败")? {
        if body.len() + chunk.len() > 1024 {
            return Err("出口检测响应过大");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

impl HttpProxyProbe {
    #[must_use]
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            strategy: ProbeStrategy::Single(endpoint.into()),
            location_endpoint: "https://ipwho.is/".to_owned(),
            build_client: Arc::new(|builder| builder.build().map_err(|_| "无法创建代理连接")),
        }
    }

    #[must_use]
    pub fn new_dual(ipv4_endpoint: impl Into<String>, ipv6_endpoint: impl Into<String>) -> Self {
        Self {
            location_endpoint: "https://ipwho.is/".to_owned(),
            strategy: ProbeStrategy::Dual {
                ipv4_endpoint: ipv4_endpoint.into(),
                ipv6_endpoint: ipv6_endpoint.into(),
            },
            build_client: Arc::new(|builder| builder.build().map_err(|_| "无法创建代理连接")),
        }
    }

    /// 由组合根注入与 Provider 请求一致的证书信任策略。
    #[must_use]
    pub fn with_client_builder<E>(
        mut self,
        build: impl Fn(reqwest::ClientBuilder) -> Result<reqwest::Client, E> + Send + Sync + 'static,
    ) -> Self {
        self.build_client = Arc::new(move |builder| {
            build(builder).map_err(|_| "无法创建代理连接，请检查证书信任配置")
        });
        self
    }

    async fn request(
        &self,
        proxy: ProbeRoute<'_>,
        endpoint: &str,
    ) -> Result<reqwest::Response, &'static str> {
        let builder = probe_client(proxy)?
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none());
        let client = (self.build_client)(builder)?;
        client.get(endpoint).send().await.map_err(|error| {
            if error.is_timeout() {
                "出口连接超时"
            } else {
                "出口连接失败"
            }
        })
    }

    async fn exit_ip_at(
        &self,
        proxy: ProbeRoute<'_>,
        endpoint: &str,
    ) -> Result<IpAddr, &'static str> {
        let response = self.request(proxy, endpoint).await?;
        if !response.status().is_success() {
            return Err(
                if response.status() == reqwest::StatusCode::PROXY_AUTHENTICATION_REQUIRED {
                    "代理认证失败"
                } else {
                    "出口检测服务返回错误状态"
                },
            );
        }
        let body = read_probe_body(response).await?;
        #[derive(Deserialize)]
        struct Response {
            ip: IpAddr,
        }
        serde_json::from_slice::<Response>(&body)
            .map(|response| response.ip)
            .map_err(|_| "出口检测响应不合法")
    }
}

impl HttpProxyProbe {
    async fn timed_exit_ip_at(
        &self,
        proxy: ProbeRoute<'_>,
        endpoint: &str,
    ) -> (Result<IpAddr, &'static str>, u64) {
        let started = Instant::now();
        let result = self.exit_ip_at(proxy, endpoint).await;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        (result, latency_ms)
    }

    async fn test_connection(&self, proxy: ProbeRoute<'_>) -> ProxyTestResult {
        let started = Instant::now();
        let timeout_limit = Duration::from_secs(15);

        match &self.strategy {
            ProbeStrategy::Single(endpoint) => {
                let result =
                    tokio::time::timeout(timeout_limit, self.exit_ip_at(proxy, endpoint)).await;
                let result = result.unwrap_or(Err("代理连接超时"));
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                match result {
                    Ok(ip) => {
                        let (exit_ipv4, exit_ipv6) = match ip {
                            IpAddr::V4(v4) => (Some(v4), None),
                            IpAddr::V6(v6) => (None, Some(v6)),
                        };
                        ProxyTestResult {
                            location: ProxyLocationDetection::NotRequested,
                            success: true,
                            latency_ms,
                            exit_ip: Some(ip),
                            exit_ipv4,
                            exit_ipv6,
                            message: "连接成功".to_owned(),
                        }
                    }
                    Err(error) => ProxyTestResult {
                        location: ProxyLocationDetection::NotRequested,
                        success: false,
                        latency_ms,
                        exit_ip: None,
                        exit_ipv4: None,
                        exit_ipv6: None,
                        message: error.to_owned(),
                    },
                }
            }
            ProbeStrategy::Dual {
                ipv4_endpoint,
                ipv6_endpoint,
            } => {
                let probe = async {
                    tokio::join!(
                        self.timed_exit_ip_at(proxy, ipv4_endpoint),
                        self.timed_exit_ip_at(proxy, ipv6_endpoint),
                    )
                };
                let result = tokio::time::timeout(timeout_limit, probe).await;
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                match result {
                    Ok(((ipv4, latency_v4), (ipv6, latency_v6))) => {
                        let exit_ipv4: Option<Ipv4Addr> = match ipv4 {
                            Ok(IpAddr::V4(value)) => Some(value),
                            _ => None,
                        };
                        let exit_ipv6: Option<Ipv6Addr> = match ipv6 {
                            Ok(IpAddr::V6(value)) => Some(value),
                            _ => None,
                        };
                        let latency_ms = if exit_ipv4.is_some() {
                            latency_v4
                        } else if exit_ipv6.is_some() {
                            latency_v6
                        } else {
                            latency_ms
                        };
                        if let (Some(v4), Some(v6)) = (exit_ipv4, exit_ipv6) {
                            ProxyTestResult {
                                location: ProxyLocationDetection::NotRequested,
                                success: true,
                                latency_ms,
                                exit_ip: Some(IpAddr::V4(v4)),
                                exit_ipv4: Some(v4),
                                exit_ipv6: Some(v6),
                                message: "连接成功（双栈可用）".to_owned(),
                            }
                        } else if let Some(v4) = exit_ipv4 {
                            ProxyTestResult {
                                location: ProxyLocationDetection::NotRequested,
                                success: true,
                                latency_ms,
                                exit_ip: Some(IpAddr::V4(v4)),
                                exit_ipv4: Some(v4),
                                exit_ipv6: None,
                                message: "连接成功（仅 IPv4）".to_owned(),
                            }
                        } else if let Some(v6) = exit_ipv6 {
                            ProxyTestResult {
                                location: ProxyLocationDetection::NotRequested,
                                success: true,
                                latency_ms,
                                exit_ip: Some(IpAddr::V6(v6)),
                                exit_ipv4: None,
                                exit_ipv6: Some(v6),
                                message: "连接成功（仅 IPv6）".to_owned(),
                            }
                        } else {
                            ProxyTestResult {
                                location: ProxyLocationDetection::NotRequested,
                                success: false,
                                latency_ms,
                                exit_ip: None,
                                exit_ipv4: None,
                                exit_ipv6: None,
                                message: ipv4
                                    .err()
                                    .or(ipv6.err())
                                    .unwrap_or("代理连接失败")
                                    .to_owned(),
                            }
                        }
                    }
                    Err(_) => ProxyTestResult {
                        location: ProxyLocationDetection::NotRequested,
                        success: false,
                        latency_ms,
                        exit_ip: None,
                        exit_ipv4: None,
                        exit_ipv6: None,
                        message: "代理连接超时".to_owned(),
                    },
                }
            }
        }
    }
}

impl HttpProxyProbe {
    #[must_use]
    pub fn with_location_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.location_endpoint = endpoint.into();
        self
    }

    async fn location_for_ip(
        &self,
        proxy: ProbeRoute<'_>,
        ip: IpAddr,
    ) -> Result<RequestLocation, &'static str> {
        let builder = probe_client(proxy)?
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none());
        let client = (self.build_client)(builder)?;
        // Query the measured IP, not a second "my IP" lookup on a rotating proxy.
        let url = format!("{}/{ip}", self.location_endpoint.trim_end_matches('/'));
        let mut response = client
            .get(url)
            .query(&[("fields", "ip,success,country_code,region,city,timezone.id")])
            .send()
            .await
            .map_err(|_| "位置查询失败，请手动重试")?;
        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err("位置查询服务限流，请稍后手动重试");
        }
        if !response.status().is_success() {
            return Err("位置查询服务返回错误状态");
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "位置查询响应读取失败")?
        {
            if body.len() + chunk.len() > 8192 {
                return Err("位置查询响应过大");
            }
            body.extend_from_slice(&chunk);
        }
        #[derive(Deserialize)]
        struct Timezone {
            id: String,
        }
        #[derive(Deserialize)]
        struct Response {
            success: bool,
            ip: Option<IpAddr>,
            country_code: Option<String>,
            region: Option<String>,
            city: Option<String>,
            timezone: Option<Timezone>,
        }
        let result: Response = serde_json::from_slice(&body).map_err(|_| "位置查询响应不合法")?;
        if !result.success || result.ip != Some(ip) {
            return Err("位置查询未返回对应出口的信息");
        }
        let incomplete = "出口地区或 IANA 时区信息不完整";
        let location = RequestLocation {
            country: result
                .country_code
                .ok_or(incomplete)?
                .trim()
                .to_ascii_uppercase(),
            region: result.region.ok_or(incomplete)?.trim().to_owned(),
            city: result.city.ok_or(incomplete)?.trim().to_owned(),
            timezone: result
                .timezone
                .ok_or(incomplete)?
                .id
                .parse()
                .map_err(|_| incomplete)?,
        };
        if !location.validate() {
            return Err(incomplete);
        }
        Ok(location)
    }

    async fn detect_location(
        &self,
        proxy: ProbeRoute<'_>,
        result: &ProxyTestResult,
    ) -> ProxyLocationDetection {
        let lookup = async |ip: Option<IpAddr>| match ip {
            Some(ip) => self.location_for_ip(proxy, ip).await.map(Some),
            None => Ok(None),
        };
        let (v4, v6) = tokio::join!(
            lookup(result.exit_ipv4.map(IpAddr::V4)),
            lookup(result.exit_ipv6.map(IpAddr::V6))
        );
        match (v4, v6) {
            (Ok(Some(v4)), Ok(Some(v6))) if v4.timezone != v6.timezone => {
                ProxyLocationDetection::Conflict
            }
            (Ok(Some(location)), Ok(_)) | (Ok(None), Ok(Some(location))) => {
                ProxyLocationDetection::Detected { location }
            }
            (Err(message), _) | (_, Err(message)) => ProxyLocationDetection::Failed {
                message: message.to_owned(),
            },
            (Ok(None), Ok(None)) => ProxyLocationDetection::Failed {
                message: "未获取到出口 IP".to_owned(),
            },
        }
    }
}

#[async_trait]
impl ProxyProbe for HttpProxyProbe {
    async fn test_target(
        &self,
        proxy: &gateway_core::account::OutboundProxy,
        endpoint: &str,
    ) -> TargetProbeResult {
        let started = Instant::now();
        let response = self.request(ProbeRoute::Proxy(proxy), endpoint).await;
        // 耗时截至收到响应头，可选的 trace 正文不影响站点状态与延迟
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = match response {
            Ok(response) => {
                let status = response.status();
                let exit_ip = if status.is_success() && response.url().path() == "/cdn-cgi/trace" {
                    read_probe_body(response).await.ok().and_then(|body| {
                        std::str::from_utf8(&body)
                            .ok()?
                            .lines()
                            .find_map(|line| line.strip_prefix("ip="))?
                            .parse()
                            .ok()
                    })
                } else {
                    None
                };
                TargetProbeOutcome::Http {
                    status: status.as_u16(),
                    exit_ip,
                }
            }
            Err(message) => TargetProbeOutcome::Failed {
                message: message.to_owned(),
            },
        };
        TargetProbeResult {
            latency_ms,
            outcome,
        }
    }

    async fn test(&self, proxy: ProbeRoute<'_>, detect_location: bool) -> ProxyTestResult {
        self.probe(proxy, detect_location).await
    }

    async fn test_direct(&self) -> Option<ProxyTestResult> {
        Some(self.probe(ProbeRoute::Direct, true).await)
    }
}

impl HttpProxyProbe {
    async fn probe(&self, proxy: ProbeRoute<'_>, detect_location: bool) -> ProxyTestResult {
        let mut result = self.test_connection(proxy).await;
        if detect_location {
            result.location = if result.success {
                tokio::time::timeout(Duration::from_secs(7), self.detect_location(proxy, &result))
                    .await
                    .unwrap_or_else(|_| ProxyLocationDetection::Failed {
                        message: "位置查询超时，请手动重试".to_owned(),
                    })
            } else {
                ProxyLocationDetection::Failed {
                    message: "未获取到出口 IP，时区未更新".to_owned(),
                }
            };
        }
        result
    }
}
