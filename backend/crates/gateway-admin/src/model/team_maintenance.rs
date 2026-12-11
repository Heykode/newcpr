//! Team administration shares the relogin library. No extra credential store.
use super::{MutationContext, relogin::ReloginEnrollment};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamAction {
    Refresh,
    Invite,
    RequestJoin,
    Kick,
    Leave,
    MergePersonal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamStep {
    Inspect,
    Invite,
    RequestJoin,
    Approve,
    Accept,
    Verify,
    Drain,
    Remove,
    VerifyAbsent,
    MergePersonal,
    VerifyMergePersonal,
    Authorize,
    Push,
    ApplyQuality,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamTaskStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Uncertain,
    Cancelled,
}
impl TeamTaskStatus {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamMember {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub seat_type: String,
    pub active: bool,
    pub reclaimable_seat_type: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamInvitation {
    pub id: String,
    pub email: String,
    pub status: String,
    pub seat_type: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamSeat {
    pub seat_type: String,
    pub paid: Option<u64>,
    pub held: Option<u64>,
    pub available: Option<u64>,
    pub used: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamSnapshot {
    pub workspace_id: String,
    pub name: String,
    pub plan_type: Option<String>,
    pub checked_at: DateTime<Utc>,
    pub members: Vec<TeamMember>,
    pub invitations: Vec<TeamInvitation>,
    pub seats: Vec<TeamSeat>,
    pub seats_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamItem {
    #[serde(default)]
    pub drain_targets: Vec<super::relogin::ReloginTarget>,
    pub source_workspace_id: Option<String>,
    pub entry_id: Option<String>,
    pub revision: Option<u64>,
    pub email: String,
    pub member_id: Option<String>,
    pub step: TeamStep,
    pub status: TeamTaskStatus,
    pub message: String,
    pub pool_account_id: Option<String>,
    pub updated_at: DateTime<Utc>,
}

// Contains private administrator context; never return this storage type from an API.
#[derive(Clone, Serialize, Deserialize)]
pub struct TeamBatch {
    pub id: String,
    pub action: TeamAction,
    pub workspace_id: String,
    pub seat_type: String,
    pub status: TeamTaskStatus,
    pub items: Vec<TeamItem>,
    pub enrollment: Option<ReloginEnrollment>,
    pub context: MutationContext,
    pub created_at: DateTime<Utc>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamItemView {
    pub entry_id: Option<String>,
    pub email: String,
    pub step: TeamStep,
    pub status: TeamTaskStatus,
    pub message: String,
    pub pool_account_id: Option<String>,
    pub protected_accounts: usize,
    pub updated_at: DateTime<Utc>,
}
impl From<&TeamItem> for TeamItemView {
    fn from(value: &TeamItem) -> Self {
        Self {
            entry_id: value.entry_id.clone(),
            email: value.email.clone(),
            step: value.step,
            status: value.status,
            message: value.message.clone(),
            pool_account_id: value.pool_account_id.clone(),
            protected_accounts: value.drain_targets.len(),
            updated_at: value.updated_at,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamBatchView {
    pub id: String,
    pub action: TeamAction,
    pub workspace_id: String,
    pub seat_type: String,
    pub status: TeamTaskStatus,
    pub items: Vec<TeamItemView>,
    pub enroll: bool,
    pub created_at: DateTime<Utc>,
}
impl From<&TeamBatch> for TeamBatchView {
    fn from(value: &TeamBatch) -> Self {
        Self {
            id: value.id.clone(),
            action: value.action,
            workspace_id: value.workspace_id.clone(),
            seat_type: value.seat_type.clone(),
            status: value.status,
            items: value.items.iter().map(TeamItemView::from).collect(),
            enroll: value.enrollment.is_some(),
            created_at: value.created_at,
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TeamState {
    #[serde(default)]
    pub holds: Vec<TeamHold>,
    pub mother: bool,
    pub snapshot: Option<TeamSnapshot>,
    pub batch: Option<TeamBatch>,
    pub history: Vec<TeamBatchView>,
}
impl TeamState {
    pub fn busy(&self) -> bool {
        self.batch.as_ref().is_some_and(|b| b.status.active())
    }
    pub fn view(&self, detail: bool) -> TeamView {
        TeamView {
            holds: if detail {
                self.holds.iter().map(TeamHoldView::from).collect()
            } else {
                Vec::new()
            },
            mother: self.mother,
            snapshot: detail.then(|| self.snapshot.clone()).flatten(),
            batch: self.batch.as_ref().map(|b| {
                if detail {
                    TeamBatchView::from(b)
                } else {
                    TeamBatchView {
                        id: b.id.clone(),
                        action: b.action,
                        workspace_id: b.workspace_id.clone(),
                        seat_type: b.seat_type.clone(),
                        status: b.status,
                        items: Vec::new(),
                        enroll: b.enrollment.is_some(),
                        created_at: b.created_at,
                    }
                }
            }),
            history: if detail {
                self.history.clone()
            } else {
                Vec::new()
            },
        }
    }
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamView {
    pub holds: Vec<TeamHoldView>,
    pub mother: bool,
    pub snapshot: Option<TeamSnapshot>,
    pub batch: Option<TeamBatchView>,
    pub history: Vec<TeamBatchView>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamTarget {
    pub source_workspace_id: Option<String>,
    pub entry_id: Option<String>,
    pub revision: Option<u64>,
    pub member_id: Option<String>,
    pub email: Option<String>,
}
pub struct TeamCommand {
    pub id: String,
    pub revision: u64,
    pub action: TeamAction,
    pub workspace_id: String,
    pub seat_type: String,
    pub targets: Vec<TeamTarget>,
    pub enrollment: Option<ReloginEnrollment>,
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamOperation {
    Snapshot,
    Inspect,
    Invite,
    RequestJoin,
    Approve,
    Accept,
    Remove,
    Leave,
    MergePersonal,
    VerifyMergePersonal,
}
pub struct TeamRequest {
    pub source_workspace_id: Option<String>,
    pub login: super::relogin::ReloginRequest,
    pub operation: TeamOperation,
    pub workspace_id: String,
    pub email: Option<String>,
    pub member_id: Option<String>,
    pub seat_type: String,
}
pub struct TeamOutcome {
    pub snapshot: Option<TeamSnapshot>,
    pub member: Option<TeamMember>,
    pub invited: bool,
    pub requested: bool,
    pub session: Option<super::relogin_maintenance::WebSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamHold {
    pub owner: String,
    pub target: super::relogin::ReloginTarget,
    pub email: String,
    pub member_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamHoldView {
    pub account_id: String,
    pub workspace_id: String,
    pub email: String,
}
impl From<&TeamHold> for TeamHoldView {
    fn from(hold: &TeamHold) -> Self {
        Self {
            account_id: hold.target.account_id.clone(),
            workspace_id: hold.target.workspace_id.clone(),
            email: hold.email.clone(),
        }
    }
}
