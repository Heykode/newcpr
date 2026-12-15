//! 子号登录准备单独占用执行槽，不锁住母号和工作区席位通道。
use super::*;

pub(in crate::use_case::relogin) fn next(
    entries: &[ReloginEntry],
    mother: &ReloginEntry,
    now: chrono::DateTime<Utc>,
) -> Option<usize> {
    mother
        .maintenance
        .team
        .recovery
        .tasks
        .iter()
        .position(|task| {
            task.runnable(now)
                && !task.preparing()
                && entries
                    .iter()
                    .all(|entry| entry.maintenance.team.recovery.allows(task, now))
        })
}

impl DefaultReloginService {
    pub(in crate::use_case::relogin) async fn claim_recovery_preparations(
        &self,
        entries: &mut [ReloginEntry],
        pool: &[AccountRecord],
        gate: &Gate,
        budget: usize,
    ) -> Result<Vec<(ReloginEntry, ReloginRequest, CancellationToken)>, AdminError> {
        let mut jobs: Vec<(ReloginEntry, ReloginRequest, CancellationToken)> = Vec::new();
        for mi in 0..entries.len() {
            for ti in 0..entries[mi].maintenance.team.recovery.tasks.len() {
                let task = entries[mi].maintenance.team.recovery.tasks[ti].clone();
                if !task.preparing() || !task.runnable(Utc::now()) {
                    continue;
                }
                let Some(ci) = entries.iter().position(|e| {
                    e.id == task.entry_id
                        && e.email.eq_ignore_ascii_case(&task.email)
                        && e.maintenance.recovery_owner.as_deref() == Some(&task.id)
                }) else {
                    if !gate.active.contains_key(&entries[mi].email) {
                        let t = &mut entries[mi].maintenance.team.recovery.tasks[ti];
                        t.status = RecoveryStatus::Failed;
                        t.record("子号资料已删除、变化或预约失效");
                        self.save(&mut entries[mi]).await?;
                    }
                    continue;
                };
                if let Some(preparation) = entries[ci].maintenance.recovery_preparation.clone()
                    && preparation.task_id == task.id
                {
                    if let Some(result) = &preparation.result {
                        if gate.active.contains_key(&entries[mi].email) {
                            continue;
                        }
                        let mut mother = entries[mi].clone();
                        let mut child = entries[ci].clone();
                        let t = &mut mother.maintenance.team.recovery.tasks[ti];
                        match result {
                            Ok(()) => {
                                t.step = match t.step {
                                    RecoveryStep::PrepareExit => RecoveryStep::Remove,
                                    RecoveryStep::PrepareManualExit => RecoveryStep::ManualRemove,
                                    _ => RecoveryStep::Inspect,
                                };
                                t.exit_prepared = t.step != RecoveryStep::Inspect;
                                t.status = RecoveryStatus::Queued;
                                t.record("子号登录准备完成，等待实时核实成员");
                            }
                            Err(message) => {
                                t.status = RecoveryStatus::Failed;
                                t.record(message);
                            }
                        }
                        child.maintenance.recovery_preparation = None;
                        let mr = Self::advance_entry(&mut mother)?;
                        let cr = Self::advance_entry(&mut child)?;
                        self.store()?
                            .save_batch(&[(mother.clone(), Some(mr)), (child.clone(), Some(cr))])
                            .await
                            .map_err(store_error)?;
                        entries[mi] = mother;
                        entries[ci] = child;
                        continue;
                    }
                    if gate.active.contains_key(&entries[ci].email) {
                        continue;
                    }
                }
                if entries[ci].status.active()
                    || entries[ci].status == ReloginStatus::Uncertain
                    || entries[ci].maintenance.job.is_some()
                    || entries[ci].maintenance.view.state == "running"
                    || entries[ci].maintenance.uncertain
                    || entries[ci].maintenance.pending_totp.is_some()
                    || entries[mi].status.active()
                    || entries[mi].maintenance.blocks_login()
                {
                    continue;
                }
                let preparing = gate
                    .active
                    .values()
                    .filter(|job| job.recovery_preparation)
                    .count()
                    + jobs.len();
                if jobs.len() >= budget
                    || preparing >= task.settings.concurrency as usize
                    || gate.active.contains_key(&entries[ci].email)
                    || gate.active.contains_key(&entries[mi].email)
                    || jobs.iter().any(|(child, _, _)| {
                        child.id == entries[ci].id
                            || child
                                .maintenance
                                .recovery_preparation
                                .as_ref()
                                .is_some_and(|p| {
                                    p.mother_id == entries[mi].id || p.mother_id == entries[ci].id
                                })
                            || child.id == entries[mi].id
                    })
                {
                    continue;
                }
                match self
                    .login_request(&entries[ci], pool, Some(task.workspace_id.clone()))
                    .await
                {
                    Ok(request) => {
                        entries[ci].maintenance.recovery_preparation = Some(RecoveryPreparation {
                            mother_id: entries[mi].id.clone(),
                            task_id: task.id,
                            result: None,
                        });
                        self.save(&mut entries[ci]).await?;
                        jobs.push((entries[ci].clone(), request, CancellationToken::new()));
                    }
                    Err(error) => {
                        entries[ci].maintenance.recovery_preparation = Some(RecoveryPreparation {
                            mother_id: entries[mi].id.clone(),
                            task_id: task.id,
                            result: Some(Err(error.message().to_owned())),
                        });
                        self.save(&mut entries[ci]).await?;
                    }
                }
            }
        }
        Ok(jobs)
    }

