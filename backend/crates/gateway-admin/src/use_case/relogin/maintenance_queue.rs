//! Durable batch maintenance on the existing account lock and worker capacity.
use super::*;
use crate::model::relogin_maintenance::*;

impl DefaultReloginService {
    pub(super) async fn queue_maintenance_batch(
        &self,
        command: BatchMaintenanceCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        let ids: Vec<_> = command.revisions.keys().cloned().collect();
        validate_ids(&ids)?;
        if !matches!(
            command.action,
            MaintenanceAction::CheckSession
                | MaintenanceAction::Devices
                | MaintenanceAction::Workspaces
                | MaintenanceAction::Security
                | MaintenanceAction::LogoutAll
                | MaintenanceAction::LogoutAndRelogin
                | MaintenanceAction::Authorize
                | MaintenanceAction::ForceLogin
                | MaintenanceAction::RotateTotp
        ) {
            return Err(AdminError::invalid("此操作需要在单账号维护中选择目标"));
        }
        if command.action.destructive() && command.confirm.as_deref() != Some("maintain_account") {
            return Err(AdminError::invalid("请确认此操作对所选账号登录状态的影响"));
        }
        let mut results = Vec::with_capacity(ids.len());
        // Authorization already has a durable, capacity-limited queue. Reuse it.
        if command.action.queued_login().is_some() {
            for (id, revision) in command.revisions {
                let outcome = self
                    .maintain_entry(
                        MaintenanceCommand {
                            id: id.clone(),
                            revision,
                            action: command.action,
                            target: None,
                            device_id_hash: None,
                            confirm: command.confirm.clone(),
                        },
                        context,
                    )
                    .await;
                results.push(ReloginBatchResult {
                    id,
                    success: outcome.is_ok(),
                    message: outcome.map_or_else(|e| e.message().to_owned(), |view| view.message),
                });
            }
            return Ok(results);
        }
        let mut gate = self.gate.lock().await;
        gate.active
            .retain(|_, active| active.owner.upgrade().is_some());
        if self.store()?.settings().await.map_err(store_error)?.paused {
            return Err(AdminError::conflict("维护队列已暂停，请先恢复队列"));
        }
        let entries: BTreeMap<_, _> = self
            .entries()
            .await?
            .into_iter()
            .map(|entry| (entry.id.clone(), entry))
            .collect();
        let pool = if command.action.authorizes() {
            self.pool().await?
        } else {
            Vec::new()
        };
        for (id, revision) in command.revisions {
            let outcome = async {
                let mut entry = entries
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| AdminError::not_found("账号资料不存在"))?;
                if entry.revision != revision {
                    return Err(AdminError::conflict("资料已变化，请刷新后重试"));
                }
                if entry.maintenance.busy()
                    || entry.status.active()
                    || entry.status == ReloginStatus::Uncertain
                    || gate.active.contains_key(&entry.email)
                {
                    return Err(AdminError::conflict("账号有活动任务或推送待确认"));
                }
                if command.action.destructive() && entry.maintenance.uncertain {
                    return Err(AdminError::conflict("上次维护结果待核实，请先处理"));
                }
                if command.action == MaintenanceAction::RotateTotp
                    && entry.maintenance.pending_totp.is_some()
                {
                    return Err(AdminError::conflict(
                        "已有候选密钥，请先在单账号维护中完成或核实",
                    ));
                }
                // Authorization preparation may clear the selected workspace.
                // Keep the original maintenance owner, just like queued authorization.
                let route = statistics_account(&entry, &matching_accounts(&entry, &pool))
                    .map(ReloginTarget::from_account)
                    .transpose()?;
                maintenance::prepare_authorization(
                    &mut entry,
                    &pool,
                    &MaintenanceCommand {
                        id: id.clone(),
                        revision,
                        action: command.action,
                        target: None,
                        device_id_hash: None,
                        confirm: command.confirm.clone(),
                    },
                )?;
                self.store()?
                    .record_maintenance(&id, Some(command.action), context)
                    .await
                    .map_err(store_error)?;
                entry.maintenance.job = Some(MaintenanceJob {
                    action: command.action,
                    route,
                    step: if command.action == MaintenanceAction::RotateTotp {
                        MaintenanceAction::Security
                    } else {
                        command.action
                    },
                });
                entry.maintenance.recovery_preparation = None;
                entry.maintenance.view.action = Some(command.action);
                entry.maintenance.view.state = "queued".into();
                entry.maintenance.view.message = "已加入维护队列".into();
                let now = Utc::now();
                entry.maintenance.view.checked_at = Some(now);
                entry.maintenance.view.totp_progress =
                    (command.action == MaintenanceAction::RotateTotp).then_some(TotpProgress {
                        queued_at: now,
                        started_at: None,
                        finished_at: None,
                        step: None,
                        disable_skipped: false,
                    });
                self.save(&mut entry).await
            }
            .await;
            results.push(ReloginBatchResult {
                id,
                success: outcome.is_ok(),
                message: outcome
                    .err()
                    .map_or_else(|| "已加入维护队列".into(), |e| e.message().to_owned()),
            });
        }
        Ok(results)
    }

    pub(super) async fn claim_maintenance_job(
        &self,
        entry: &mut ReloginEntry,
        pool: &[AccountRecord],
    ) -> Result<Option<ReloginRequest>, AdminError> {
        let Some(job) = entry.maintenance.job.clone() else {
            return Ok(None);
        };
        if entry.maintenance.view.state != "queued" {
            return Ok(None);
        }
        let request = async {
            let mut route_entry = entry.clone();
            if let Some(route) = &job.route {
                if !pool.iter().any(|account| route.matches_account(account)) {
                    return Err(AdminError::conflict("原账号出口归属已变化，请重新发起维护"));
                }
                route_entry.target = Some(route.clone());
            }
            self.login_request(
                &route_entry,
                pool,
                entry
                    .selected_workspace_id
                    .clone()
                    .or_else(|| {
                        entry
                            .target
                            .as_ref()
                            .map(|target| target.workspace_id.clone())
                    })
                    .or_else(|| entry.preferred_workspace_id.clone()),
            )
            .await
        }
        .await;
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                entry.maintenance.job = None;
                entry.maintenance.view.state = "failed".into();
                entry.maintenance.view.message = error.message().to_owned();
                entry.maintenance.view.finish_totp_progress();
                if job.action.authorizes() {
                    entry.status = ReloginStatus::Failed;
                    entry.message = error.message().to_owned();
                }
                self.save(entry).await?;
                return Ok(None);
            }
        };
        let previous = entry.last_attempt.take();
        entry.begin_attempt();
        if let Some(attempt) = &mut entry.last_attempt {
            attempt.operation = Some(job.action);
            attempt.source = ReloginAttemptSource::Library;
            attempt.push_result = ReloginPushResult::NotRequested;
        }
        if !job.action.authorizes() {
            entry.maintenance.last_activity = entry.last_attempt.take();
            entry.last_attempt = previous;
        }
        entry.maintenance.view.state = "running".into();
        entry.maintenance.view.security_status_stale |= job.step == MaintenanceAction::Security;
        entry.maintenance.view.message = format!("正在{}", job.step.label());
        let now = Utc::now();
        entry.maintenance.view.checked_at = Some(now);
        if let Some(progress) = &mut entry.maintenance.view.totp_progress {
            progress.started_at = Some(now);
            progress.step = Some(job.step);
        }
        // Persist the phase BEFORE submitting anything to the provider.
        self.save(entry).await?;
        Ok(Some(request))
    }

    pub(super) async fn execute_maintenance_job(
        &self,
        mut entry: ReloginEntry,
        route: ReloginRequest,
        cancellation: CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        while let Some(job) = entry.maintenance.job.clone() {
            let mut login = route.clone();
            login.web_session = entry.maintenance.session.clone();
            let request = MaintenanceRequest {
                login,
                action: job.step,
                target: None,
                device_id_hash: None,
                pending_totp: entry.maintenance.pending_totp.clone(),
            };
            let outcome = tokio::select! {
                biased;
                () = shutdown.cancelled() => Err(AdminError::conflict("服务正在停止，维护结果需核对")),
                () = cancellation.cancelled() => Err(AdminError::conflict("维护已取消")),
                outcome = tokio::time::timeout(std::time::Duration::from_secs(300), self.provider.maintain_relogin(request)) => {
                    match outcome {
                        Ok(outcome) => outcome.map_err(|error| map_provider_error(error, "relogin maintenance")),
                        Err(_) => Err(AdminError::unavailable("维护超时，请核对当前步骤")),
                    }
                }
            };
            let Some(updated) = self
                .finish_maintenance(&entry, job.step, &cancellation, outcome)
                .await?
            else {
                return Ok(());
            };
            entry = updated;
        }
        Ok(())
    }
}

