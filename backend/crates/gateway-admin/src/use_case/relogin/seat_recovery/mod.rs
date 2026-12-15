//! 席位恢复任务的预约、控制与短步骤调度。
use super::team::has_enrollment_work;
use super::*;
use crate::model::{seat_recovery::*, team_desk::DeskRequest, team_maintenance::*};
use std::collections::BTreeSet;

mod preparation;
mod steps;
pub(super) use preparation::next;

pub(super) fn reserved(entries: &[ReloginEntry], email: &str) -> bool {
    entries.iter().any(|e| {
        e.maintenance
            .team
            .recovery
            .tasks
            .iter()
            .any(|t| t.unfinished() && t.email.eq_ignore_ascii_case(email))
    })
}

pub(super) fn lock_keys(entry: &ReloginEntry) -> Vec<String> {
    let mut keys = vec![entry.email.clone()];
    if let Some(task) = entry
        .maintenance
        .team
        .recovery
        .tasks
        .iter()
        .find(|t| t.status == RecoveryStatus::Running)
    {
        keys.push(task.email.clone());
        keys.push(format!("team:{}", task.workspace_id));
    }
    keys
}

pub(super) fn interrupted(entry: &mut ReloginEntry) -> bool {
    let mut changed = false;
    for task in &mut entry.maintenance.team.recovery.tasks {
        if task.status == RecoveryStatus::Running {
            task.status = RecoveryStatus::Queued;
            task.record("任务中断，继续前先核实上游状态");
            changed = true;
        }
    }
    changed
}

