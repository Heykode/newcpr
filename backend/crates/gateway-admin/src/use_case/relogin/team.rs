//! Persistent, explicit team operations on the existing relogin worker.
use super::*;
use crate::model::relogin_maintenance::ReloginImportEgress;
use crate::model::team_maintenance::*;
use crate::ports::provider::ProviderAdminErrorKind;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::time::Instant;

fn record_step(item: &mut TeamItem, status: TeamTaskStatus, message: &str) {
    let at = Utc::now();
    // Bound the live record even if an administrator repeatedly checks an uncertain task.
    if item.events.len() >= 64 {
        item.events.remove(0);
    }
    item.events.push(TeamEvent {
        step: item.step,
        status,
        at,
        elapsed_ms: (at - item.updated_at).num_milliseconds().max(0) as u64,
        message: message.to_owned(),
    });
    item.updated_at = at;
}

fn inherits_business_proxy(config: &ReloginTemplateConfig) -> bool {
    config.preserve_outbound_proxy
        && !config
            .egress_mode
            .flatten()
            .is_some_and(|mode| mode.is_active())
}

pub(super) fn inherit_egress(config: &mut ReloginTemplateConfig, original: &ReloginImportEgress) {
    if inherits_business_proxy(config) {
        config.outbound_proxy_id = original.proxy_id.clone();
        config.preserve_outbound_proxy = config.outbound_proxy_id.is_none();
        config.egress_mode = config.egress_mode.or(original.mode);
        config.request_proxy_source = config
            .request_proxy_source
            .or(original.request_proxy_source);
    }
    if config.credential_proxy_id.is_none() {
        config.credential_proxy_id = original.credential_proxy_id.clone().map(Some);
    }
}

pub(super) fn lock_keys(entry: &ReloginEntry) -> Vec<String> {
    let mut keys = BTreeSet::from([entry.email.clone()]);
    if let Some(batch) = &entry.maintenance.team.batch {
        // The workspace key cannot collide with an email and costs no extra worker slot.
        keys.insert(format!("team:{}", batch.workspace_id));
        for item in &batch.items {
            if item.entry_id.is_some() && item.status.active() {
                keys.insert(item.email.clone());
            }
        }
    }
    keys.into_iter().collect()
}

pub(super) fn interrupt(entry: &mut ReloginEntry, message: &str) {
    if let Some(batch) = &mut entry.maintenance.team.batch {
        for item in &mut batch.items {
            if item.status == TeamTaskStatus::Running {
                record_step(item, TeamTaskStatus::Uncertain, message);
                item.status = TeamTaskStatus::Uncertain;
                item.message = message.into();
            } else if item.status == TeamTaskStatus::Queued {
                item.status = TeamTaskStatus::Cancelled;
                item.message = "后续步骤已停止".into();
            }
        }
        batch.status = if batch
            .items
            .iter()
            .any(|i| i.status == TeamTaskStatus::Uncertain)
        {
            TeamTaskStatus::Uncertain
        } else {
            TeamTaskStatus::Cancelled
        };
    }
}

pub(super) fn recover_interrupted(entry: &mut ReloginEntry) {
    let Some(batch) = &mut entry.maintenance.team.batch else {
        return;
    };
    if batch.items.iter().any(|item| item.status.active()) {
        interrupt(entry, "上次团队任务中断，先核实再继续");
    } else {
        // The last item may have been saved before the worker settled the batch.
        // Keep its outcome, including a pending user decision.
        batch.status = settled_status(batch);
    }
}

