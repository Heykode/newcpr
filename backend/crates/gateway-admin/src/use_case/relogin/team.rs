//! Persistent, explicit team operations on the existing relogin worker.
use super::*;
use crate::model::team_maintenance::*;
use std::collections::BTreeSet;

pub(super) fn lock_emails(entry: &ReloginEntry) -> Vec<String> {
    let mut emails = BTreeSet::from([entry.email.clone()]);
    if let Some(batch) = &entry.maintenance.team.batch {
        for item in &batch.items {
            if item.entry_id.is_some() && item.status.active() {
                emails.insert(item.email.clone());
            }
        }
    }
    emails.into_iter().collect()
}

pub(super) fn interrupt(entry: &mut ReloginEntry, message: &str) {
    if let Some(batch) = &mut entry.maintenance.team.batch {
        for item in &mut batch.items {
            if item.status == TeamTaskStatus::Running {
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

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

impl DefaultReloginService {
    pub(super) async fn team_view(&self, id: &str) -> Result<TeamView, AdminError> {
        let entry = self
            .entries()
            .await?
            .into_iter()
            .find(|e| e.id == id)
            .ok_or_else(|| AdminError::not_found("资料不存在"))?;
        Ok(entry.maintenance.team.view(true))
    }

    pub(super) async fn team_profile(
        &self,
        id: &str,
        revision: u64,
        mother: bool,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let gate = self.gate.lock().await;
        let mut entry = self
            .entries()
            .await?
            .into_iter()
            .find(|e| e.id == id)
            .ok_or_else(|| AdminError::not_found("资料不存在"))?;
        if entry.revision != revision
            || entry.maintenance.busy()
            || entry.status.active()
            || gate.active.contains_key(&entry.email)
        {
            return Err(AdminError::conflict("资料已变化或存在活动任务，请刷新"));
        }
        self.store()?
            .record_maintenance(id, None, context)
            .await
            .map_err(store_error)?;
        if !mother && !entry.maintenance.team.holds.is_empty() {
            return Err(AdminError::conflict("请先处理该母号的离队保护记录"));
        }
        entry.maintenance.team.mother = mother;
        self.save(&mut entry).await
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
        if command.action != TeamAction::Refresh
            && (command.targets.is_empty() || command.targets.len() > MAX_BATCH)
        {
            return Err(AdminError::invalid("请选择 1–500 个目标"));
        }
        if command.action != TeamAction::Refresh
            && command.confirm.as_deref() != Some("maintain_team")
        {
            return Err(AdminError::invalid("请确认所选团队和账号的操作"));
        }
        if (command.action == TeamAction::Refresh && !command.targets.is_empty())
            || (command.action == TeamAction::MergePersonal && command.targets.len() != 1)
        {
            return Err(AdminError::invalid(
                "刷新不选择子号；个人空间合并一次只确认一个账号",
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
        if mother.maintenance.team.holds.len() > 5000 {
            return Err(AdminError::conflict("维护保护记录过多，请先核实处理"));
        }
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
            .is_some_and(|b| b.status == TeamTaskStatus::Uncertain)
        {
            return Err(AdminError::conflict("上次团队操作待核实，请先继续核实"));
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
                    || has_enrollment_work(child)
                    || child.maintenance.blocks_login()
                    || child.status.active()
                    || child.status == ReloginStatus::Uncertain
                    || gate.active.contains_key(&child.email)
                {
                    return Err(AdminError::conflict("子号资料已变化或有未完成任务"));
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
                if !snapshot
                    .members
                    .iter()
                    .any(|m| Some(&m.id) == target.member_id.as_ref() && m.email == email)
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
            if command.action == TeamAction::MergePersonal
                && target
                    .source_workspace_id
                    .as_deref()
                    .is_none_or(|v| !identifier(v) || v == command.workspace_id)
            {
                return Err(AdminError::invalid("请选择明确的个人空间来源"));
            }
            items.push(TeamItem {
                drain_targets: Vec::new(),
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
        if command.action == TeamAction::Refresh {
            items = vec![TeamItem {
                drain_targets: Vec::new(),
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
            action: command.action,
            workspace_id: command.workspace_id,
            seat_type: command.seat_type,
            status: TeamTaskStatus::Queued,
            items,
            enrollment: command.enrollment,
            context: context.clone(),
            created_at: Utc::now(),
        });
        self.save(&mut mother).await
    }

    pub(super) async fn team_control(
        &self,
        id: &str,
        revision: u64,
        resume: bool,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        let mut mother = entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| AdminError::not_found("母号不存在"))?;
        if mother.revision != revision {
            return Err(AdminError::conflict("资料已变化，请刷新"));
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
                if item.status == TeamTaskStatus::Succeeded {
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
                    item.revision = Some(child.revision);
                }
                // All resumed operations first reconcile the real membership.
                item.step = match item.step {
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
            batch.status = TeamTaskStatus::Queued;
        } else {
            if let Some(batch) = &mut mother.maintenance.team.batch {
                for item in &mut batch.items {
                    if item.step == TeamStep::ApplyQuality
                        && item.status != TeamTaskStatus::Succeeded
                    {
                        item.status = TeamTaskStatus::Cancelled;
                        item.message = "已停止后续模板应用，已入池账号保留".into();
                    }
                }
            }
            interrupt(&mut mother, "操作已停止，当前步骤需核实");
            if let Some(active) = gate.active.get(&mother.email) {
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
                interrupt(entry, error.message());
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
        let locked = lock_emails(&mother);
        let result = self
            .execute_team_inner(&mut mother, request, &cancellation, shutdown)
            .await;
        let mut gate = self.gate.lock().await;
        for email in locked {
            gate.active.remove(&email);
        }
        result
    }

    async fn execute_team_inner(
        &self,
        mother: &mut ReloginEntry,
        mut request: ReloginRequest,
        cancellation: &CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        loop {
            let Some(batch) = mother.maintenance.team.batch.clone() else {
                return Ok(());
            };
            let Some(index) = batch.items.iter().position(|i| i.status.active()) else {
                let batch = mother.maintenance.team.batch.as_mut().unwrap();
                batch.status = if batch
                    .items
                    .iter()
                    .any(|i| i.status == TeamTaskStatus::Uncertain)
                {
                    TeamTaskStatus::Uncertain
                } else if batch
                    .items
                    .iter()
                    .any(|i| i.status != TeamTaskStatus::Succeeded)
                {
                    TeamTaskStatus::Failed
                } else {
                    TeamTaskStatus::Succeeded
                };
                return self.save(mother).await;
            };
            if cancellation.is_cancelled()
                || shutdown.is_cancelled()
                || self.store()?.settings().await.map_err(store_error)?.paused
            {
                let current = self
                    .entries()
                    .await?
                    .into_iter()
                    .find(|e| e.id == mother.id);
                if current
                    .as_ref()
                    .is_some_and(|e| e.revision == mother.revision)
                {
                    interrupt(mother, "任务已中断，请核实后继续");
                    self.save(mother).await?;
                }
                return Ok(());
            }
            let item = batch.items[index].clone();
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
            let _gate = self.gate.lock().await;
            let current = self
                .entries()
                .await?
                .into_iter()
                .find(|e| e.id == mother.id);
            if current
                .as_ref()
                .is_none_or(|e| e.revision != mother.revision)
            {
                return Ok(());
            }
            let target = &mut mother.maintenance.team.batch.as_mut().unwrap().items[index];
            match outcome {
                Ok(update) => {
                    target.step = update.step;
                    if let Some(targets) = update.drain_targets {
                        target.drain_targets = targets;
                    }
                    target.member_id = update.member_id.or_else(|| target.member_id.clone());
                    target.revision = update.revision.or(target.revision);
                    target.pool_account_id = update
                        .pool_account_id
                        .or_else(|| target.pool_account_id.clone());
                    target.status = if update.step == TeamStep::Done {
                        TeamTaskStatus::Succeeded
                    } else {
                        TeamTaskStatus::Queued
                    };
                    target.message = if update.step == TeamStep::Done {
                        "已完成".into()
                    } else {
                        format!("等待{}", step_label(update.step))
                    };
                    if let Some(snapshot) = update.snapshot {
                        mother.maintenance.team.snapshot = Some(snapshot);
                    }
                    if let Some(session) = update.session {
                        request.web_session = Some(session.clone());
                        mother.maintenance.session = Some(session);
                    }
                }
                Err(error) => {
                    target.status = if has_effect(item.step) {
                        TeamTaskStatus::Uncertain
                    } else {
                        TeamTaskStatus::Failed
                    };
                    target.message = error.message().to_owned();
                }
            }
            let item = &mother.maintenance.team.batch.as_ref().unwrap().items[index];
            if item.step == TeamStep::Drain {
                let additions: Vec<_> = item
                    .drain_targets
                    .iter()
                    .filter(|target| {
                        !mother
                            .maintenance
                            .team
                            .holds
                            .iter()
                            .any(|hold| hold.target.account_id == target.account_id)
                    })
                    .map(|target| TeamHold {
                        owner: batch.id.clone(),
                        target: target.clone(),
                        email: item.email.clone(),
                        member_id: item.member_id.clone().unwrap_or_default(),
                    })
                    .collect();
                mother.maintenance.team.holds.extend(additions);
            }
            self.save(mother).await?;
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
                self.entries()
                    .await?
                    .into_iter()
                    .find(|e| {
                        &e.id == id && Some(e.revision) == item.revision && e.email == item.email
                    })
                    .ok_or_else(|| AdminError::conflict("子号资料已变化，本次步骤未继续"))?,
            )
        } else {
            None
        };
        if matches!(
            item.step,
            TeamStep::Drain | TeamStep::Remove | TeamStep::MergePersonal
        ) {
            let workspace = if batch.action == TeamAction::MergePersonal {
                item.source_workspace_id.as_deref()
            } else {
                Some(batch.workspace_id.as_str())
            };
            let current: BTreeSet<_> = pool
                .iter()
                .filter(|a| {
                    a.provider_kind.as_str() == "openai"
                        && a.authentication_kind == "oauth"
                        && a.email
                            .as_ref()
                            .is_some_and(|e| e.eq_ignore_ascii_case(&item.email))
                        && a.upstream_account_id.as_deref() == workspace
                })
                .map(|a| a.id.as_str())
                .collect();
            let frozen: BTreeSet<_> = item
                .drain_targets
                .iter()
                .map(|t| t.account_id.as_str())
                .collect();
            if current != frozen
                || item
                    .drain_targets
                    .iter()
                    .any(|target| !pool.iter().any(|a| target.matches_account(a)))
            {
                return Err(AdminError::conflict(
                    "离队关联账号已变化，请重新核实，未执行移出",
                ));
            }
            if item.step != TeamStep::Drain {
                for target in &item.drain_targets {
                    if self
                        .runtime
                        .hold_team_maintenance(
                            &target.account_id,
                            hold_owner(mother, target, &batch.id),
                        )
                        .await
                        .map_err(store_error)?
                        != 0
                    {
                        return Err(AdminError::conflict("目标账号仍有在途请求，未执行移出"));
                    }
                }
            }
        }
        if child
            .as_ref()
            .is_some_and(|c| matching_accounts(c, &pool).is_empty())
            && let Some(enrollment) = &batch.enrollment
        {
            child.as_mut().unwrap().maintenance.import_egress =
                Some(crate::model::relogin_maintenance::ReloginImportEgress {
                    credential_proxy_id: enrollment.config.credential_proxy_id.clone().flatten(),
                    proxy_id: enrollment.config.outbound_proxy_id.clone(),
                    mode: enrollment.config.egress_mode,
                });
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
        if item.step == TeamStep::Drain {
            return self.team_drain(mother, batch, item, &pool).await;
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
            TeamStep::Inspect | TeamStep::Verify | TeamStep::VerifyAbsent => TeamOperation::Inspect,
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
        let outcome = self
            .provider
            .maintain_team(TeamRequest {
                login,
                operation,
                workspace_id: batch.workspace_id.clone(),
                email: Some(item.email.clone()),
                member_id: item.member_id.clone(),
                seat_type: batch.seat_type.clone(),
                source_workspace_id: item.source_workspace_id.clone(),
            })
            .await
            .map_err(|e| map_provider_error(e, "team maintenance"))?;
        let member = outcome.member.as_ref();
        if let Some(member) = member {
            if !member.email.eq_ignore_ascii_case(&item.email)
                || !identifier(&member.id)
                || item.member_id.as_ref().is_some_and(|id| id != &member.id)
            {
                return Err(AdminError::conflict("成员身份与所选目标不符"));
            }
            if matches!(batch.action, TeamAction::Kick | TeamAction::Leave)
                && (member.email.eq_ignore_ascii_case(&mother.email)
                    || !matches!(member.role.as_str(), "standard-user" | "member" | "user"))
            {
                return Err(AdminError::conflict("目标可能为所有者或管理员，不执行移出"));
            }
        }
        let next = match item.step {
            TeamStep::Inspect if batch.action == TeamAction::Refresh => TeamStep::Done,
            TeamStep::Inspect => match batch.action {
                TeamAction::Kick | TeamAction::Leave => {
                    if member.is_some() {
                        TeamStep::Drain
                    } else {
                        TeamStep::Done
                    }
                }
                TeamAction::MergePersonal => {
                    if member.is_some_and(|m| m.active) {
                        TeamStep::Drain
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
                    if batch.enrollment.is_some() {
                        TeamStep::Authorize
                    } else {
                        TeamStep::Done
                    }
                } else {
                    return Err(AdminError::conflict("尚未确认成员已加入，请稍后核实再继续"));
                }
            }
            TeamStep::Remove => TeamStep::VerifyAbsent,
            TeamStep::VerifyAbsent => {
                if member.is_none() {
                    TeamStep::Done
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
        update.member_id = member.map(|m| m.id.clone());
        update.snapshot = outcome.snapshot;
        if next == TeamStep::Drain && item.drain_targets.is_empty() {
            let workspace = if batch.action == TeamAction::MergePersonal {
                item.source_workspace_id.as_deref()
            } else {
                Some(batch.workspace_id.as_str())
            };
            update.drain_targets = Some(
                pool.iter()
                    .filter(|a| {
                        a.provider_kind.as_str() == "openai"
                            && a.authentication_kind == "oauth"
                            && a.email
                                .as_ref()
                                .is_some_and(|e| e.eq_ignore_ascii_case(&item.email))
                            && a.upstream_account_id.as_deref() == workspace
                    })
                    .map(ReloginTarget::from_account)
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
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
}

struct StepUpdate {
    step: TeamStep,
    drain_targets: Option<Vec<ReloginTarget>>,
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
            drain_targets: None,
            member_id: None,
            revision: None,
            pool_account_id: None,
            snapshot: None,
            session: None,
        }
    }
}
fn has_effect(step: TeamStep) -> bool {
    matches!(
        step,
        TeamStep::Invite
            | TeamStep::RequestJoin
            | TeamStep::Approve
            | TeamStep::Accept
            | TeamStep::Remove
            | TeamStep::MergePersonal
            | TeamStep::Push
            | TeamStep::ApplyQuality
    )
}
fn step_label(step: TeamStep) -> &'static str {
    match step {
        TeamStep::Inspect => "核实成员",
        TeamStep::Invite => "发送邀请",
        TeamStep::RequestJoin => "申请入队",
        TeamStep::Approve => "批准申请",
        TeamStep::Accept => "接受邀请",
        TeamStep::Verify => "核实入队",
        TeamStep::Drain => "等待在途请求结束",
        TeamStep::Remove => "移出团队",
        TeamStep::VerifyAbsent => "核实移出",
        TeamStep::MergePersonal => "合并个人空间",
        TeamStep::VerifyMergePersonal => "核实个人空间合并",
        TeamStep::Authorize => "原生授权",
        TeamStep::Push => "按模板入池",
        TeamStep::ApplyQuality => "应用质量模板",
        TeamStep::Done => "完成",
    }
}

impl DefaultReloginService {
    async fn team_drain(
        &self,
        mother: &ReloginEntry,
        batch: &TeamBatch,
        item: &TeamItem,
        pool: &[AccountRecord],
    ) -> Result<StepUpdate, AdminError> {
        if item
            .drain_targets
            .iter()
            .any(|target| !pool.iter().any(|a| target.matches_account(a)))
        {
            return Err(AdminError::conflict(
                "离队目标账号身份已变化，请核对维护保护",
            ));
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(240);
        loop {
            let mut active = 0u64;
            for target in &item.drain_targets {
                active = active.saturating_add(
                    self.runtime
                        .hold_team_maintenance(
                            &target.account_id,
                            hold_owner(mother, target, &batch.id),
                        )
                        .await
                        .map_err(store_error)?,
                );
            }
            if active == 0 {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(AdminError::conflict(
                    "在途请求尚未结束，保留维护保护，请稍后继续",
                ));
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        Ok(StepUpdate::new(
            if batch.action == TeamAction::MergePersonal {
                TeamStep::MergePersonal
            } else {
                TeamStep::Remove
            },
        ))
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
            let settings = enrollment.settings()?;
            self.store()?
                .validate_template_references(&enrollment.config)
                .await
                .map_err(store_error)?;
            child.status = ReloginStatus::Pushing;
            self.save(child).await?;
            let result = self
                .openai
                .import_new_workspace_document(ImportCredentials {
                    outbound_proxy_id: enrollment.config.outbound_proxy_id.clone(),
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

impl DefaultReloginService {
    pub(super) async fn release_team_holds(
        &self,
        id: &str,
        revision: u64,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let owner = Arc::new(());
        let cancellation = CancellationToken::new();
        let (mut mother, request) = {
            let mut gate = self.gate.lock().await;
            let mut mother = self
                .entries()
                .await?
                .into_iter()
                .find(|e| e.id == id)
                .ok_or_else(|| AdminError::not_found("母号不存在"))?;
            if mother.revision != revision
                || mother.maintenance.busy()
                || mother.status.active()
                || mother.status == ReloginStatus::Uncertain
                || gate.active.contains_key(&mother.email)
            {
                return Err(AdminError::conflict("母号已有活动操作或资料变化"));
            }
            let settings = self.store()?.settings().await.map_err(store_error)?;
            if settings.paused || gate.load() >= settings.concurrency {
                return Err(AdminError::conflict("维护队列暂停或繁忙"));
            }
            let request = self
                .login_request(&mother, &self.pool().await?, None)
                .await?;
            self.store()?
                .record_maintenance(id, None, context)
                .await
                .map_err(store_error)?;
            self.save(&mut mother).await?;
            gate.active.insert(
                mother.email.clone(),
                ActiveLogin {
                    counts_slot: true,
                    cancellation: cancellation.clone(),
                    owner: Arc::downgrade(&owner),
                },
            );
            (mother, request)
        };
        let result = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(240);
            for hold in mother.maintenance.team.holds.clone() {
                if tokio::time::Instant::now() >= deadline {
                    return Err(AdminError::unavailable(
                        "本轮核实时间已到，剩余保护保留，可再次核实",
                    ));
                }
                if cancellation.is_cancelled() {
                    return Err(AdminError::conflict("解除保护已停止"));
                }
                let pool = self.pool().await?;
                if let Some(account) = pool.iter().find(|a| a.id == hold.target.account_id) {
                    if !hold.target.matches_account(account) {
                        return Err(AdminError::conflict("受保护账号身份已变化，请人工核实"));
                    }
                    let outcome = tokio::time::timeout(
                        (deadline - tokio::time::Instant::now())
                            .min(std::time::Duration::from_secs(90)),
                        self.provider.maintain_team(TeamRequest {
                            login: request.clone(),
                            operation: TeamOperation::Inspect,
                            workspace_id: hold.target.workspace_id.clone(),
                            email: Some(hold.email.clone()),
                            member_id: None,
                            seat_type: "default".into(),
                            source_workspace_id: None,
                        }),
                    )
                    .await
                    .map_err(|_| AdminError::unavailable("成员核实超时，保留维护保护"))?
                    .map_err(|e| map_provider_error(e, "team release verification"))?;
                    if outcome
                        .member
                        .is_none_or(|m| !m.active || !m.email.eq_ignore_ascii_case(&hold.email))
                    {
                        continue;
                    }
                }
                let _gate = self.gate.lock().await;
                if cancellation.is_cancelled()
                    || self
                        .entries()
                        .await?
                        .into_iter()
                        .find(|e| e.id == id)
                        .is_none_or(|e| e.revision != mother.revision)
                {
                    return Err(AdminError::conflict("资料已变化，停止解除保护"));
                }
                self.runtime
                    .release_team_maintenance(&hold.target.account_id, &hold.owner)
                    .await
                    .map_err(store_error)?;
                mother.maintenance.team.holds.retain(|h| {
                    h.target.account_id != hold.target.account_id || h.owner != hold.owner
                });
                self.save(&mut mother).await?;
            }
            Ok(())
        }
        .await;
        self.gate.lock().await.active.remove(&mother.email);
        result
    }
}

fn has_enrollment_work(entry: &ReloginEntry) -> bool {
    entry.enrollment.is_some()
        || entry
            .enrollment_plan
            .as_ref()
            .is_some_and(|p| p.state.waiting())
}

fn reserved_by_other_team(entries: &[ReloginEntry], owner_id: &str, email: &str) -> bool {
    entries.iter().filter(|e| e.id != owner_id).any(|entry| {
        entry.maintenance.team.batch.as_ref().is_some_and(|batch| {
            (batch.status.active() || batch.status == TeamTaskStatus::Uncertain)
                && (entry.email == email
                    || batch.items.iter().any(|item| {
                        item.email == email && item.status != TeamTaskStatus::Succeeded
                    }))
        })
    })
}

fn hold_owner<'a>(mother: &'a ReloginEntry, target: &ReloginTarget, fallback: &'a str) -> &'a str {
    mother
        .maintenance
        .team
        .holds
        .iter()
        .find(|hold| hold.target.account_id == target.account_id)
        .map(|hold| hold.owner.as_str())
        .unwrap_or(fallback)
}
