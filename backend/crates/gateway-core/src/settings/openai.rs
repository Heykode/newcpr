//! OpenAI 请求的国家、路由头与 OAuth 审核模型设置

use crate::account::OpenAiRequestCountry;

/// 只控制出站关联标识与缓存键，不改变设备身份、调度或原生续接归属。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiCorrelationScope {
    #[default]
    ClientAccount,
    ClientKey,
}

/// OpenAI 请求策略与覆盖值，独立于客户端身份和并发调度
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenAiRequestSettings {
    pub request_country: OpenAiRequestCountry,
    pub correlation_scope: OpenAiCorrelationScope,
    pub oauth_guardian_review_model: bool,
    pub residency: Option<String>,
    pub account_routing_override: Option<String>,
}

impl OpenAiRequestSettings {
    pub fn validate(&self) -> Result<(), &'static str> {
        self.request_country
            .validate()
            .map_err(|_| "openai_request_settings.request_country")?;
        for (field, value) in [
            (
                "openai_request_settings.residency",
                self.residency.as_deref(),
            ),
            (
                "openai_request_settings.account_routing_override",
                self.account_routing_override.as_deref(),
            ),
        ] {
            let Some(value) = value else { continue };
            // WebSocket 握手也通过字符串构造头，提前拒绝无法在两种传输间一致发送的值
            if !http::HeaderValue::from_str(value).is_ok_and(|header| header.to_str().is_ok()) {
                return Err(field);
            }
        }
        Ok(())
    }
}

impl Default for OpenAiRequestSettings {
    fn default() -> Self {
        Self {
            request_country: Default::default(),
            correlation_scope: Default::default(),
            oauth_guardian_review_model: true,
            residency: None,
            account_routing_override: None,
        }
    }
}