fn settled_status(batch: &TeamBatch) -> TeamTaskStatus {
    if batch
        .items
        .iter()
        .any(|i| i.status == TeamTaskStatus::Uncertain)
    {
        TeamTaskStatus::Uncertain
    } else if batch
        .items
        .iter()
        .any(|i| i.status == TeamTaskStatus::Waiting)
    {
        TeamTaskStatus::Waiting
    } else if (batch.action.automatic_merge()
        || batch.timing.stop_on_failure
        || batch.action == TeamAction::MergePersonal)
        && batch
            .items
            .iter()
            .any(|i| i.status == TeamTaskStatus::Cancelled)
        && batch.items.iter().all(|i| {
            matches!(
                i.status,
                TeamTaskStatus::Succeeded | TeamTaskStatus::Cancelled
            )
        })
    {
        TeamTaskStatus::Cancelled
    } else if batch
        .items
        .iter()
        .any(|i| i.status != TeamTaskStatus::Succeeded)
    {
        TeamTaskStatus::Failed
    } else {
        TeamTaskStatus::Succeeded
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn needs_followup(batch: &TeamBatch) -> bool {
    matches!(
        batch.status,
        TeamTaskStatus::Uncertain | TeamTaskStatus::Waiting
    ) || (batch.action == TeamAction::WorkspaceMerge && batch.status == TeamTaskStatus::Failed)
}

// A failed operation can be retried, but must not reserve other teams' accounts.
fn blocks_replacement(batch: &TeamBatch) -> bool {
    needs_followup(batch)
        || (batch.status == TeamTaskStatus::Failed && !batch.action.reads_directory())
}

impl DefaultReloginService {
    pub(super) async fn save_team(&self, entry: &mut ReloginEntry) -> Result<(), AdminError> {
        let expected = Self::advance_entry(entry)?;
        self.store()?
            .save_team(entry, expected)
            .await
            .map_err(store_error)
    }

    pub(super) async fn team_view(&self, id: &str) -> Result<TeamView, AdminError> {
        self.store()?
            .team_view(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| AdminError::not_found("资料不存在"))
    }

    pub(super) async fn team_profile(
        &self,
        id: &str,
        revision: u64,
        mother: bool,
        proxy_id: Option<&str>,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        let mut entry = entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| AdminError::not_found("资料不存在"))?;
        if entry.revision != revision
            || entry.maintenance.busy()
            || entry.maintenance.team.recovery.pending()
            || entry.status.active()
            || gate.active.contains_key(&entry.email)
            || reserved_by_other_team(&entries, id, &entry.email)
        {
            return Err(AdminError::conflict("资料已变化或存在活动任务，请刷新"));
        }
        if !mother {
            if entry
                .maintenance
                .team
                .batch
                .as_ref()
                .is_some_and(blocks_replacement)
            {
                return Err(AdminError::conflict(
                    "请先在任务记录核实、继续或结束上一批团队操作",
                ));
            }
            if entry.maintenance.team.proxy_id.is_some() {
                return Err(AdminError::conflict(
                    "请先确认旧母号代理的维护出口，再取消登记",
                ));
            }
        } else if let Some(proxy) = proxy_id {
            if has_enrollment_work(&entry) {
                return Err(AdminError::conflict(
                    "有待处理的入池任务，请先处理再修改维护出口",
                ));
            }
            let pool = self.pool().await?;
            let matches = matching_accounts(&entry, &pool);
            let account = egress::route_account(&entry, &matches)?;
            if !proxy.is_empty() {
                let record = self.proxies.get(proxy).await.map_err(store_error)?;
                if !record.enabled || record.id != proxy {
                    return Err(AdminError::unavailable(
                        "维护代理已停用或不存在，请重新选择",
                    ));
                }
            }
            entry.maintenance.team.mother = true;
            entry.maintenance.team.proxy_id = None;
            let selected = (!proxy.is_empty()).then(|| proxy.to_owned());
            if account.is_none()
                && let Some(plan) = entry.enrollment_plan.as_mut()
                && plan.state == EnrollmentPlanState::Draft
            {
                plan.enrollment.config.credential_proxy_id = Some(selected.clone());
            }
            entry
                .maintenance
                .import_egress
                .get_or_insert_with(Default::default)
                .credential_proxy_id = selected;
            let expected = Self::advance_entry(&mut entry)?;
            if let Some(revision) = self
                .store()?
                .save_profile_route(&entry, expected, account, context)
                .await
                .map_err(store_error)?
            {
                publish_committed(self.snapshot.as_ref(), revision).await?;
            }
            return Ok(());
        }
        self.store()?
            .record_maintenance(id, None, context)
            .await
            .map_err(store_error)?;
        entry.maintenance.team.mother = mother;
        if mother {
            self.save(&mut entry).await
        } else {
            self.save_team(&mut entry).await
        }
    }

    pub(super) async fn team_queue(
        &self,
        command: TeamCommand,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        if !identifier(&command.workspace_id)
            || !matches!(command.seat_type.as_str(), "default" | "prolite")
        {
            return Err(AdminError::invalid("工作区或席位类型不合法"));
        }
        if !command.action.reads_directory()
            && (command.targets.is_empty() || command.targets.len() > MAX_BATCH)
        {
            return Err(AdminError::invalid("请选择 1–500 个目标"));
        }
        let guided = command.action == TeamAction::WorkspaceMerge;
        let merging = guided || command.action.automatic_merge();
        let personal_batch =
            command.action == TeamAction::MergePersonal && command.targets.len() > 1;
        if command.timing.interval_seconds > 120
            || [
                command.timing.after_invite,
                command.timing.after_accept,
                command.timing.after_merge,
            ]
            .into_iter()
            .flatten()
            .any(|seconds| seconds > 120)
            || command.timing.retry_count > 10
            || command.timing.retry_seconds > 120
        {
            return Err(AdminError::invalid(
                "操作和重试间隔为 0–120 秒，重试次数为 0–10 次",
            ));
        }
        if !command.action.reads_directory()
            && command.confirm.as_deref()
                != Some(match command.action {
                    TeamAction::MergePersonal if personal_batch => "confirm_personal_batch",
                    TeamAction::WorkspaceMerge => "start_workspace_merge",
                    TeamAction::AutoMerge => "confirm_auto_merge",
                    TeamAction::AutoMergeRemove => "confirm_auto_merge_and_remove",
                    _ => "maintain_team",
                })
        {
            return Err(AdminError::invalid("请确认所选团队和账号的操作"));
        }
        if (command.action.reads_directory() && !command.targets.is_empty())
            || (guided && command.targets.len() != 1)
        {
            return Err(AdminError::invalid(
                "刷新不选择子号，手动确认合并一次只选择一个账号",
            ));
        }
        if command.enrollment.is_some()
            && !matches!(command.action, TeamAction::Invite | TeamAction::RequestJoin)
        {
            return Err(AdminError::invalid("只有加入团队可连续入池"));
        }
        if let Some(enrollment) = &command.enrollment {
            enrollment.settings()?;
            self.store()?
                .validate_template_references(&enrollment.config)
                .await
                .map_err(store_error)?;
        }
        let gate = self.gate.lock().await;
        if self.store()?.settings().await.map_err(store_error)?.paused {
            return Err(AdminError::conflict("维护队列已暂停"));
        }
        let entries = self.entries().await?;
        let mut mother = entries
            .iter()
            .find(|e| e.id == command.id)
            .cloned()
            .ok_or_else(|| AdminError::not_found("母号资料不存在"))?;
        if mother.revision != command.revision
            || !mother.maintenance.team.mother
            || mother.maintenance.blocks_login()
            || has_enrollment_work(&mother)
            || mother.status.active()
            || mother.status == ReloginStatus::Uncertain
            || gate.active.contains_key(&mother.email)
        {
            return Err(AdminError::conflict("母号资料已变化、未登记或有未完成任务"));
        }
        if mother
            .maintenance
            .team
            .batch
            .as_ref()
            .is_some_and(blocks_replacement)
        {
            return Err(AdminError::conflict("请先在任务记录处理上一批团队操作"));
        }
        let directory = &mother.maintenance.view.workspaces;
        if (merging || personal_batch || !directory.is_empty())
            && !directory.iter().any(|w| {
                w.id == command.workspace_id
                    && w.available
                    && matches!(
                        w.plan_type.as_deref(),
                        Some("business" | "team" | "enterprise" | "edu")
                    )
            })
        {
            return Err(AdminError::conflict("目标工作区已变化，请重新选择"));
        }
        mother.validate_totp()?;
        if reserved_by_other_team(&entries, &mother.id, &mother.email) {
            return Err(AdminError::conflict("母号已在其他团队任务中"));
        }
        let mut emails = BTreeSet::new();
        let mut items = Vec::new();
        for target in command.targets {
            let (email, revision) = if let Some(id) = &target.entry_id {
                let child = entries
                    .iter()
                    .find(|e| &e.id == id)
                    .ok_or_else(|| AdminError::not_found("子号资料不存在"))?;
                if Some(child.revision) != target.revision
                    || (command.action != TeamAction::Kick && child.maintenance.team.mother)
                    || has_enrollment_work(child)
                    || child.maintenance.blocks_login()
                    || child.status.active()
                    || child.status == ReloginStatus::Uncertain
                    || gate.active.contains_key(&child.email)
                {
                    return Err(AdminError::conflict("子号资料已变化或有未完成任务"));
                }
                if merging
                    || personal_batch
                    || (command.action == TeamAction::MergePersonal
                        && !child.maintenance.view.workspaces.is_empty())
                {
                    let mut personal = child.maintenance.view.workspaces.iter().filter(|w| {
                        matches!(w.plan_type.as_deref(), Some("free" | "go" | "plus" | "pro"))
                    });
                    if !personal
                        .clone()
                        .any(|w| Some(&w.id) == target.source_workspace_id.as_ref() && w.available)
                    {
                        return Err(AdminError::conflict("个人空间来源已变化，请重新选择"));
                    }
                    if !guided && personal.nth(1).is_some() {
                        return Err(AdminError::conflict("存在多个个人空间，请使用手动确认"));
                    }
                }
                child.validate_totp()?;
                (child.email.clone(), Some(child.revision))
            } else {
                if command.action != TeamAction::Kick {
                    return Err(AdminError::invalid("此操作需要子号登录资料"));
                }
                let email = target
                    .email
                    .clone()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                let snapshot = mother
                    .maintenance
                    .team
                    .snapshot
                    .as_ref()
                    .filter(|s| s.workspace_id == command.workspace_id)
                    .ok_or_else(|| AdminError::conflict("请先刷新目标工作区成员"))?;
                if snapshot.members_unavailable
                    || mother.maintenance.team.snapshot_error.is_some()
                    || !snapshot.members.iter().any(|m| {
                        Some(&m.id) == target.member_id.as_ref()
                            && m.email.eq_ignore_ascii_case(&email)
                            && matches!(m.role.as_str(), "standard-user" | "member" | "user")
                    })
                {
                    return Err(AdminError::conflict("目标不在已获取的成员中"));
                }
                (email, None)
            };
            if email == mother.email || !emails.insert(email.clone()) {
                return Err(AdminError::invalid("不能选择母号或重复成员"));
            }
            if reserved_by_other_team(&entries, &mother.id, &email) {
                return Err(AdminError::conflict("所选账号已在另一团队任务中"));
            }
            if (merging || command.action == TeamAction::MergePersonal)
                && target
                    .source_workspace_id
                    .as_deref()
                    .is_none_or(|v| !identifier(v) || v == command.workspace_id)
            {
                return Err(AdminError::invalid("请选择明确的个人空间来源"));
            }
            items.push(TeamItem {
                events: Vec::new(),
                source_workspace_id: target.source_workspace_id,
                entry_id: target.entry_id,
                revision,
                email,
                member_id: target.member_id,
                step: TeamStep::Inspect,
                status: TeamTaskStatus::Queued,
                message: "等待执行".into(),
                pool_account_id: None,
                updated_at: Utc::now(),
            });
        }
        if command.action.reads_directory() {
            items = vec![TeamItem {
                events: Vec::new(),
                source_workspace_id: None,
                entry_id: None,
                revision: None,
                email: mother.email.clone(),
                member_id: None,
                step: TeamStep::Inspect,
                status: TeamTaskStatus::Queued,
                message: "等待刷新".into(),
                pool_account_id: None,
                updated_at: Utc::now(),
            }];
        }
        self.store()?
            .record_maintenance(&mother.id, None, context)
            .await
            .map_err(store_error)?;
        if let Some(old) = mother.maintenance.team.batch.take() {
            mother
                .maintenance
                .team
                .history
                .insert(0, TeamBatchView::from(&old));
            mother.maintenance.team.history.truncate(10);
        }
        mother.maintenance.team.batch = Some(TeamBatch {
            id: format!("team_{}", uuid::Uuid::now_v7().simple()),
            timing: command.timing,
            action: command.action,
            workspace_id: command.workspace_id,
            seat_type: command.seat_type,
            status: TeamTaskStatus::Queued,
            items,
            enrollment: command.enrollment,
            context: context.clone(),
            created_at: Utc::now(),
        });
        self.save_team(&mut mother).await
    }

    pub(super) async fn team_control(
        &self,
        id: &str,
        revision: u64,
        resume: bool,
        remove_after_merge: Option<&str>,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        let mut mother = entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| AdminError::not_found("母号不存在"))?;
        if mother.revision != revision || !mother.maintenance.team.mother {
            return Err(AdminError::conflict("资料已变化，请刷新"));
        }
        let previous = mother
            .maintenance
            .team
            .batch
            .as_ref()
            .ok_or_else(|| AdminError::conflict("没有可操作的团队任务"))?;
        let guided = previous.action == TeamAction::WorkspaceMerge;
        let automatic = previous.action.automatic_merge();
        let removing = guided
            && previous.items.first().is_some_and(|item| {
                matches!(
                    (item.step, previous.status),
                    (TeamStep::AwaitRemoval, TeamTaskStatus::Waiting)
                        | (
                            TeamStep::InspectRemoval,
                            TeamTaskStatus::Failed | TeamTaskStatus::Uncertain
                        )
                )
            });
        if remove_after_merge.is_some() && (!resume || !removing)
            || resume && removing && remove_after_merge != Some(previous.id.as_str())
        {
            return Err(AdminError::conflict("请单独确认本次合并任务的移出操作"));
        }
        if resume
            && (previous.status == TeamTaskStatus::Succeeded
                || ((guided
                    || automatic
                    || previous.timing.stop_on_failure
                    || previous.action == TeamAction::MergePersonal)
                    && previous.status == TeamTaskStatus::Cancelled)
                || self.store()?.settings().await.map_err(store_error)?.paused)
        {
            return Err(AdminError::conflict("任务已结束或维护队列已暂停"));
        }
        let was_active = previous.status.active();
        if !resume
            && !was_active
            && (mother.maintenance.busy()
                || mother.status.active()
                || gate.active.contains_key(&mother.email))
        {
            return Err(AdminError::conflict("账号正在维护，请稍后再试"));
        }
        if !resume
            && !was_active
            && !removing
            && previous.status != TeamTaskStatus::Waiting
            && !(automatic && previous.status == TeamTaskStatus::Uncertain)
            && !previous
                .items
                .iter()
                .any(|i| i.step == TeamStep::ApplyQuality && i.status != TeamTaskStatus::Succeeded)
            && !(previous.status == TeamTaskStatus::Failed && !previous.action.reads_directory())
        {
            return Err(AdminError::conflict("当前团队任务不可停止"));
        }
        if resume {
            if gate.active.contains_key(&mother.email)
                || mother.maintenance.busy()
                || mother.status.active()
                || reserved_by_other_team(&entries, &mother.id, &mother.email)
            {
                return Err(AdminError::conflict("上次任务仍在结束，请稍后刷新"));
            }
            let batch = mother
                .maintenance
                .team
                .batch
                .as_mut()
                .ok_or_else(|| AdminError::conflict("没有可继续的任务"))?;
            for item in &mut batch.items {
                if item.status == TeamTaskStatus::Succeeded
                    || ((automatic
                        || batch.timing.stop_on_failure
                        || batch.action == TeamAction::MergePersonal)
                        && item.status == TeamTaskStatus::Cancelled)
                {
                    continue;
                }
                if reserved_by_other_team(&entries, &mother.id, &item.email) {
                    return Err(AdminError::conflict("所选账号已有其他待完成团队任务"));
                }
                if let Some(child_id) = &item.entry_id {
                    let child = entries
                        .iter()
                        .find(|e| &e.id == child_id && e.email == item.email)
                        .ok_or_else(|| AdminError::conflict("子号资料已删除或身份改变"))?;
                    if has_enrollment_work(child)
                        || child.maintenance.blocks_login()
                        || (child.status.active()
                            && !(item.step == TeamStep::Push
                                && child.status == ReloginStatus::Pushing))
                        || (child.status == ReloginStatus::Uncertain && item.step != TeamStep::Push)
                        || gate.active.contains_key(&child.email)
                    {
                        return Err(AdminError::conflict("子号仍有待处理的任务"));
                    }
                    if (automatic || batch.action == TeamAction::MergePersonal)
                        && item.revision != Some(child.revision)
                        && !matches!(
                            item.step,
                            TeamStep::VerifyAbsent
                                | TeamStep::Remove
                                | TeamStep::InspectRemoval
                                | TeamStep::MergePersonal
                                | TeamStep::VerifyMergePersonal
                        )
                    {
                        return Err(AdminError::conflict(
                            "自动合并的子号资料已变化，请重新确认来源",
                        ));
                    }
                    item.revision = Some(child.revision);
                }
                // All resumed operations first reconcile the real membership.
                item.step = match item.step {
                    // Never restart a transfer or start a removal from a generic
                    // resume after the transfer may already have happened.
                    TeamStep::InspectRemoval if automatic => TeamStep::VerifyMergePersonal,
                    TeamStep::Remove if automatic => TeamStep::VerifyAbsent,
                    TeamStep::MergePersonal if automatic => TeamStep::VerifyMergePersonal,
                    TeamStep::AwaitRemoval if removing => TeamStep::InspectRemoval,
                    TeamStep::InspectRemoval if guided => TeamStep::InspectRemoval,
                    TeamStep::Remove if guided && item.status != TeamTaskStatus::Uncertain => {
                        TeamStep::InspectRemoval
                    }
                    TeamStep::Verify | TeamStep::VerifyMergePersonal if guided => TeamStep::Verify,
                    TeamStep::Invite if guided && item.status == TeamTaskStatus::Uncertain => {
                        TeamStep::Verify
                    }
                    TeamStep::ApplyQuality
                    | TeamStep::VerifyAbsent
                    | TeamStep::VerifyMergePersonal => item.step,
                    TeamStep::MergePersonal if item.status == TeamTaskStatus::Uncertain => {
                        TeamStep::VerifyMergePersonal
                    }
                    TeamStep::Remove if item.status == TeamTaskStatus::Uncertain => {
                        TeamStep::VerifyAbsent
                    }
                    _ => TeamStep::Inspect,
                };
                item.status = TeamTaskStatus::Queued;
                item.message = "等待核实后继续".into();
            }
            if !batch
                .items
                .iter()
                .any(|i| i.status == TeamTaskStatus::Queued)
            {
                return Err(AdminError::conflict("没有可继续的任务"));
            }
            batch.status = TeamTaskStatus::Queued;
        } else {
            if let Some(batch) = &mut mother.maintenance.team.batch {
                for item in &mut batch.items {
                    if (automatic && !was_active && item.status != TeamTaskStatus::Succeeded)
                        || removing
                        || (guided
                            && matches!(
                                item.status,
                                TeamTaskStatus::Waiting | TeamTaskStatus::Failed
                            ))
                    {
                        item.status = TeamTaskStatus::Cancelled;
                        item.message = "已停止后续步骤，不撤销已完成的操作".into();
                    } else if item.step == TeamStep::ApplyQuality
                        && item.status != TeamTaskStatus::Succeeded
                    {
                        item.status = TeamTaskStatus::Cancelled;
                        item.message = "已停止后续模板应用，已入池账号保留".into();
                    }
                }
            }
            interrupt(&mut mother, "操作已停止，当前步骤需核实");
            if was_active && let Some(active) = gate.active.get(&mother.email) {
                active.cancellation.cancel();
            }
        }
        self.store()?
            .record_maintenance(id, None, context)
            .await
            .map_err(store_error)?;
        self.save(&mut mother).await
    }

    pub(super) async fn claim_team(
        &self,
        entry: &mut ReloginEntry,
        pool: &[AccountRecord],
    ) -> Result<Option<ReloginRequest>, AdminError> {
        if entry
            .maintenance
            .team
            .batch
            .as_ref()
            .is_none_or(|b| b.status != TeamTaskStatus::Queued)
        {
            return Ok(None);
        }
        let workspace = entry
            .maintenance
            .team
            .batch
            .as_ref()
            .unwrap()
            .workspace_id
            .clone();
        let request = match self.login_request(entry, pool, Some(workspace)).await {
            Ok(request) => request,
            Err(error) => {
                let batch = entry.maintenance.team.batch.as_mut().unwrap();
                batch.status = TeamTaskStatus::Failed;
                for item in batch.items.iter_mut().filter(|item| item.status.active()) {
                    item.status = TeamTaskStatus::Failed;
                    item.message = error.message().to_owned();
                }
                self.save(entry).await?;
                return Ok(None);
            }
        };
        entry.maintenance.team.batch.as_mut().unwrap().status = TeamTaskStatus::Running;
        self.save(entry).await?;
        Ok(Some(request))
    }

    pub(super) async fn execute_team(
        &self,
        mut mother: ReloginEntry,
        request: ReloginRequest,
        cancellation: CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        let locked = lock_keys(&mother);
        let result = self
            .execute_team_inner(&mut mother, request, &cancellation, shutdown)
            .await;
        let mut gate = self.gate.lock().await;
        for email in locked {
            gate.active.remove(&email);
        }
        result
    }

    async fn wait_for_team_write(
        &self,
        mother: &str,
        workspace: &str,
        cancellation: &CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<bool, AdminError> {
        let mut ready = {
            let mut gate = self.gate.lock().await;
            let now = Instant::now();
            gate.team_ready.retain(|_, deadline| *deadline > now);
            let Some(deadline) = gate.team_ready.get(workspace).copied() else {
                return Ok(true);
            };
            // Keep the workspace and account reservations, but let unrelated
            // logins run during a deliberate pause, even at concurrency one.
            let Some(job) = gate.active.get_mut(mother) else {
                return Ok(false);
            };
            job.counts_slot = false;
            deadline
        };
        loop {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Ok(false),
                () = shutdown.cancelled() => return Ok(false),
                () = tokio::time::sleep_until(ready) => {}
            }
            let mut gate = self.gate.lock().await;
            let settings = self.store()?.settings().await.map_err(store_error)?;
            if settings.paused {
                return Ok(false);
            }
            if gate.load() < settings.concurrency {
                let Some(job) = gate.active.get_mut(mother) else {
                    return Ok(false);
                };
                job.counts_slot = true;
                return Ok(true);
            }
            ready = Instant::now() + Duration::from_secs(2);
        }
    }

    async fn execute_team_inner(
        &self,
        mother: &mut ReloginEntry,
        mut request: ReloginRequest,
        cancellation: &CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        let mut refresh = false;
        loop {
            let Some(batch) = mother.maintenance.team.batch.clone() else {
                return Ok(());
            };
            let Some(index) = batch.items.iter().position(|i| i.status.active()) else {
                let batch = mother.maintenance.team.batch.as_mut().unwrap();
                batch.status = settled_status(batch);
                if refresh {
                    let workspace_id = batch.workspace_id.clone();
                    let timing = batch.timing;
                    mother.maintenance.team.snapshot_error =
                        Some("成员与席位未更新，请手动刷新".into());
                    // Commit the operation before the optional read. Another action
                    // must never be able to replay an already finished mutation.
                    self.save(mother).await?;
                    if self.store()?.settings().await.map_err(store_error)?.paused {
                        return Ok(());
                    }
                    let read = self.team_exchange(
                        TeamRequest {
                            mutation: None,
                            login: request.clone(),
                            operation: TeamOperation::Snapshot,
                            workspace_id: workspace_id.clone(),
                            email: None,
                            member_id: None,
                            seat_type: "default".into(),
                            source_workspace_id: None,
                        },
                        &request,
                        timing,
                    );
                    let result = tokio::select! {
                        biased;
                        () = cancellation.cancelled() => return Ok(()),
                        () = shutdown.cancelled() => return Ok(()),
                        result = tokio::time::timeout(std::time::Duration::from_secs(60), read) => result,
                    };
                    if let Ok(Ok((outcome, _))) = result
                        && let Some(snapshot) =
                            outcome.snapshot.filter(|s| s.workspace_id == workspace_id)
                    {
                        mother.maintenance.team.snapshot = Some(snapshot);
                        mother.maintenance.team.snapshot_error = None;
                        if let Some(session) = outcome.session {
                            mother.maintenance.session = Some(session);
                        }
                        return self.save_team(mother).await;
                    } else {
                        return Ok(());
                    }
                }
                return self.save(mother).await;
            };
            let item = batch.items[index].clone();
            let ready = !upstream_mutation(item.step)
                || self
                    .wait_for_team_write(&mother.email, &batch.workspace_id, cancellation, shutdown)
                    .await?;
            if !ready
                || cancellation.is_cancelled()
                || shutdown.is_cancelled()
                || self.store()?.settings().await.map_err(store_error)?.paused
            {
                if self
                    .store()?
                    .entry_revision(&mother.id)
                    .await
                    .map_err(store_error)?
                    == Some(mother.revision)
                {
                    interrupt(mother, "任务已中断，请核实后继续");
                    self.save(mother).await?;
                }
                return Ok(());
            }
            if matches!(
                item.step,
                TeamStep::Invite
                    | TeamStep::Accept
                    | TeamStep::Approve
                    | TeamStep::RequestJoin
                    | TeamStep::Remove
                    | TeamStep::Verify
                    | TeamStep::VerifyAbsent
            ) {
                mother.maintenance.team.snapshot_error = Some("成员可能已变动，等待刷新".into());
            }
            {
                let current = &mut mother.maintenance.team.batch.as_mut().unwrap().items[index];
                current.status = TeamTaskStatus::Running;
                current.updated_at = Utc::now();
                current.message = format!("正在{}", step_label(current.step));
            }
            self.save(mother).await?;
            let outcome = tokio::select! {
                biased;
                () = cancellation.cancelled() => Err(AdminError::conflict("任务已取消，当前步骤需核实")),
                () = shutdown.cancelled() => Err(AdminError::conflict("服务正在停止，当前步骤需核实")),
                result = tokio::time::timeout(std::time::Duration::from_secs(300), self.team_step(mother, &request, &batch, &item)) => {
                    result.unwrap_or_else(|_| Err(AdminError::unavailable("团队操作超时，请核实后继续")))
                }
            };
            let mut gate = self.gate.lock().await;
            // A lost response may still represent a committed mutation. Apply
            // the delay before releasing the workspace even on cancellation.
            if upstream_mutation(item.step) {
                let delay = match item.step {
                    TeamStep::Invite | TeamStep::RequestJoin => batch.timing.after_invite,
                    TeamStep::Accept | TeamStep::Approve => batch.timing.after_accept,
                    TeamStep::MergePersonal => batch.timing.after_merge,
                    _ => None,
                }
                .unwrap_or(batch.timing.interval_seconds);
                gate.team_ready.insert(
                    batch.workspace_id.clone(),
                    Instant::now() + Duration::from_secs(delay.into()),
                );
            }
            if self
                .store()?
                .entry_revision(&mother.id)
                .await
                .map_err(store_error)?
                != Some(mother.revision)
            {
                return Ok(());
            }
            let target = &mut mother.maintenance.team.batch.as_mut().unwrap().items[index];
            let mut observed = false;
            match outcome {
                Ok(update) => {
                    record_step(target, TeamTaskStatus::Succeeded, step_label(item.step));
                    refresh |= matches!(item.step, TeamStep::Verify | TeamStep::VerifyAbsent)
                        || (matches!(batch.action, TeamAction::Kick | TeamAction::Leave)
                            && item.step == TeamStep::Inspect
                            && update.step == TeamStep::Done)
                        || (batch.action == TeamAction::WorkspaceMerge
                            && item.step == TeamStep::Invite);
                    target.step = update.step;
                    target.member_id = update.member_id.or_else(|| target.member_id.clone());
                    target.revision = update.revision.or(target.revision);
                    target.pool_account_id = update
                        .pool_account_id
                        .or_else(|| target.pool_account_id.clone());
                    (target.status, target.message) = match update.step {
                        TeamStep::Done => (TeamTaskStatus::Succeeded, "已完成".into()),
                        TeamStep::Verify if batch.action == TeamAction::WorkspaceMerge => (
                            TeamTaskStatus::Waiting,
                            update
                                .waiting_message
                                .unwrap_or(
                                    "请成员本人接受邀请，在目标团队完成个人空间迁移后点击核实",
                                )
                                .into(),
                        ),
                        TeamStep::AwaitRemoval => (
                            TeamTaskStatus::Waiting,
                            "已核实工作区变化，请确认迁移内容后决定是否移出".into(),
                        ),
                        _ => (
                            TeamTaskStatus::Queued,
                            format!("等待{}", step_label(update.step)),
                        ),
                    };
                    if let Some(snapshot) = update.snapshot {
                        observed = true;
                        mother.maintenance.team.snapshot = Some(snapshot);
                        mother.maintenance.team.snapshot_error = None;
                    }
                    if let Some(session) = update.session {
                        request.web_session = Some(session.clone());
                        mother.maintenance.session = Some(session);
                    }
                }
                Err(error) => {
                    if batch.action.reads_directory()
                        || mother.maintenance.team.snapshot_error.is_some()
                    {
                        mother.maintenance.team.snapshot_error =
                            Some("成员与席位可能已过期，请重新刷新".into());
                    }
                    let status = if has_effect(item.step) {
                        TeamTaskStatus::Uncertain
                    } else {
                        TeamTaskStatus::Failed
                    };
                    record_step(target, status, error.message());
                    target.status = status;
                    target.message = error.message().to_owned();
                    if batch.timing.stop_on_failure {
                        for other in mother
                            .maintenance
                            .team
                            .batch
                            .as_mut()
                            .unwrap()
                            .items
                            .iter_mut()
                            .skip(index + 1)
                        {
                            if other.status == TeamTaskStatus::Queued {
                                record_step(other, TeamTaskStatus::Cancelled, "前项失败，未执行");
                                other.status = TeamTaskStatus::Cancelled;
                                other.message = "前项失败，未执行".into();
                            }
                        }
                    }
                }
            }
            if observed {
                self.save_team(mother).await?;
            } else {
                self.save(mother).await?;
            }
        }
    }

    async fn team_step(
        &self,
        mother: &ReloginEntry,
        mother_request: &ReloginRequest,
        batch: &TeamBatch,
        item: &TeamItem,
    ) -> Result<StepUpdate, AdminError> {
        let pool = self.pool().await?;
        let mut child = if let Some(id) = &item.entry_id {
            Some(
                self.store()?
                    .entry(id)
                    .await
                    .map_err(store_error)?
                    .filter(|e| Some(e.revision) == item.revision && e.email == item.email)
                    .ok_or_else(|| AdminError::conflict("子号资料已变化，本次步骤未继续"))?,
            )
        } else {
            None
        };
        if let Some(child) = child.as_mut()
            && let Some(enrollment) = &batch.enrollment
            && !matches!(item.step, TeamStep::Push | TeamStep::ApplyQuality)
        {
            let matches = matching_accounts(child, &pool);
            let check_route = matches!(item.step, TeamStep::Inspect | TeamStep::Authorize);
            let new_workspace = !matches
                .iter()
                .any(|account| account.upstream_account_id.as_ref() == Some(&batch.workspace_id));
            if new_workspace && (matches.is_empty() || check_route) {
                let mut config = enrollment.config.clone();
                if matches.is_empty() {
                    if let Some(original) = &child.maintenance.import_egress {
                        inherit_egress(&mut config, original);
                    }
                } else {
                    let original = self.team_source_egress(child, &matches, &config)?;
                    inherit_egress(&mut config, &original);
                }
                if check_route {
                    config.settings()?;
                    self.store()?
                        .validate_template_references(&config)
                        .await
                        .map_err(store_error)?;
                }
                // Authorization replaces the old target. Retain its route for the push step.
                child.maintenance.import_egress = Some((&config).into());
            }
        }
        if matches!(
            item.step,
            TeamStep::Authorize | TeamStep::Push | TeamStep::ApplyQuality
        ) {
            return self
                .team_enroll(
                    batch,
                    item,
                    child
                        .as_mut()
                        .ok_or_else(|| AdminError::conflict("缺少子号资料"))?,
                    &pool,
                )
                .await;
        }
        let use_child = matches!(
            item.step,
            TeamStep::RequestJoin
                | TeamStep::Accept
                | TeamStep::MergePersonal
                | TeamStep::VerifyMergePersonal
        ) || (item.step == TeamStep::Remove && batch.action == TeamAction::Leave);
        let login = if use_child {
            self.login_request(
                child
                    .as_ref()
                    .ok_or_else(|| AdminError::conflict("缺少子号登录资料"))?,
                &pool,
                Some(batch.workspace_id.clone()),
            )
            .await?
        } else {
            mother_request.clone()
        };
        let operation = match item.step {
            TeamStep::Inspect if batch.action == TeamAction::Refresh => TeamOperation::Snapshot,
            TeamStep::Inspect if batch.action == TeamAction::ScanSeats => TeamOperation::ScanSeats,
            TeamStep::Inspect
            | TeamStep::Verify
            | TeamStep::VerifyAbsent
            | TeamStep::InspectRemoval => TeamOperation::Inspect,
            TeamStep::Invite => TeamOperation::Invite,
            TeamStep::RequestJoin => TeamOperation::RequestJoin,
            TeamStep::Approve => TeamOperation::Approve,
            TeamStep::Accept => TeamOperation::Accept,
            TeamStep::Remove if batch.action == TeamAction::Leave => TeamOperation::Leave,
            TeamStep::Remove => TeamOperation::Remove,
            TeamStep::MergePersonal => TeamOperation::MergePersonal,
            TeamStep::VerifyMergePersonal => TeamOperation::VerifyMergePersonal,
            _ => return Err(AdminError::conflict("团队任务阶段不合法")),
        };
        let request = TeamRequest {
            mutation: None,
            login,
            operation,
            workspace_id: batch.workspace_id.clone(),
            email: Some(item.email.clone()),
            member_id: item.member_id.clone(),
            seat_type: batch.seat_type.clone(),
            source_workspace_id: item.source_workspace_id.clone(),
        };
        let (outcome, reconciled) = self
            .team_exchange(request, mother_request, batch.timing)
            .await?;
        if matches!(
            operation,
            TeamOperation::Snapshot | TeamOperation::ScanSeats
        ) && outcome.snapshot.as_ref().is_none_or(|s| {
            s.workspace_id != batch.workspace_id
                || (operation == TeamOperation::ScanSeats && s.held_members.is_none())
        }) {
            return Err(AdminError::conflict("成员快照缺失或目标不符"));
        }
        let member = outcome.member.as_ref();
        if let Some(member) = member {
            if !member.email.eq_ignore_ascii_case(&item.email)
                || !identifier(&member.id)
                || item.member_id.as_ref().is_some_and(|id| id != &member.id)
            {
                return Err(AdminError::conflict("成员身份与所选目标不符"));
            }
            // A resumed approval re-enters Inspect, whereas an acknowledged one
            // enters Verify. Neither path may enroll on membership alone.
            if (matches!(batch.action, TeamAction::Invite | TeamAction::RequestJoin)
                || batch.action.automatic_merge())
                && matches!(
                    item.step,
                    TeamStep::Inspect | TeamStep::Verify | TeamStep::InspectRemoval
                )
            {
                if !member.active {
                    return Err(AdminError::conflict("成员已停用，未继续入队或入池"));
                }
                if member.seat_type.is_empty() {
                    return Err(AdminError::conflict("未查到成员席位，请核实后再继续"));
                }
                if !member.seat_type.eq_ignore_ascii_case(&batch.seat_type) {
                    return Err(AdminError::conflict(
                        "成员实际席位与所选席位不符，请核对后再继续",
                    ));
                }
            }
            if matches!(
                batch.action,
                TeamAction::Kick
                    | TeamAction::Leave
                    | TeamAction::WorkspaceMerge
                    | TeamAction::AutoMergeRemove
            ) && (member.email.eq_ignore_ascii_case(&mother.email)
                || !matches!(member.role.as_str(), "standard-user" | "member" | "user"))
            {
                return Err(AdminError::conflict("目标可能为所有者或管理员，不执行移出"));
            }
        }
        if member.is_none()
            && (outcome.invited || outcome.requested)
            && (matches!(item.step, TeamStep::VerifyAbsent | TeamStep::InspectRemoval)
                || (item.step == TeamStep::Inspect
                    && matches!(batch.action, TeamAction::Kick | TeamAction::Leave)))
        {
            return Err(AdminError::conflict(
                "成员已不在团队，仍有邀请或申请待核实，不会重复移出",
            ));
        }
        let next = match item.step {
            TeamStep::Inspect if batch.action.reads_directory() => TeamStep::Done,
            TeamStep::Inspect => match batch.action {
                TeamAction::WorkspaceMerge
                    if member.is_some() || outcome.invited || outcome.requested =>
                {
                    TeamStep::Verify
                }
                TeamAction::WorkspaceMerge => TeamStep::Invite,
                action if action.automatic_merge() && member.is_some() => TeamStep::MergePersonal,
                TeamAction::Kick | TeamAction::Leave => {
                    if member.is_some() {
                        TeamStep::Remove
                    } else {
                        TeamStep::Done
                    }
                }
                TeamAction::MergePersonal => {
                    if member.is_some_and(|m| m.active) {
                        TeamStep::MergePersonal
                    } else {
                        return Err(AdminError::conflict("子号尚未加入目标团队"));
                    }
                }
                _ if member.is_some_and(|m| m.active) => {
                    if batch.enrollment.is_some() {
                        TeamStep::Authorize
                    } else {
                        TeamStep::Done
                    }
                }
                _ if outcome.requested => TeamStep::Approve,
                _ if outcome.invited => TeamStep::Accept,
                TeamAction::RequestJoin => TeamStep::RequestJoin,
                _ => TeamStep::Invite,
            },
            TeamStep::Invite if batch.action == TeamAction::WorkspaceMerge => TeamStep::Verify,
            TeamStep::Invite | TeamStep::RequestJoin if member.is_some() => TeamStep::Verify,
            TeamStep::Invite => {
                if outcome.requested {
                    TeamStep::Approve
                } else {
                    TeamStep::Accept
                }
            }
            TeamStep::RequestJoin => TeamStep::Approve,
            TeamStep::Approve | TeamStep::Accept => TeamStep::Verify,
            TeamStep::Verify => {
                if member.is_some_and(|m| m.active) {
                    if batch.action == TeamAction::WorkspaceMerge {
                        TeamStep::VerifyMergePersonal
                    } else if batch.action.automatic_merge() {
                        TeamStep::MergePersonal
                    } else if batch.enrollment.is_some() {
                        TeamStep::Authorize
                    } else {
                        TeamStep::Done
                    }
                } else {
                    return Err(AdminError::conflict("尚未确认成员已加入，请稍后核实再继续"));
                }
            }
            TeamStep::VerifyMergePersonal if batch.action == TeamAction::WorkspaceMerge => {
                TeamStep::AwaitRemoval
            }
            TeamStep::MergePersonal | TeamStep::VerifyMergePersonal
                if batch.action == TeamAction::AutoMergeRemove
                    && (reconciled || item.step == TeamStep::VerifyMergePersonal) =>
            {
                // A directory change cannot authorize a delayed removal.
                // A resumed task can only verify an independently completed one.
                TeamStep::VerifyAbsent
            }
            TeamStep::MergePersonal if batch.action == TeamAction::AutoMergeRemove => {
                TeamStep::InspectRemoval
            }
            TeamStep::InspectRemoval
                if matches!(
                    batch.action,
                    TeamAction::WorkspaceMerge | TeamAction::AutoMergeRemove
                ) =>
            {
                if member.is_none() {
                    TeamStep::Done
                } else if item.member_id.is_some() && member.is_some_and(|m| m.active) {
                    TeamStep::Remove
                } else {
                    return Err(AdminError::conflict("成员状态已变化，未移出"));
                }
            }
            TeamStep::Remove => TeamStep::VerifyAbsent,
            TeamStep::VerifyAbsent => {
                if member.is_none() {
                    TeamStep::Done
                } else if batch.action == TeamAction::AutoMergeRemove {
                    return Err(AdminError::conflict(
                        "成员仍在团队，未完成移出。请核实迁移内容后单独移出",
                    ));
                } else {
                    return Err(AdminError::conflict(
                        "移出后仍显示成员，请稍后核实，未重复提交",
                    ));
                }
            }
            TeamStep::MergePersonal | TeamStep::VerifyMergePersonal => TeamStep::Done,
            _ => TeamStep::Done,
        };
        let mut update = StepUpdate::new(next);
        if batch.action == TeamAction::WorkspaceMerge && next == TeamStep::Verify {
            update.waiting_message = if member.is_some() {
                Some("已在团队成员列表中，请成员本人完成个人空间迁移后点击核实")
            } else if outcome.requested {
                Some("已有入队申请，请先在目标团队批准，再由成员本人迁移个人空间后点击核实")
            } else {
                None
            };
        }
        update.member_id = member.map(|m| m.id.clone());
        update.snapshot = outcome.snapshot;
        if use_child {
            if let (Some(child), Some(session)) = (child.as_mut(), outcome.session) {
                child.maintenance.session = Some(session);
                self.save(child).await?;
                update.revision = Some(child.revision);
            }
        } else {
            update.session = outcome.session;
        }
        Ok(update)
    }

    async fn team_exchange(
        &self,
        mut request: TeamRequest,
        mother: &ReloginRequest,
        timing: TeamTiming,
    ) -> Result<(TeamOutcome, bool), AdminError> {
        let operation = request.operation;
        let mut verifying = false;
        let delay = Duration::from_secs(timing.retry_seconds.into());
        for attempt in 0..=timing.retry_count {
            if attempt > 0 {
                tokio::time::sleep(delay).await;
                if self.store()?.settings().await.map_err(store_error)?.paused {
                    return Err(AdminError::conflict("维护队列已暂停"));
                }
            }
            match self.provider.maintain_team(request.clone()).await {
                Ok(outcome) if !verifying => return Ok((outcome, false)),
                Ok(mut outcome) => {
                    let confirmed = match operation {
                        TeamOperation::Invite => {
                            outcome.invited || outcome.requested || outcome.member.is_some()
                        }
                        TeamOperation::RequestJoin => outcome.requested || outcome.member.is_some(),
                        TeamOperation::Approve | TeamOperation::Accept => {
                            outcome.member.as_ref().is_some_and(|m| m.active)
                        }
                        TeamOperation::Remove | TeamOperation::Leave => outcome.member.is_none(),
                        TeamOperation::MergePersonal => true,
                        _ => false,
                    };
                    if confirmed {
                        // The read may have used the mother instead of the original child.
                        outcome.session = None;
                        return Ok((outcome, true));
                    }
                }
                Err(error) if error.kind() == ProviderAdminErrorKind::Ambiguous && !verifying => {
                    if attempt == timing.retry_count {
                        return Err(map_provider_error(error, "team maintenance"));
                    }
                    verifying = true;
                    match operation {
                        TeamOperation::MergePersonal => {
                            request.operation = TeamOperation::VerifyMergePersonal
                        }
                        TeamOperation::Invite
                        | TeamOperation::RequestJoin
                        | TeamOperation::Approve
                        | TeamOperation::Accept
                        | TeamOperation::Remove
                        | TeamOperation::Leave => {
                            request.operation = TeamOperation::Inspect;
                            request.login = mother.clone();
                        }
                        _ => return Err(map_provider_error(error, "team maintenance")),
                    }
                }
                Err(error)
                    if error.kind() == ProviderAdminErrorKind::BadGateway
                        && attempt < timing.retry_count => {}
                Err(error) => return Err(map_provider_error(error, "team maintenance")),
            }
        }
        Err(AdminError::conflict("操作结果尚未确认，请核实后继续"))
    }
}

