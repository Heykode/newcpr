//! 自有邮箱配置仅保存在私有存储，通过标准输入交付登录进程。
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Mailbox {
    Imap(ImapMailbox),
    Pickup(PickupMailbox),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImapMailbox {
    pub host: String,
    pub user: String,
    pub password: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickupMailbox {
    pub pickup_url: String,
}

impl Mailbox {
    pub fn validate(&self) -> Result<(), super::AdminError> {
        let valid =
            |s: &str| !s.trim().is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control);
        let ok = match self {
            Self::Imap(v) => valid(&v.host) && valid(&v.user) && valid(&v.password),
            Self::Pickup(v) => {
                valid(&v.pickup_url)
                    && url::Url::parse(&v.pickup_url).is_ok_and(|u| {
                        matches!(u.scheme(), "http" | "https")
                            && u.host_str().is_some()
                            && u.username().is_empty()
                            && u.password().is_none()
                    })
            }
        };
        if ok {
            Ok(())
        } else {
            Err(super::AdminError::invalid("收件配置不合法"))
        }
    }
}
