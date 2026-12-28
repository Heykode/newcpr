//! 仅存于运行进程的邮箱验证交互，不持久化验证码或登录会话。

use super::AdminError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailInputState {
    Waiting,
    Verifying,
    Resending,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailInputNotice {
    Required,
    Incorrect,
    Resent,
    ResendLimited,
    MailboxUnavailable,
    MailboxTimeout,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmailInputView {
    pub challenge_id: String,
    pub expires_at: DateTime<Utc>,
    pub state: EmailInputState,
    pub notice: EmailInputNotice,
    pub automatic: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailInputAction {
    EmailOtp,
    ResendEmail,
    Cancel,
}

// Deliberately no Debug: input travels only through the authenticated API and stdin.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmailInput {
    pub challenge_id: String,
    pub action: EmailInputAction,
    pub code: Option<String>,
}

#[derive(Default)]
pub struct EmailInputRegistry {
    sessions: Mutex<BTreeMap<String, Slot>>,
}

struct Slot {
    generation: uuid::Uuid,
    view: Option<EmailInputView>,
    sender: mpsc::Sender<EmailInput>,
}

#[derive(Clone)]
pub struct EmailInputContext {
    pub registry: Arc<EmailInputRegistry>,
    pub entry_id: String,
}

pub struct EmailInputSession {
    context: EmailInputContext,
    generation: uuid::Uuid,
    receiver: mpsc::Receiver<EmailInput>,
}

impl EmailInputRegistry {
    pub fn views(&self) -> BTreeMap<String, EmailInputView> {
        self.sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter_map(|(id, slot)| {
                slot.view
                    .as_ref()
                    .filter(|view| view.expires_at > Utc::now())
                    .map(|view| (id.clone(), view.clone()))
            })
            .collect()
    }

    pub fn submit(&self, id: &str, mut input: EmailInput) -> Result<(), AdminError> {
        match input.action {
            EmailInputAction::EmailOtp => {
                let code = input.code.as_deref().unwrap_or_default().trim();
                if code.len() != 6 || !code.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(AdminError::invalid("请输入 6 位邮箱验证码"));
                }
                input.code = Some(code.to_owned());
            }
            _ if input.code.is_some() => return Err(AdminError::invalid("该操作不接受验证码")),
            _ => {}
        }
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let slot = sessions
            .get_mut(id)
            .ok_or_else(|| AdminError::conflict("登录任务已结束，请刷新"))?;
        let view = slot
            .view
            .as_mut()
            .filter(|view| {
                view.challenge_id == input.challenge_id
                    && view.state == EmailInputState::Waiting
                    && view.expires_at > Utc::now()
            })
            .ok_or_else(|| AdminError::conflict("邮箱验证步骤已变化，请刷新后重试"))?;
        let state = match input.action {
            EmailInputAction::ResendEmail => EmailInputState::Resending,
            _ => EmailInputState::Verifying,
        };
        slot.sender
            .try_send(input)
            .map_err(|_| AdminError::conflict("验证操作已提交或任务已结束"))?;
        view.state = state;
        Ok(())
    }
}

impl EmailInputContext {
    pub fn start(&self) -> Result<EmailInputSession, AdminError> {
        let mut sessions = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if sessions.contains_key(&self.entry_id) {
            return Err(AdminError::conflict("账号已有登录任务"));
        }
        let generation = uuid::Uuid::new_v4();
        let (sender, receiver) = mpsc::channel(1);
        sessions.insert(
            self.entry_id.clone(),
            Slot {
                generation,
                view: None,
                sender,
            },
        );
        Ok(EmailInputSession {
            context: self.clone(),
            generation,
            receiver,
        })
    }
}

impl EmailInputSession {
    pub fn update(&self, view: Option<EmailInputView>) {
        let mut sessions = self
            .context
            .registry
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(slot) = sessions.get_mut(&self.context.entry_id)
            && slot.generation == self.generation
        {
            slot.view = view;
        }
    }

    pub async fn receive(&mut self) -> Option<EmailInput> {
        self.receiver.recv().await
    }
}

impl Drop for EmailInputSession {
    fn drop(&mut self) {
        let mut sessions = self
            .context
            .registry
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if sessions
            .get(&self.context.entry_id)
            .is_some_and(|slot| slot.generation == self.generation)
        {
            sessions.remove(&self.context.entry_id);
        }
    }
}