struct StepUpdate {
    step: TeamStep,
    waiting_message: Option<&'static str>,
    member_id: Option<String>,
    revision: Option<u64>,
    pool_account_id: Option<String>,
    snapshot: Option<TeamSnapshot>,
    session: Option<crate::model::relogin_maintenance::WebSession>,
}
impl StepUpdate {
    fn new(step: TeamStep) -> Self {
        Self {
            step,
            waiting_message: None,
            member_id: None,
            revision: None,
            pool_account_id: None,
            snapshot: None,
            session: None,
        }
    }
}
fn upstream_mutation(step: TeamStep) -> bool {
    matches!(
        step,
        TeamStep::Invite
            | TeamStep::RequestJoin
            | TeamStep::Approve
            | TeamStep::Accept
            | TeamStep::Remove
            | TeamStep::MergePersonal
    )
}
fn has_effect(step: TeamStep) -> bool {
    upstream_mutation(step) || matches!(step, TeamStep::Push | TeamStep::ApplyQuality)
}
fn step_label(step: TeamStep) -> &'static str {
    match step {
        TeamStep::Inspect => "核实成员",
        TeamStep::Invite => "发送邀请",
        TeamStep::RequestJoin => "申请入队",
        TeamStep::Approve => "批准申请",
        TeamStep::Accept => "接受邀请",
        TeamStep::Verify => "核实入队",
        TeamStep::Remove => "移出团队",
        TeamStep::VerifyAbsent => "核实移出",
        TeamStep::MergePersonal => "合并个人空间",
        TeamStep::VerifyMergePersonal => "核实个人空间合并",
        TeamStep::AwaitRemoval => "确认是否移出",
        TeamStep::InspectRemoval => "核对移出成员",
        TeamStep::Authorize => "原生授权",
        TeamStep::Push => "按模板入池",
        TeamStep::ApplyQuality => "应用质量模板",
        TeamStep::Done => "完成",
    }
}

