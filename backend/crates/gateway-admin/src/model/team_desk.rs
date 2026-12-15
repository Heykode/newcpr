//! 管理员团队分页查询与显式操作；收件配置为私有资料，不返回验证码。
use super::AdminError;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DeskRequest {
    SaveMailbox {
        mailbox: String,
        revision: u64,
        settings: Option<super::team_mail::Mailbox>,
    },
    StartMailSync {
        mailboxes: Vec<String>,
        #[serde(default)]
        older: bool,
    },
    MailSync,
    StopMailSync {
        id: String,
    },
    RecoveryTasks {
        id: Option<String>,
        workspace_id: Option<String>,
        offset: u32,
        active: bool,
    },
    RecoveryEvents {
        id: String,
        task_id: String,
        offset: u32,
    },
    RecoverySettings {
        id: String,
    },
    SaveRecoverySettings {
        id: String,
        revision: u64,
        settings: super::seat_recovery::RecoverySettings,
    },
    StartRecovery {
        id: String,
        revision: u64,
        workspace_id: String,
        member_ids: Vec<String>,
        settings: super::seat_recovery::RecoverySettings,
        confirm: String,
    },
    ControlRecovery {
        id: String,
        revision: u64,
        task_id: String,
        operation: super::seat_recovery::RecoveryControl,
    },
    ControlRecoveries {
        id: String,
        revision: u64,
        task_ids: Vec<String>,
        operation: super::seat_recovery::RecoveryControl,
    },
    Archive {
        id: String,
        before: Option<String>,
        search: Option<String>,
    },
    Reports {
        id: String,
    },
    ReportIndex,
    Visits {
        id: String,
        workspace_id: String,
        search: String,
        offset: u32,
    },
    Groups,
    SetGroup {
        revisions: std::collections::BTreeMap<String, u64>,
        name: String,
    },
    Numbers,
    RegisterNumber {
        number: String,
        entry_id: Option<String>,
    },
    UpdateNumber {
        id: String,
        revision: u64,
        operation: NumberOperation,
    },
    NumberHistory {
        id: String,
        offset: u32,
    },
    Recoveries {
        id: String,
        workspace_id: String,
        offset: u32,
        active: bool,
    },
    ActiveReviews,
    ReviewSeat {
        id: String,
        workspace_id: String,
        member_id: String,
        checked_at: chrono::DateTime<chrono::Utc>,
    },
    ControlReview {
        id: String,
        revision: u64,
        operation: ReviewOperation,
    },
    Mailboxes,
    FetchMail {
        mailbox: String,
        #[serde(default)]
        older: bool,
    },
    Inbox {
        mailbox: Option<String>,
        category: Option<String>,
        search: String,
        offset: u32,
        #[serde(default)]
        unread: bool,
    },
    ReadMail {
        id: String,
    },
    DeleteMail {
        ids: Vec<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NumberOperation {
    Bind { entry: String },
    Unbind,
    Pending,
    Verified,
    Failed,
    Disabled,
    Delete,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOperation {
    Pause,
    Resume,
    Recheck,
    Confirm,
    Cancel,
}

impl DeskRequest {
    pub fn validate(&self) -> Result<(), AdminError> {
        let valid = match self {
            Self::SaveMailbox {
                mailbox, settings, ..
            } => {
                if let Some(settings) = settings {
                    settings.validate()?;
                }
                !mailbox.is_empty()
                    && mailbox.len() <= 254
                    && mailbox.contains('@')
                    && !mailbox.chars().any(char::is_control)
            }
            Self::StartMailSync { mailboxes, .. } => (1..=500).contains(&mailboxes.len()),
            Self::SaveRecoverySettings { settings, .. } => {
                settings.validate()?;
                true
            }
            Self::ControlRecoveries { task_ids, .. } => {
                (1..=1000).contains(&task_ids.len())
                    && task_ids
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == task_ids.len()
            }
            Self::StartRecovery {
                member_ids,
                settings,
                ..
            } => {
                settings.validate()?;
                (1..=1000).contains(&member_ids.len())
            }
            Self::SetGroup { revisions, name } => {
                (1..=500).contains(&revisions.len())
                    && name.chars().count() <= 64
                    && !name.chars().any(char::is_control)
            }
            Self::RegisterNumber { number, .. } => number.strip_prefix('+').is_some_and(|digits| {
                (7..=15).contains(&digits.len())
                    && !digits.starts_with('0')
                    && digits.bytes().all(|d| d.is_ascii_digit())
            }),
            Self::DeleteMail { ids } => (1..=100).contains(&ids.len()),
            Self::Visits { search, .. }
            | Self::Inbox { search, .. }
            | Self::Archive {
                search: Some(search),
                ..
            } => search.len() <= 256,
            Self::FetchMail { mailbox, .. } => !mailbox.is_empty() && mailbox.len() <= 254,
            _ => true,
        };
        if valid {
            Ok(())
        } else {
            Err(AdminError::invalid(
                "请检查选择范围、搜索条件或国际电话号码",
            ))
        }
    }
}