impl DefaultReloginService {
    pub(super) async fn recovery_command(
        &self,
        request: DeskRequest,
        context: &MutationContext,
    ) -> Result<serde_json::Value, AdminError> {
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        if let DeskRequest::RecoveryTasks {
            id,
            workspace_id,
            offset,
            active,
        } = &request
        {
            let mut tasks: Vec<_> = entries
                .iter()
                .filter(|e| id.as_ref().is_none_or(|id| e.id == *id))
                .flat_map(|e| {
                    e.maintenance
                        .team
                        .recovery
                        .tasks
                        .iter()
                        .map(move |t| (e, t))
                })
                .filter(|(_, t)| {
                    workspace_id.as_ref().is_none_or(|id| t.workspace_id == *id)
                        && (!active || t.unfinished())
                })
                .collect();
            tasks.sort_by(|(_, a), (_, b)| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            let rows: Vec<_> = tasks.into_iter().skip(*offset as usize).take(51).map(|(e, t)| {
                let mut task = t.clone();
                task.events.clear();
                serde_json::json!({"motherId":e.id,"motherEmail":e.email,"revision":e.revision,"task":task})
            }).collect();
            return Ok(serde_json::json!(rows));
        }
        if let DeskRequest::RecoverySettings { id } = &request {
            let entry = entries
                .iter()
                .find(|e| e.id == *id)
                .ok_or_else(|| AdminError::not_found("母号资料不存在"))?;
            return Ok(
                serde_json::json!({"revision":entry.revision,"settings":entry.maintenance.team.recovery.settings}),
            );
        }
        let request = match request {
            DeskRequest::ControlRecovery {
                id,
                revision,
                task_id,
                operation,
            } => DeskRequest::ControlRecoveries {
                id,
                revision,
                task_ids: vec![task_id],
                operation,
            },
            request => request,
        };
        let (id, revision) = match &request {
            DeskRequest::StartRecovery { id, revision, .. }
            | DeskRequest::ControlRecoveries { id, revision, .. }
            | DeskRequest::SaveRecoverySettings { id, revision, .. } => (id, revision),
            _ => return Err(AdminError::invalid("恢复操作不合法")),
        };
        let mut mother = entries
            .iter()
            .find(|e| &e.id == id)
            .cloned()
            .ok_or_else(|| AdminError::not_found("母号资料不存在"))?;
        if mother.revision != *revision {
            return Err(AdminError::conflict("资料已变化，请刷新后重试"));
        }
        let mut changes = Vec::new();
        let mut cancel_active = false;
        let mut cancel_children = Vec::new();
        match request {
            DeskRequest::SaveRecoverySettings { settings, .. } => {
                if gate.active.contains_key(&mother.email) {
                    return Err(AdminError::conflict("母号正在执行，请稍后保存"));
                }
                mother.maintenance.team.recovery.settings = settings;
            }
            DeskRequest::StartRecovery {
                workspace_id,
                member_ids,
                settings,
                confirm,
                ..
            } => {
                if confirm != "recover_seats" {
                    return Err(AdminError::invalid("请确认自动恢复席位"));
                }
                mother.maintenance.team.recovery.settings = settings.clone();
                if self.store()?.settings().await.map_err(store_error)?.paused
                    || !mother.maintenance.team.mother
                    || mother.maintenance.blocks_login()
                    || mother.status.active()
                    || mother.status == ReloginStatus::Uncertain
                    || has_enrollment_work(&mother)
                    || gate.active.contains_key(&mother.email)
                {
                    return Err(AdminError::conflict("母号未就绪或维护队列已暂停"));
                }
                let snap = mother
                    .maintenance
                    .team
                    .snapshot
                    .as_ref()
                    .filter(|s| {
                        s.workspace_id == workspace_id
                            && mother.maintenance.team.snapshot_error.is_none()
                    })
                    .ok_or_else(|| AdminError::conflict("请先扫描目标工作区临停席位"))?;
                steps::directory(snap)?;
                let reviews = self
                    .store()?
                    .team_desk(DeskRequest::ActiveReviews, context)
                    .await
                    .map_err(store_error)?;
                let reviews = reviews
                    .as_array()
                    .ok_or_else(|| AdminError::conflict("核实任务状态不可用"))?;
                let mut unique = BTreeSet::new();
                if entries
                    .iter()
                    .flat_map(|e| &e.maintenance.team.recovery.tasks)
                    .filter(|t| t.unfinished())
                    .count()
                    + member_ids.len()
                    > 1000
                {
                    return Err(AdminError::conflict("同时未结束的恢复任务最多 1000 个"));
                }
                let pool = self.pool().await?;
                self.login_request(&mother, &pool, Some(workspace_id.clone()))
                    .await?;
                for member_id in member_ids {
                    if !unique.insert(member_id.clone()) {
                        return Err(AdminError::invalid("不能重复选择成员"));
                    }
                    let held = steps::candidate(snap, &member_id, &mother.email)?;
                    if reviews.iter().any(|r| {
                        r.get("email")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| s.eq_ignore_ascii_case(&held.email))
                    }) || team::reserved_by_other_team(&entries, "", &held.email)
                    {
                        return Err(AdminError::conflict("所选成员已有团队或席位核实任务"));
                    }
                    let mut child = entries
                        .iter()
                        .find(|e| e.email.eq_ignore_ascii_case(&held.email))
                        .cloned()
                        .ok_or_else(|| AdminError::conflict("请先导入所选成员的登录资料"))?;
                    if child.maintenance.team.mother
                        || child.maintenance.blocks_login()
                        || child.status.active()
                        || child.status == ReloginStatus::Uncertain
                        || has_enrollment_work(&child)
                        || gate.active.contains_key(&child.email)
                    {
                        return Err(AdminError::conflict("子号有未完成任务或不能用于恢复"));
                    }
                    child.validate_totp()?;
                    self.login_request(&child, &pool, Some(workspace_id.clone()))
                        .await?;
                    let now = Utc::now();
                    let task = RecoveryTask {
                        id: uuid::Uuid::new_v4().to_string(),
                        workspace_id: workspace_id.clone(),
                        entry_id: child.id.clone(),
                        email: child.email.clone(),
                        member_id,
                        settings: settings.clone(),
                        step: RecoveryStep::Prepare,
                        status: RecoveryStatus::Queued,
                        message: "等待恢复".into(),
                        next_at: now,
                        created_at: now,
                        joined_at: None,
                        due_at: None,
                        lane: false,
                        entry_lane: false,
                        entry_ready_at: None,
                        exit_prepared: false,
                        join_sent: false,
                        confirm_sent: false,
                        switch_sent: false,
                        remove_sent: false,
                        retry_mutation: false,
                        flow_id: uuid::Uuid::new_v4().to_string(),
                        mutation_id: uuid::Uuid::new_v4().to_string(),
                        initial_available: None,
                        checks: 0,
                        mutation_started_at: None,
                        manual_remove: None,
                        manual_remove_sent: false,
                        events: Vec::new(),
                    };
                    child.maintenance.recovery_owner = Some(task.id.clone());
                    let expected = Self::advance_entry(&mut child)?;
                    changes.push((child, Some(expected)));
                    mother.maintenance.team.recovery.tasks.push(task);
                }
            }
            DeskRequest::ControlRecoveries {
                task_ids,
                operation,
                ..
            } => {
                if gate.active.contains_key(&mother.email)
                    && !mother.maintenance.team.recovery.tasks.iter().any(|t| {
                        task_ids.contains(&t.id)
                            && (t.status == RecoveryStatus::Running
                                || gate.active.get(&t.email).is_some_and(|job| {
                                    job.preparation_mother.as_deref() == Some(&mother.email)
                                }))
                    })
                {
                    return Err(AdminError::conflict("母号正在执行其他步骤，请稍后操作"));
                }
                for task_id in task_ids {
                    let task = mother
                        .maintenance
                        .team
                        .recovery
                        .tasks
                        .iter_mut()
                        .find(|t| t.id == task_id)
                        .ok_or_else(|| AdminError::not_found("恢复任务不存在"))?;
                    let running = task.status == RecoveryStatus::Running;
                    let preparing = gate
                        .active
                        .get(&task.email)
                        .is_some_and(|job| job.recovery_preparation);
                    if !running
                        && !preparing
                        && gate.active.contains_key(&task.email)
                        && matches!(
                            operation,
                            RecoveryControl::Cancel
                                | RecoveryControl::Delete
                                | RecoveryControl::MotherKick
                                | RecoveryControl::ChildLeave
                        )
                    {
                        return Err(AdminError::conflict(
                            "子号正在执行其他维护，请等待当前步骤结束",
                        ));
                    }
                    let child_email = task.email.clone();
                    match operation {
                        RecoveryControl::Pause if task.unfinished() => {
                            task.status = RecoveryStatus::Paused;
                            task.record("已暂停；已经发出的请求会在继续时核实");
                            cancel_active |= running;
                        }
                        RecoveryControl::Resume | RecoveryControl::Retry
                            if matches!(
                                task.status,
                                RecoveryStatus::Paused | RecoveryStatus::Failed
                            ) =>
                        {
                            if gate.active.contains_key(&mother.email) || preparing {
                                return Err(AdminError::conflict("正在停止上一步，请稍后继续"));
                            }
                            task.retry_mutation = matches!(operation, RecoveryControl::Retry);
                            task.checks = 0;
                            task.exit_prepared = false;
                            if task.retry_mutation {
                                task.step = match task.step {
                                    RecoveryStep::VerifyJoin => RecoveryStep::Confirm,
                                    RecoveryStep::VerifyRelease => RecoveryStep::Remove,
                                    step => step,
                                };
                            }
                            task.status = RecoveryStatus::Queued;
                            task.next_at = task
                                .mutation_started_at
                                .map(|at| {
                                    at + chrono::Duration::seconds(
                                        task.settings.operation_interval_seconds.into(),
                                    )
                                })
                                .unwrap_or_else(Utc::now)
                                .max(Utc::now());
                            task.record("等待核实后继续");
                        }
                        RecoveryControl::MotherKick | RecoveryControl::ChildLeave
                            if task.unfinished() =>
                        {
                            if task.email.eq_ignore_ascii_case(&mother.email) {
                                return Err(AdminError::conflict("不能移出母号"));
                            }
                            let method = if matches!(operation, RecoveryControl::MotherKick) {
                                RecoveryRemove::MotherKick
                            } else {
                                RecoveryRemove::ChildLeave
                            };
                            if task
                                .manual_remove
                                .is_some_and(|existing| existing != method)
                                && task.manual_remove_sent
                            {
                                return Err(AdminError::conflict(
                                    "已发送手动离队请求，请先核实原操作",
                                ));
                            }
                            task.manual_remove = Some(method);
                            task.exit_prepared = false;
                            task.manual_remove_sent |= task.remove_sent;
                            task.step = RecoveryStep::ManualRemove;
                            task.status = RecoveryStatus::Queued;
                            task.checks = 0;
                            task.next_at = task
                                .mutation_started_at
                                .map(|at| {
                                    at + chrono::Duration::seconds(
                                        task.settings.operation_interval_seconds.into(),
                                    )
                                })
                                .unwrap_or_else(Utc::now)
                                .max(Utc::now());
                            task.record("等待手动离队核实；已停止自动换席流程");
                            if let Some(mut child) =
                                entries.iter().find(|e| e.id == task.entry_id).cloned()
                                && child.maintenance.recovery_preparation.is_some()
                            {
                                child.maintenance.recovery_preparation = None;
                                let expected = Self::advance_entry(&mut child)?;
                                changes.push((child, Some(expected)));
                            }
                            cancel_active |= running;
                        }
                        RecoveryControl::Cancel
                            if matches!(
                                task.step,
                                RecoveryStep::Prepare | RecoveryStep::Inspect
                            ) && !running
                                && !task.join_sent
                                && !task.confirm_sent
                                && !task.switch_sent
                                && !task.remove_sent
                                && !task.manual_remove_sent =>
                        {
                            task.status = RecoveryStatus::Cancelled;
                            task.step = RecoveryStep::Done;
                            task.entry_lane = false;
                            task.record("已取消尚未开始的恢复任务");
                            if let Some(mut child) =
                                entries.iter().find(|e| e.id == task.entry_id).cloned()
                                && child.maintenance.recovery_owner.as_deref() == Some(&task.id)
                            {
                                child.maintenance.recovery_owner = None;
                                child.maintenance.recovery_preparation = None;
                                let expected = Self::advance_entry(&mut child)?;
                                changes.push((child, Some(expected)));
                            }
                        }
                        RecoveryControl::Delete => {
                            cancel_active |= running;
                            if let Some(mut child) =
                                entries.iter().find(|e| e.id == task.entry_id).cloned()
                                && child.maintenance.recovery_owner.as_deref() == Some(&task.id)
                            {
                                child.maintenance.recovery_owner = None;
                                child.maintenance.recovery_preparation = None;
                                let expected = Self::advance_entry(&mut child)?;
                                changes.push((child, Some(expected)));
                            }
                            mother
                                .maintenance
                                .team
                                .recovery
                                .tasks
                                .retain(|t| t.id != task_id);
                        }
                        _ => return Err(AdminError::conflict("当前任务状态不支持此操作")),
                    }
                    if matches!(
                        operation,
                        RecoveryControl::Pause
                            | RecoveryControl::Cancel
                            | RecoveryControl::Delete
                            | RecoveryControl::MotherKick
                            | RecoveryControl::ChildLeave
                    ) && (running || preparing)
                    {
                        cancel_children.push(child_email);
                    }
                }
            }
            _ => unreachable!(),
        }
        self.store()?
            .record_maintenance(&mother.id, None, context)
            .await
            .map_err(store_error)?;
        let expected = Self::advance_entry(&mut mother)?;
        changes.push((mother, Some(expected)));
        self.store()?
            .save_batch(&changes)
            .await
            .map_err(store_error)?;
        for email in cancel_children {
            if let Some(active) = gate.active.get(&email) {
                active.cancellation.cancel();
            }
        }
        if cancel_active
            && let Some(active) = gate
                .active
                .get(&changes.last().expect("mother change").0.email)
        {
            active.cancellation.cancel();
        }
        Ok(serde_json::Value::Null)
    }

