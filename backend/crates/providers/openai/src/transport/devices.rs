//! Desktop 登录设备接口的固定路径、请求身份与有界响应

use std::time::Duration;

use super::{CodexBackendClient, CodexRequestContext, client::read_capped_response_body};
use reqwest::{Method, StatusCode};

pub(crate) enum DeviceRequest<'a> {
    List,
    Revoke(&'a str),
    All,
}

pub(crate) struct DeviceResponse {
    pub status: StatusCode,
    pub body: String,
}

impl CodexBackendClient {
    pub(crate) async fn device_request(
        &self,
        context: CodexRequestContext<'_>,
        operation: DeviceRequest<'_>,
    ) -> Result<DeviceResponse, ()> {
        // Desktop 26.1218.51550 的 Security → CodexRequest → host HTTP fetch
        // Attach-Auth 是 IPC 指令，不是上游头，账号认证直接由 Provider 附加
        let profile = self.profile.snapshot();
        let headers = self
            .account_request_headers(&profile, super::headers::AccountEndpoint::Devices, context)
            .map_err(|_| ())?;
        let (method, resource, body) = match operation {
            DeviceRequest::List => (Method::GET, "sessions", None),
            DeviceRequest::Revoke(session) => (
                Method::POST,
                "sessions/revoke",
                Some(serde_json::json!({"session_id": session})),
            ),
            DeviceRequest::All => (Method::POST, "logout_all", None),
        };
        let url = {
            let mut url = reqwest::Url::parse(&self.base_url).map_err(|_| ())?;
            let prefix = url.path().trim_end_matches('/');
            let path = if prefix.ends_with("/backend-api") {
                format!("{prefix}/accounts/{resource}")
            } else {
                format!("/backend-api/accounts/{resource}")
            };
            url.set_path(&path);
            url.set_query(None);
            url.set_fragment(None);
            url
        };
        // 不自动刷新令牌或重放登出，全部操作使用同一凭据快照
        tokio::time::timeout(Duration::from_secs(30), async {
            let response = self
                .send_profiled_http(&profile, true, false, |client| {
                    let request = client.request(method, url).headers(headers);
                    match &body {
                        Some(body) => request.json(body),
                        None => request,
                    }
                })
                .await
                .map_err(|_| ())?;
            let status = response.status();
            let json_response = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| {
                    value
                        .split(';')
                        .next()
                        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
                });
            let body = read_capped_response_body(response, 1024 * 1024)
                .await
                .map_err(|_| ())?;
            if body.limit_exceeded() {
                return Err(());
            }
            let body = body.into_string();
            if status.is_success()
                && !body.trim().is_empty()
                && (!json_response || serde_json::from_str::<serde_json::Value>(&body).is_err())
            {
                return Err(());
            }
            Ok(DeviceResponse { status, body })
        })
        .await
        .map_err(|_| ())?
    }
}