/// Never accept a replacement from a failed result or a different enrollment.
pub(super) fn validate_result(
    entry: &ReloginEntry,
    action: MaintenanceAction,
    outcome: &MaintenanceOutcome,
) -> Result<(), AdminError> {
    let success = outcome.view.state == "succeeded";
    if outcome.new_secret.as_ref().is_some_and(|secret| {
        !success
            || action != MaintenanceAction::ActivateTotp
            || entry
                .maintenance
                .pending_totp
                .as_ref()
                .is_none_or(|candidate| &candidate.secret != secret)
    }) || outcome.pending_totp.as_ref().is_some_and(|candidate| {
        !success
            || action != MaintenanceAction::PrepareTotp
            || totp_secret(&candidate.secret).as_deref() != Some(candidate.secret.as_str())
            || candidate.session_id.is_empty()
    }) {
        return Err(AdminError::conflict(
            "2FA 返回资料不匹配，保留当前资料并等待核实",
        ));
    }
    if entry.maintenance.job.is_some() && success {
        let invalid = match action {
            MaintenanceAction::DisableTotp => outcome.view.totp_enabled != Some(false),
            MaintenanceAction::PrepareTotp => outcome.pending_totp.is_none(),
            MaintenanceAction::ActivateTotp => outcome.new_secret.is_none(),
            _ => false,
        };
        if invalid || outcome.credential.is_some() {
            return Err(AdminError::conflict("维护步骤未得到明确确认，请核实后继续"));
        }
    }
    Ok(())
}