    pub(super) async fn claim_recovery(
        &self,
        mother: &mut ReloginEntry,
        pool: &[AccountRecord],
        index: usize,
    ) -> Result<Option<ReloginRequest>, AdminError> {
        if mother.maintenance.team.busy()
            || mother.maintenance.busy()
            || mother.status.active()
            || mother.status == ReloginStatus::Uncertain
        {
            return Ok(None);
        }
        let task = &mother.maintenance.team.recovery.tasks[index];
        let login = self
            .login_request(mother, pool, Some(task.workspace_id.clone()))
            .await;
        let task = &mut mother.maintenance.team.recovery.tasks[index];
        match login {
            Ok(request) => {
                if task.entering() {
                    task.entry_lane = true;
                } else if task.step == RecoveryStep::Switch {
                    task.lane = true;
                }
                task.status = RecoveryStatus::Running;
                self.save(mother).await?;
                Ok(Some(request))
            }
            Err(error) => {
                task.status = RecoveryStatus::Failed;
                task.record(error.message());
                self.save(mother).await?;
                Ok(None)
            }
        }
    }

    pub(super) async fn execute_recovery(
        &self,
        mut mother: ReloginEntry,
        mut request: ReloginRequest,
        cancellation: CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        let keys = lock_keys(&mother);
        let index = mother
            .maintenance
            .team
            .recovery
            .tasks
            .iter()
            .position(|t| t.status == RecoveryStatus::Running)
            .ok_or_else(|| AdminError::conflict("恢复任务已变化"))?;
        let mut task = mother.maintenance.team.recovery.tasks[index].clone();
        let entering = task.entering();
        let last_mutation = task.mutation_started_at;
        let result = tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(AdminError::conflict("任务已暂停，继续时核实执行结果")),
            () = shutdown.cancelled() => Err(AdminError::conflict("服务正在停止，继续时核实执行结果")),
            result = tokio::time::timeout(std::time::Duration::from_secs(300), self.recovery_step(&mut mother, &mut request, &mut task, &cancellation)) => {
                result.unwrap_or_else(|_| Err(AdminError::unavailable("恢复步骤超时，请核实后重试")))
            }
        };
        let mut gate = self.gate.lock().await;
        if task.mutation_started_at != last_mutation {
            let delay = task.settings.operation_interval_seconds;
            gate.team_ready.insert(
                task.workspace_id.clone(),
                tokio::time::Instant::now() + std::time::Duration::from_secs(delay.into()),
            );
            task.next_at = task
                .next_at
                .max(Utc::now() + chrono::Duration::seconds(delay.into()));
        }
        for key in keys {
            gate.active.remove(&key);
        }
        let Some(mut current) = self.store()?.entry(&mother.id).await.map_err(store_error)? else {
            return Ok(());
        };
        if current.revision != mother.revision {
            return Ok(());
        }
        let Some(position) = current
            .maintenance
            .team
            .recovery
            .tasks
            .iter()
            .position(|t| t.id == task.id && t.status == RecoveryStatus::Running)
        else {
            return Ok(());
        };
        if let Err(error) = result {
            if shutdown.is_cancelled() {
                task.status = RecoveryStatus::Queued;
                task.record(error.message());
            } else if task.write_pending()
                && matches!(
                    error.kind(),
                    AdminErrorKind::Unavailable
                        | AdminErrorKind::BadGateway
                        | AdminErrorKind::UpstreamResultUnknown
                )
            {
                match steps::pending(&mut task, "上游响应未确认，正在查询实际结果")
                {
                    Ok(()) => task.status = RecoveryStatus::Waiting,
                    Err(error) => {
                        task.status = RecoveryStatus::Failed;
                        task.record(error.message());
                    }
                }
            } else {
                task.status = RecoveryStatus::Failed;
                task.record(error.message());
            }
        } else if task.status == RecoveryStatus::Running {
            task.status = RecoveryStatus::Waiting;
        }
        if task.step == RecoveryStep::Dwell && entering {
            task.entry_lane = false;
            task.entry_ready_at = Some(
                Utc::now() + chrono::Duration::seconds(task.settings.next_interval_seconds.into()),
            );
        }
        let mut changes = Vec::new();
        if !task.unfinished()
            && let Some(mut child) = self
                .store()?
                .entry(&task.entry_id)
                .await
                .map_err(store_error)?
            && child.maintenance.recovery_owner.as_deref() == Some(&task.id)
        {
            child.maintenance.recovery_owner = None;
            let expected = Self::advance_entry(&mut child)?;
            changes.push((child, Some(expected)));
        }
        current.maintenance.team.recovery.tasks[position] = task;
        let expected = Self::advance_entry(&mut current)?;
        changes.push((current, Some(expected)));
        self.store()?
            .save_batch(&changes)
            .await
            .map_err(store_error)
    }
}