impl DefaultReloginService {
    fn team_source_egress(
        &self,
        child: &ReloginEntry,
        matches: &[&AccountRecord],
        config: &ReloginTemplateConfig,
    ) -> Result<ReloginImportEgress, AdminError> {
        let account = egress::route_account(child, matches)?
            .ok_or_else(|| AdminError::conflict("未找到原工作区"))?;
        let state = self
            .provider
            .relogin_egress_state()
            .map_err(|error| map_provider_error(error, "relogin egress"))?;
        let mut result = None;
        for row in matches
            .iter()
            .filter(|row| row.upstream_user_id == account.upstream_user_id)
        {
            if row.outbound_proxy.is_some() && row.outbound_proxy_id.is_none() {
                return Err(AdminError::conflict(
                    "原账号代理没有可继承的绑定，请先统一账号出口",
                ));
            }
            let mut route = ReloginImportEgress {
                credential_proxy_id: row.credential_proxy_id.clone(),
                proxy_id: row.outbound_proxy_id.clone(),
                request_proxy_source: Some(row.request_proxy_source),
                ..Default::default()
            };
            if let Some(state) = &state {
                let id = ProviderAccountId::new(row.id.clone())
                    .map_err(|_| AdminError::invalid("账号标识无效"))?;
                route.mode = Some(
                    *state
                        .account_overrides
                        .get(&id)
                        .ok_or_else(|| AdminError::conflict("账号出口配置已变化，请刷新后重试"))?,
                );
            }
            if result.as_ref().is_some_and(|previous| previous != &route) {
                return Err(AdminError::conflict(
                    "同一账号的工作区出口不同，请先在账号管理中批量统一出口",
                ));
            }
            result = Some(route);
        }
        let route = result.ok_or_else(|| AdminError::conflict("未找到原工作区"))?;
        if (!inherits_business_proxy(config) && config.outbound_proxy_id != route.proxy_id)
            || config
                .credential_proxy_id
                .as_ref()
                .is_some_and(|id| id != &route.credential_proxy_id)
            || config
                .request_proxy_source
                .is_some_and(|source| Some(source) != route.request_proxy_source)
            || config
                .egress_mode
                .is_some_and(|mode| mode != route.mode.flatten())
        {
            return Err(AdminError::conflict(
                "入池出口与已有账号不同，请保留原设置或先统一账号出口",
            ));
        }
        Ok(route)
    }

