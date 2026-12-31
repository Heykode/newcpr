//! Codex 头部规则在公共 HTTP 传输边界上保留本地下游身份隔离。
pub(crate) const INSTALLATION_ID_HEADER: &str = "x-codex-installation-id";

pub const MODELS_ETAG_HEADER: &str = "x-models-etag";
pub const MODEL_ETAG_HEADER: &str = "x-model-etag";

#[must_use]
pub fn is_model_refresh_header(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case(MODELS_ETAG_HEADER) || name.eq_ignore_ascii_case(MODEL_ETAG_HEADER)
}

/// 下游的托管认证标记、账号与设备完整性信息只属于客户端这一侧
pub(crate) fn is_private_request_header(name: &str) -> bool {
    matches!(
        name,
        "x-openai-actor-authorization"
            | "chatgpt-account-id"
            | "chatgpt-project-id"
            | "openai-organization"
            | "openai-project"
            | "x-oai-attestation"
            | "x-oai-is"
            | "x-oai-is-update"
    )
}

pub use crate::http::parse_retry_after_seconds;

/// 本地反代元数据与调度提示不作为上游业务扩展头。
#[must_use]
pub fn is_transport_managed_request_header(name: &str) -> bool {
    crate::http::is_transport_managed_request_header(name)
        || name.starts_with("cf-")
        || name.starts_with("x-forwarded-")
        || super::is_openai_scheduling_session_hint_header(name)
        || matches!(
            name,
            "forwarded" | "via" | "cdn-loop" | "x-real-ip" | "true-client-ip"
        )
}

/// 账号与安装身份不能随上游响应下发给客户端
#[must_use]
pub fn is_private_response_header(name: &str) -> bool {
    let name = name.trim();
    [
        "chatgpt-account-id",
        "chatgpt-organization-id",
        "chatgpt-org-id",
        "chatgpt-project-id",
        "openai-organization",
        "openai-project",
        "x-openai-organization",
        "x-openai-project",
        INSTALLATION_ID_HEADER,
        "x-codex-turn-metadata",
    ]
    .iter()
    .any(|private| name.eq_ignore_ascii_case(private))
}
