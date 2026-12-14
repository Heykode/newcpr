//! Responses 连接偏好，OAuth 与 SIWC 默认优先 WebSocket

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesTransport {
    #[default]
    Http,
    PreferWebsocket,
}

impl ResponsesTransport {
    pub(crate) const fn oauth_default() -> Self {
        Self::PreferWebsocket
    }

    pub(super) fn is_oauth_default(&self) -> bool {
        *self == Self::oauth_default()
    }
}