/// Candidate persistence and the next phase share the same revision-fenced save.
pub(super) fn advance(entry: &mut ReloginEntry) -> bool {
    let Some(mut job) = entry.maintenance.job.take() else {
        return false;
    };
    entry.maintenance.view.action = Some(job.action);
    if entry.maintenance.view.state != "succeeded" {
        return false;
    }
    if job.action != MaintenanceAction::RotateTotp {
        return false;
    }
    let next = match job.step {
        MaintenanceAction::Security => match entry.maintenance.view.totp_enabled {
            Some(true) => Some(MaintenanceAction::DisableTotp),
            Some(false) => Some(MaintenanceAction::PrepareTotp),
            None => {
                entry.maintenance.view.state = "failed".into();
                entry.maintenance.view.message = "无法确认 2FA 状态，未执行更换".into();
                return false;
            }
        },
        MaintenanceAction::DisableTotp => Some(MaintenanceAction::PrepareTotp),
        MaintenanceAction::PrepareTotp => Some(MaintenanceAction::ActivateTotp),
        MaintenanceAction::ActivateTotp => None,
        _ => None,
    };
    if let Some(step) = next {
        if let Some(progress) = &mut entry.maintenance.view.totp_progress {
            progress.disable_skipped |=
                job.step == MaintenanceAction::Security && step == MaintenanceAction::PrepareTotp;
            progress.step = Some(step);
            entry.maintenance.view.checked_at = Some(Utc::now());
        }
        job.step = step;
        entry.maintenance.view.state = "running".into();
        entry.maintenance.view.message = format!("更换 2FA：正在{}", step.label());
        entry.maintenance.job = Some(job);
        true
    } else {
        entry.maintenance.view.message = "2FA 已更换，账号资料已更新".into();
        false
    }
}

pub(super) fn interrupt(entry: &mut ReloginEntry, message: &str) {
    let Some(job) = entry.maintenance.job.take() else {
        return;
    };
    let running = entry.maintenance.view.state == "running";
    let unconfirmed = running && job.step.destructive();
    entry.maintenance.uncertain |= unconfirmed;
    entry.maintenance.view.uncertain = entry.maintenance.uncertain;
    entry.maintenance.view.state = if unconfirmed {
        "uncertain"
    } else {
        "cancelled"
    }
    .into();
    entry.maintenance.view.checked_at = Some(Utc::now());
    if !running && job.action == MaintenanceAction::RotateTotp {
        entry.maintenance.view.message = "已取消排队，未执行更换".into();
        entry.maintenance.view.finish_totp_progress();
        return;
    }
    entry.maintenance.view.message = message.into();
    entry.maintenance.view.record_totp_result(job.step);
    if running {
        let attempt = if job.action.authorizes() {
            &mut entry.last_attempt
        } else {
            &mut entry.maintenance.last_activity
        };
        if let Some(attempt) = attempt {
            attempt.result = ReloginAttemptResult::Cancelled;
            attempt.finished_at = Some(Utc::now());
            attempt.effect_unconfirmed = unconfirmed;
            attempt.message = entry.maintenance.view.message.clone();
        }
    }
}