    async fn prepare_recovery_login(
        &self,
        entry: &ReloginEntry,
        request: ReloginRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<crate::model::relogin_maintenance::WebSession>, AdminError> {
        let prepared = entry
            .maintenance
            .recovery_preparation
            .as_ref()
            .expect("claimed preparation");
        let mut mother = self
            .store()?
            .entry(&prepared.mother_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| AdminError::conflict("母号资料已删除"))?;
        let task = mother
            .maintenance
            .team
            .recovery
            .tasks
            .iter()
            .find(|t| t.id == prepared.task_id && t.preparing())
            .ok_or_else(|| AdminError::conflict("恢复任务已变化"))?
            .clone();
        let pool = self.pool().await?;
        let login = self
            .login_request(&mother, &pool, Some(task.workspace_id.clone()))
            .await?;
        let outcome = self
            .provider
            .maintain_team(TeamRequest {
                login,
                operation: TeamOperation::RecoverySnapshot,
                workspace_id: task.workspace_id.clone(),
                email: Some(task.email.clone()),
                member_id: Some(task.member_id.clone()),
                seat_type: "prolite".into(),
                source_workspace_id: None,
                mutation: None,
            })
            .await
            .map_err(|e| map_provider_error(e, "seat recovery preparation check"))?;
        let snapshot = outcome
            .snapshot
            .filter(|s| s.workspace_id == task.workspace_id)
            .ok_or_else(|| AdminError::conflict("目标工作区快照缺失"))?;
        steps::directory(&snapshot)?;
        if task.step == RecoveryStep::Prepare {
            let member = steps::candidate(&snapshot, &task.member_id, &mother.email)?;
            if !member.email.eq_ignore_ascii_case(&task.email) {
                return Err(AdminError::conflict("临停成员邮箱已变化"));
            }
        } else {
            let member = steps::member(&snapshot, &task)?;
            if task.step == RecoveryStep::PrepareExit
                && (!task.lane
                    || !task.switch_sent
                    || member.is_some_and(|m| m.seat_type != "default"))
            {
                return Err(AdminError::conflict("未核实本任务普通席位切换，未准备退出"));
            }
            if member.is_none() {
                // No login is necessary for an already absent member; the main step verifies release.
                return Ok(None);
            }
        }
        {
            let mut gate = self.gate.lock().await;
            let current = self.store()?.entry(&mother.id).await.map_err(store_error)?;
            if cancellation.is_cancelled()
                || self.store()?.settings().await.map_err(store_error)?.paused
                || self
                    .store()?
                    .entry_revision(&entry.id)
                    .await
                    .map_err(store_error)?
                    != Some(entry.revision)
                || !current.is_some_and(|m| {
                    m.revision == mother.revision
                        && m.maintenance.team.recovery.tasks.iter().any(|t| {
                            t.id == task.id && t.step == task.step && t.runnable(Utc::now())
                        })
                })
            {
                return Err(AdminError::conflict("登录准备已暂停或资料变化"));
            }
            if let Some(session) = outcome.session {
                if !session.email.eq_ignore_ascii_case(&mother.email) {
                    return Err(AdminError::conflict("母号会话身份不符"));
                }
                mother.maintenance.session = Some(session);
            }
            mother.maintenance.team.snapshot = Some(snapshot);
            mother.maintenance.team.snapshot_error = None;
            self.save_team(&mut mother).await?;
            release_mother(&mut gate, &entry.email);
        }
        let outcome = self
            .provider
            .maintain_team(TeamRequest {
                login: request,
                operation: TeamOperation::PrepareLogin,
                workspace_id: task.workspace_id.clone(),
                email: None,
                member_id: None,
                seat_type: "prolite".into(),
                source_workspace_id: None,
                mutation: None,
            })
            .await
            .map_err(|e| map_provider_error(e, "seat recovery preparation"))?;
        outcome
            .session
            .map(Some)
            .ok_or_else(|| AdminError::conflict("子号登录未返回可用会话"))
    }

    pub(in crate::use_case::relogin) async fn execute_recovery_preparation(
        &self,
        entry: ReloginEntry,
        request: ReloginRequest,
        cancellation: CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        let prepared = entry
            .maintenance
            .recovery_preparation
            .as_ref()
            .expect("claimed preparation");
        let result = tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(AdminError::conflict("登录准备已暂停")),
            () = shutdown.cancelled() => Err(AdminError::conflict("登录准备已中断")),
            outcome = tokio::time::timeout(std::time::Duration::from_secs(300), self.prepare_recovery_login(&entry, request, &cancellation)) => match outcome {
                Ok(outcome) => outcome,
                Err(_) => Err(AdminError::unavailable("子号登录准备超时")),
            },
        };
        let mut gate = self.gate.lock().await;
        release_mother(&mut gate, &entry.email);
        gate.active.remove(&entry.email);
        let Some(mut current) = self.store()?.entry(&entry.id).await.map_err(store_error)? else {
            return Ok(());
        };
        if current.revision != entry.revision {
            return Ok(());
        }
        let mother = self
            .store()?
            .entry(&prepared.mother_id)
            .await
            .map_err(store_error)?;
        let valid = mother.is_some_and(|m| {
            m.maintenance
                .team
                .recovery
                .tasks
                .iter()
                .any(|t| t.id == prepared.task_id && t.preparing() && t.runnable(Utc::now()))
        });
        if !valid || cancellation.is_cancelled() || shutdown.is_cancelled() {
            current.maintenance.recovery_preparation = None;
        } else {
            let state = match result {
                Ok(Some(session)) if session.email.eq_ignore_ascii_case(&entry.email) => {
                    current.maintenance.session = Some(session);
                    Ok(())
                }
                Ok(None) => Ok(()),
                Ok(_) => Err("子号会话身份不符".into()),
                Err(error) => Err(error.message().to_owned()),
            };
            current
                .maintenance
                .recovery_preparation
                .as_mut()
                .expect("claimed preparation")
                .result = Some(state);
        }
        self.save(&mut current).await
    }
}

fn release_mother(gate: &mut Gate, child_email: &str) {
    if let Some(email) = gate
        .active
        .get_mut(child_email)
        .and_then(|job| job.preparation_mother.take())
    {
        gate.active.remove(&email);
    }
}
