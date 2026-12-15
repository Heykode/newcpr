//! Team administration shares the relogin library. No extra credential store.
use super::{MutationContext, relogin::ReloginEnrollment};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamAction {
    Refresh,
    ScanSeats,
    Invite,
    RequestJoin,
    Kick,
    Leave,
    MergePersonal,
    WorkspaceMerge,
    AutoMerge,
    AutoMergeRemove,
}

impl TeamAction {
    pub fn reads_directory(self) -> bool {
        matches!(self, Self::Refresh | Self::ScanSeats)
    }

    pub fn automatic_merge(self) -> bool {
        matches!(self, Self::AutoMerge | Self::AutoMergeRemove)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct TeamTiming {
    pub interval_seconds: u8,
    pub retry_count: u8,
    pub retry_seconds: u8,
    pub stop_on_failure: bool,
    pub after_invite: Option<u8>,
    pub after_accept: Option<u8>,
    pub after_merge: Option<u8>,
}

impl Default for TeamTiming {
    fn default() -> Self {
        Self {
            interval_seconds: 10,
            retry_count: 2,
            retry_seconds: 3,
            stop_on_failure: false,
            after_invite: None,
            after_accept: None,
            after_merge: None,
        }
    }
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
    Remove,
    VerifyAbsent,
    MergePersonal,
    VerifyMergePersonal,
    AwaitRemoval,
    InspectRemoval,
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
    Waiting,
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
    #[serde(default)]
    pub joined_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub deactivated_at: Option<DateTime<Utc>>,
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
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    pub checked_at: DateTime<Utc>,
    pub members: Vec<TeamMember>,
    #[serde(default)]
    pub held_members: Option<Vec<TeamMember>>,
    #[serde(default)]
    pub members_unavailable: bool,
    #[serde(default)]
    pub invitations_unavailable: bool,
    pub invitations: Vec<TeamInvitation>,
    pub seats: Vec<TeamSeat>,
    pub seats_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamEvent {
    pub step: TeamStep,
    pub status: TeamTaskStatus,
    pub at: DateTime<Utc>,
    pub elapsed_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamItem {
    #[serde(default)]
    pub events: Vec<TeamEvent>,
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
    #[serde(default)]
    pub timing: TeamTiming,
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
    #[serde(default)]
    pub events: Vec<TeamEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_workspace_id: Option<String>,
    pub entry_id: Option<String>,
    pub email: String,
    pub step: TeamStep,
    pub status: TeamTaskStatus,
    pub message: String,
    pub pool_account_id: Option<String>,
    pub updated_at: DateTime<Utc>,
}
impl From<&TeamItem> for TeamItemView {
    fn from(value: &TeamItem) -> Self {
        Self {
            events: value.events.clone(),
            source_workspace_id: value.source_workspace_id.clone(),
            entry_id: value.entry_id.clone(),
            email: value.email.clone(),
            step: value.step,
            status: value.status,
            message: value.message.clone(),
            pool_account_id: value.pool_account_id.clone(),
            updated_at: value.updated_at,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamBatchView {
    pub id: String,
    #[serde(default)]
    pub timing: TeamTiming,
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
            timing: value.timing,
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
    pub recovery: super::seat_recovery::RecoveryState,
    pub mother: bool,
    #[serde(default)]
    pub proxy_id: Option<String>,
    #[serde(default)]
    pub snapshot_error: Option<String>,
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
            recovery: if detail {
                self.recovery.clone()
            } else {
                Default::default()
            },
            mother: self.mother,
            proxy_id: self.proxy_id.clone(),
            snapshot_error: self.snapshot_error.clone(),
            summary: self.snapshot.as_ref().map(|s| TeamSummary {
                plan_type: s.plan_type.clone(),
                expires_at: s.expires_at,
                workspace_id: s.workspace_id.clone(),
                member_count: (!s.members_unavailable).then_some(s.members.len()),
                seats: s.seats.clone(),
                checked_at: s.checked_at,
            }),
            snapshot: detail.then(|| self.snapshot.clone()).flatten(),
            batch: self.batch.as_ref().map(|b| {
                if detail {
                    TeamBatchView::from(b)
                } else {
                    TeamBatchView {
                        id: b.id.clone(),
                        timing: b.timing,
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
pub struct TeamSummary {
    pub plan_type: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub workspace_id: String,
    pub member_count: Option<usize>,
    pub seats: Vec<TeamSeat>,
    pub checked_at: DateTime<Utc>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamView {
    pub recovery: super::seat_recovery::RecoveryState,
    pub mother: bool,
    pub proxy_id: Option<String>,
    pub snapshot_error: Option<String>,
    pub summary: Option<TeamSummary>,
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
    pub timing: TeamTiming,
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
    PrepareLogin,
    RecoverySnapshot,
    SwitchSeat,
    RecoveryRemove,
    RecoveryLeave,
    Snapshot,
    ScanSeats,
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
#[derive(Clone)]
pub struct TeamRequest {
    pub mutation: Option<(String, String)>,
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