    async fn team_enroll(
        &self,
        batch: &TeamBatch,
        item: &TeamItem,
        child: &mut ReloginEntry,
        pool: &[AccountRecord],
    ) -> Result<StepUpdate, AdminError> {
        let enrollment = batch
            .enrollment
            .as_ref()
            .ok_or_else(|| AdminError::conflict("缺少入池设置"))?;
        if item.step == TeamStep::ApplyQuality {
            let id = item
                .pool_account_id
                .as_ref()
                .ok_or_else(|| AdminError::conflict("缺少已入池账号记录"))?;
            let id = ProviderAccountId::new(id.clone())
                .map_err(|_| AdminError::invalid("入池账号 ID 不合法"))?;
            let account = pool
                .iter()
                .find(|a| a.id == id.as_str())
                .ok_or_else(|| AdminError::conflict("已入池账号不存在"))?;
            let credential = child
                .credential
                .as_ref()
                .ok_or_else(|| AdminError::conflict("缺少已验证的入池身份"))?;
            if account.upstream_user_id.as_deref() != Some(&credential.user_id)
                || account.upstream_account_id.as_deref() != Some(&batch.workspace_id)
            {
                return Err(AdminError::conflict("已入池账号身份已变化，未应用模板"));
            }
            if let Some(selection) = &enrollment.quality_template {
                let quality = self
                    .quality_ops
                    .as_ref()
                    .ok_or_else(|| AdminError::unavailable("账号已入池，但质量模板服务不可用"))?;
                let current = quality
                    .templates()
                    .await?
                    .into_iter()
                    .find(|template| template.id == selection.id)
                    .ok_or_else(|| {
                        AdminError::conflict(
                            "账号已入池，但所选质量模板已删除，可停止后续模板应用再重新选择",
                        )
                    })?;
                let selection = crate::model::quality_ops::QualityTemplateSelection {
                    id: current.id,
                    revision: current.revision,
                };
                let outcomes = quality
                    .apply_template_to_accounts(
                        &selection,
                        std::slice::from_ref(&id),
                        &batch.context,
                    )
                    .await?;
                if outcomes.len() != 1 || outcomes.iter().any(|o| !o.success) {
                    return Err(AdminError::conflict(
                        "账号已入池，但质量模板应用未完成，请核对",
                    ));
                }
            }
            return Ok(StepUpdate::new(TeamStep::Done));
        }
        if item.step == TeamStep::Authorize {
            let request = self
                .login_request(child, pool, Some(batch.workspace_id.clone()))
                .await?;
            let credential = self
                .provider
                .relogin(request)
                .await
                .map_err(|e| map_provider_error(e, "team authorization"))?;
            if credential.workspace_id != batch.workspace_id
                || !credential.email.eq_ignore_ascii_case(&child.email)
                || credential.user_id.is_empty()
                || pool.iter().any(|a| {
                    a.email
                        .as_ref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(&child.email))
                        && a.upstream_user_id
                            .as_ref()
                            .is_some_and(|id| id != &credential.user_id)
                })
            {
                return Err(AdminError::conflict("授权身份或目标工作区不符，未入池"));
            }
            child.maintenance.session = credential
                .web_session
                .clone()
                .or_else(|| child.maintenance.session.clone());
            // This authorization owns a new history record, never the previous
            // workspace's push result. No pooled account is changed here.
            child.target = pool
                .iter()
                .find(|account| {
                    account.provider_kind.as_str() == "openai"
                        && account.authentication_kind == "oauth"
                        && account.upstream_account_id.as_deref() == Some(&batch.workspace_id)
                        && account.upstream_user_id.as_deref() == Some(&credential.user_id)
                })
                .map(ReloginTarget::from_account)
                .transpose()?;
            child.selected_workspace_id = Some(batch.workspace_id.clone());
            child.synced_at = None;
            child.begin_attempt();
            if let Some(attempt) = &mut child.last_attempt {
                attempt.source = ReloginAttemptSource::Enrollment;
                attempt.push_result = ReloginPushResult::Pending;
            }
            child.credential = Some(credential);
            child.status = ReloginStatus::Ready;
            child.message = "团队授权完成，等待按模板入池".into();
            self.save(child).await?;
            let mut update = StepUpdate::new(TeamStep::Push);
            update.revision = Some(child.revision);
            return Ok(update);
        }
        let credential = child
            .credential
            .clone()
            .filter(|c| {
                c.workspace_id == batch.workspace_id
                    && c.email.eq_ignore_ascii_case(&child.email)
                    && c.expires_at > Utc::now()
            })
            .ok_or_else(|| AdminError::conflict("已验证凭据不存在或过期，请重新授权"))?;
        // Identity, not email, is the create-only key. Existing workspaces are untouched.
        let existing = pool.iter().find(|a| {
            a.upstream_account_id.as_deref() == Some(&batch.workspace_id)
                && a.upstream_user_id.as_deref() == Some(&credential.user_id)
                && a.provider_kind.as_str() == "openai"
                && a.authentication_kind == "oauth"
        });
        let id = if let Some(account) = existing {
            ProviderAccountId::new(account.id.clone())
                .map_err(|_| AdminError::internal("账号 ID 不合法"))?
        } else {
            let mut resolved = enrollment.clone();
            if let Some(route) = &child.maintenance.import_egress {
                inherit_egress(&mut resolved.config, route);
            }
            let settings = resolved.settings()?;
            self.store()?
                .validate_template_references(&resolved.config)
                .await
                .map_err(store_error)?;
            child.status = ReloginStatus::Pushing;
            self.save(child).await?;
            let result = self
                .openai
                .import_new_workspace_document(ImportCredentials {
                    outbound_proxy_id: resolved.config.outbound_proxy_id,
                    settings: Some(settings),
                    context: batch.context.clone(),
                    document: ProviderDocument::new(OpaqueProviderData::new(
                        credential.document.clone(),
                    )),
                })
                .await?;
            if result.credential_ids.len() != 1 {
                return Err(AdminError::internal("入池结果数量不符，请核实"));
            }
            result.credential_ids[0].clone()
        };
        let account = self
            .accounts
            .credential_details(self.provider.provider_kind(), &id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| AdminError::conflict("入池后账号不存在，请核实"))?
            .credential;
        if account.upstream_account_id.as_deref() != Some(&batch.workspace_id)
            || account.upstream_user_id.as_deref() != Some(&credential.user_id)
        {
            return Err(AdminError::conflict("入池身份不符，请核实"));
        }
        child.status = ReloginStatus::Ready;
        child.message = if existing.is_some() {
            "目标工作区已在池中，未重复创建"
        } else {
            "团队账号已入池"
        }
        .into();
        child.target = Some(ReloginTarget::from_account(&account)?);
        child.preferred_workspace_id = Some(batch.workspace_id.clone());
        child.selected_workspace_id = Some(batch.workspace_id.clone());
        child.synced_at = Some(Utc::now());
        child.enrollment = None;
        child.manual_push_context = None;
        self.save(child).await?;
        let mut update = StepUpdate::new(if enrollment.quality_template.is_some() {
            TeamStep::ApplyQuality
        } else {
            TeamStep::Done
        });
        update.revision = Some(child.revision);
        update.pool_account_id = Some(id.to_string());
        Ok(update)
    }
}

pub(super) fn has_enrollment_work(entry: &ReloginEntry) -> bool {
    entry.enrollment.is_some()
        || entry
            .enrollment_plan
            .as_ref()
            .is_some_and(|p| p.state.waiting())
}

pub(super) fn reserved_by_other_team(
    entries: &[ReloginEntry],
    owner_id: &str,
    email: &str,
) -> bool {
    if super::seat_recovery::reserved(entries, email) {
        return true;
    }
    entries.iter().filter(|e| e.id != owner_id).any(|entry| {
        entry.maintenance.team.batch.as_ref().is_some_and(|batch| {
            (batch.status.active() || needs_followup(batch))
                && (entry.email == email
                    || batch.items.iter().any(|item| {
                        item.email == email && item.status != TeamTaskStatus::Succeeded
                    }))
        })
    })
}
