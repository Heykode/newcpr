//! 临停恢复的持久意图与进度，不包含凭据，也不修改业务账号池。
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryJoin {
    #[default]
    MotherInvite,
    ChildRequest,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryRemove {
    #[default]
    MotherKick,
    ChildLeave,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoverySettings {
    pub join_method: RecoveryJoin,
    pub remove_method: RecoveryRemove,
    pub dwell_minutes: u32,
    pub operation_interval_seconds: u32,
    pub next_interval_seconds: u32,
    pub concurrency: u32,
}
impl Default for RecoverySettings {
    fn default() -> Self {
        Self {
            join_method: RecoveryJoin::default(),
            remove_method: RecoveryRemove::default(),
            dwell_minutes: 5,
            operation_interval_seconds: 10,
            next_interval_seconds: 10,
            concurrency: 2,
        }
    }
}
impl RecoverySettings {
    pub fn validate(&self) -> Result<(), super::AdminError> {
        if self.dwell_minutes > 10080
            || self.operation_interval_seconds > 3600
            || self.next_interval_seconds > 3600
            || self.concurrency == 0
        {
            return Err(super::AdminError::invalid(
                "停留应为 0–10080 分钟，间隔为 0–3600 秒，并发须为正整数",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStep {
    Prepare,
    PrepareExit,
    PrepareManualExit,
    Inspect,
    Join,
    Confirm,
    VerifyJoin,
    Dwell,
    Switch,
    Remove,
    VerifyRelease,
    Cooldown,
    ManualRemove,
    ManualCooldown,
    Done,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RecoveryPreparation {
    pub mother_id: String,
    pub task_id: String,
    pub result: Option<Result<(), String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStatus {
    Queued,
    Running,
    Waiting,
    Paused,
    Failed,
    Succeeded,
    Cancelled,
    ManualDone,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryEvent {
    pub at: DateTime<Utc>,
    pub step: RecoveryStep,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryTask {
    pub id: String,
    pub workspace_id: String,
    pub entry_id: String,
    pub email: String,
    pub member_id: String,
    pub settings: RecoverySettings,
    pub step: RecoveryStep,
    pub status: RecoveryStatus,
    pub message: String,
    pub next_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub joined_at: Option<DateTime<Utc>>,
    pub due_at: Option<DateTime<Utc>>,
    pub lane: bool,
    #[serde(default)]
    pub entry_lane: bool,
    #[serde(default)]
    pub entry_ready_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub exit_prepared: bool,
    pub join_sent: bool,
    pub confirm_sent: bool,
    pub switch_sent: bool,
    pub remove_sent: bool,
    pub retry_mutation: bool,
    pub flow_id: String,
    pub mutation_id: String,
    pub initial_available: Option<u64>,
    #[serde(default)]
    pub checks: u32,
    #[serde(default)]
    pub mutation_started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub manual_remove: Option<RecoveryRemove>,
    #[serde(default)]
    pub manual_remove_sent: bool,
    pub events: Vec<RecoveryEvent>,
}
impl RecoveryTask {
    pub fn write_pending(&self) -> bool {
        match self.step {
            RecoveryStep::Join => self.join_sent,
            RecoveryStep::Confirm | RecoveryStep::VerifyJoin => self.confirm_sent || self.join_sent,
            RecoveryStep::Switch => self.switch_sent,
            RecoveryStep::Remove | RecoveryStep::VerifyRelease => self.remove_sent,
            RecoveryStep::ManualRemove => self.manual_remove_sent,
            _ => false,
        }
    }
    pub fn preparing(&self) -> bool {
        matches!(
            self.step,
            RecoveryStep::Prepare | RecoveryStep::PrepareExit | RecoveryStep::PrepareManualExit
        )
    }
    pub fn unfinished(&self) -> bool {
        !matches!(
            self.status,
            RecoveryStatus::Succeeded | RecoveryStatus::Cancelled | RecoveryStatus::ManualDone
        )
    }
    pub fn runnable(&self, now: DateTime<Utc>) -> bool {
        matches!(
            self.status,
            RecoveryStatus::Queued | RecoveryStatus::Waiting
        ) && self.next_at <= now
    }
    pub fn entering(&self) -> bool {
        matches!(
            self.step,
            RecoveryStep::Inspect
                | RecoveryStep::Join
                | RecoveryStep::Confirm
                | RecoveryStep::VerifyJoin
        )
    }
    pub fn owns_entry(&self) -> bool {
        self.unfinished()
            && (self.entry_lane || (self.entering() && (self.join_sent || self.confirm_sent)))
    }
    pub fn record(&mut self, message: &str) {
        if self.message == message {
            return;
        }
        self.message = message.to_owned();
        if self.events.len() >= 100 {
            self.events.remove(0);
        }
        self.events.push(RecoveryEvent {
            at: Utc::now(),
            step: self.step,
            message: message.to_owned(),
        });
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecoveryState {
    pub settings: RecoverySettings,
    pub tasks: Vec<RecoveryTask>,
}
impl RecoveryState {
    pub fn running(&self) -> bool {
        self.tasks
            .iter()
            .any(|t| t.status == RecoveryStatus::Running)
    }
    pub fn pending(&self) -> bool {
        self.tasks.iter().any(RecoveryTask::unfinished)
    }
    pub fn allows(&self, task: &RecoveryTask, now: DateTime<Utc>) -> bool {
        let same_workspace =
            |other: &&RecoveryTask| other.workspace_id == task.workspace_id && other.id != task.id;
        if task.entering() {
            !self
                .tasks
                .iter()
                .filter(same_workspace)
                .any(RecoveryTask::owns_entry)
                && !self
                    .tasks
                    .iter()
                    .filter(same_workspace)
                    .any(|t| t.entry_ready_at.is_some_and(|at| at > now))
        } else if task.lane || task.step == RecoveryStep::Switch {
            !self
                .tasks
                .iter()
                .filter(same_workspace)
                .any(|t| t.unfinished() && t.lane)
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryControl {
    Pause,
    Resume,
    Retry,
    Cancel,
    MotherKick,
    ChildLeave,
    Delete,
}
