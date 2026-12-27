//! Native privacy policy contracts.

mod openai;
mod websocket;
pub use openai::{OpenAiCorrelationScope, OpenAiRequestSettings};
pub use websocket::OpenAiWebSocketPoolSettings;
pub mod privacy;
pub mod prompt_rewrite;

/// Provider 明确支持的过载等待超限处理方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverloadWaitAction {
    ReturnError,
    SwitchAccount,
    RetrySameAccount,
}

impl OverloadWaitAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReturnError => "return_error",
            Self::SwitchAccount => "switch_account",
            Self::RetrySameAccount => "retry_same_account",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "return_error" => Some(Self::ReturnError),
            "switch_account" => Some(Self::SwitchAccount),
            "retry_same_account" => Some(Self::RetrySameAccount),
            _ => None,
        }
    }
}
