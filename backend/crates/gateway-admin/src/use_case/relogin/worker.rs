use super::*;
use crate::model::{MutationActor, relogin::ReloginRequest};
use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use gateway_core::{
    account::AccountErrorReason,
    task::{
        ScheduledTask, WorkerContribution, WorkerCycleContext, WorkerId, WorkerKind,
        WorkerRegistration, WorkerRunnable, WorkerSchedule, WorkerTaskError,
    },
};
use std::time::Duration;

const RELOGIN_SCAN_INTERVAL: Duration = Duration::from_secs(2);

pub(crate) fn contribution(
    service: Arc<DefaultReloginService>,
) -> Result<WorkerContribution, AdminError> {
    let id = WorkerId::try_new(WorkerKind::OAuthRefresh, "admin_relogin")
        .map_err(|_| AdminError::internal("重登 worker ID 不合法"))?;
    let schedule = WorkerSchedule::try_new(
        RELOGIN_SCAN_INTERVAL,
        Duration::from_secs(2),
        Duration::from_secs(30),
        Duration::from_secs(600),
        Duration::from_secs(60),
    )
    .map_err(|_| AdminError::internal("重登 worker 时序不合法"))?;
    Ok(WorkerContribution::Registration(
        WorkerRegistration::try_new(
            id,
            WorkerRunnable::Scheduled {
                schedule,
                lease: None,
                task: Box::new(ReloginWorker(service)),
            },
        )
        .map_err(|_| AdminError::internal("重登 worker 注册失败"))?,
    ))
}

struct ReloginWorker(Arc<DefaultReloginService>);
impl ScheduledTask for ReloginWorker {
    fn run_cycle(&self, context: WorkerCycleContext) -> BoxFuture<'_, Result<(), WorkerTaskError>> {
        Box::pin(async move {
            if self.0.store.is_none() {
                return Ok(());
            }
            self.0
                .cycle(context.cancellation())
                .await
                .map_err(|_| WorkerTaskError::safe("relogin cycle failed"))
        })
    }
}

pub fn needs_relogin(account: &AccountRecord) -> bool {
    // 调用方筛选有效 2FA 和自动重登开关；refresh token 不应阻止失效重登。
    // OAuth refresh 仍可恢复账号，推送前会重查账号状态和凭据版本。
    account.enabled
        && account.authentication_kind == "oauth"
        && account.credential_state == CredentialState::Expired
        && matches!(
            account.last_error_reason,
            Some(AccountErrorReason::AccessTokenExpired | AccountErrorReason::CredentialExpired)
        )
}

impl DefaultReloginService {
    async fn cycle(&self, shutdown: &CancellationToken) -> Result<(), AdminError> {
        let owner = Arc::new(());
        let mut active = FuturesUnordered::new();
        let mut scan = tokio::time::interval_at(
            tokio::time::Instant::now() + RELOGIN_SCAN_INTERVAL,
            RELOGIN_SCAN_INTERVAL,
        );
        scan.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut failure = None;
        loop {
            if failure.is_none() {
                // Settlement may hold gate across an await. Keep polling exchanges
                // while claiming; awaiting claim alone could deadlock its lock owner.
                let claim = self.claim(shutdown, &owner);
                tokio::pin!(claim);
                let claimed = loop {
                    tokio::select! {
                        result = &mut claim => break result,
                        outcome = active.next(), if !active.is_empty() => {
                            if let Some(Err(error)) = outcome {
                                failure = Some(error);
                            }
                        }
                    }
                };
                match claimed {
                    Ok(jobs) => {
                        for (entry, request, cancellation) in jobs {
                            active.push(self.execute(entry, request, cancellation, shutdown));
                        }
                    }
                    Err(error) => failure = Some(error),
                }
            }
            if active.is_empty() {
                return failure.map_or(Ok(()), Err);
            }
            tokio::select! {
                outcome = active.next() => {
                    if let Some(Err(error)) = outcome {
                        failure = Some(error);
                    }
                    if active.is_empty() {
                        return failure.map_or(Ok(()), Err);
                    }
                }
                _ = scan.tick(), if failure.is_none() => {},
            }
        }
    }

    async fn claim(
        &self,
        shutdown: &CancellationToken,
        owner: &Arc<()>,
    ) -> Result<Vec<(ReloginEntry, ReloginRequest, CancellationToken)>, AdminError> {
        let jobs = {
            let mut gate = self.gate.lock().await;
            // Dropped/panicked cycles own no live exchanges. User cancellation alone
            // does not free a slot until its exchange has actually finished.
            gate.active
                .retain(|_, active| active.owner.upgrade().is_some());
            let settings = self.store()?.settings().await.map_err(store_error)?;
            let mut entries = self.entries().await?;
            let pool = self.pool().await?;
            // No jobs survive process shutdown. Never leave a persisted running row stuck forever.
            for entry in &mut entries {
                if !gate.active.contains_key(&entry.email) && seat_recovery::interrupted(entry) {
                    self.save(entry).await?;
                }
                if entry.maintenance.team.batch.as_ref().is_some_and(|b| {
                    b.status == crate::model::team_maintenance::TeamTaskStatus::Running
                }) && !gate.active.contains_key(&entry.email)
                {
                    team::recover_interrupted(entry);
                    self.save(entry).await?;
                }
                if entry.maintenance.view.state == "running"
                    && !gate.active.contains_key(&entry.email)
                {
                    if entry.maintenance.job.is_some() {
                        maintenance_queue::interrupt(
                            entry,
                            "上次维护中断，请核对当前步骤，未自动重复执行",
                        );
                        self.save(entry).await?;
                        continue;
                    }
                    entry.maintenance.uncertain |= entry.maintenance.view.action.is_some_and(
                        crate::model::relogin_maintenance::MaintenanceAction::destructive,
                    );
                    entry.maintenance.view.state = if entry.maintenance.view.action.is_some_and(
                        crate::model::relogin_maintenance::MaintenanceAction::destructive,
                    ) {
                        "uncertain"
                    } else {
                        "failed"
                    }
                    .to_owned();
                    entry.maintenance.view.message = "上次维护中断，请核对结果".to_owned();
                    if let Some(action) = entry.maintenance.view.action {
                        entry.maintenance.view.record_totp_result(action);
                    }
                    entry.maintenance.queued_login = None;
                    let attempt = if entry
                        .maintenance
                        .view
                        .action
                        .is_some_and(|action| action.authorizes())
                    {
                        &mut entry.last_attempt
                    } else {
                        &mut entry.maintenance.last_activity
                    };
                    if let Some(attempt) = attempt
                        && attempt.operation.is_some()
                    {
                        attempt.result = ReloginAttemptResult::Failed;
                        attempt.effect_unconfirmed = entry.maintenance.view.state == "uncertain";
                        attempt.finished_at = Some(Utc::now());
                        attempt.message = entry.maintenance.view.message.clone();
                    }
                    self.save(entry).await?;
                }

                if entry.status == ReloginStatus::Pushing && !gate.active.contains_key(&entry.email)
                {
                    entry.status = ReloginStatus::Uncertain;
                    entry.message = "上次推送结果未确认，请检查号池并重新获取凭证".to_owned();
                    self.save(entry).await?;
                }
                if entry.status == ReloginStatus::Running && !gate.active.contains_key(&entry.email)
                {
                    entry.status = ReloginStatus::Failed;
                    entry.message = "上次重登已中断，未确认推送结果".to_owned();
                    entry.next_attempt_at = Some(
                        Utc::now()
                            + chrono::Duration::seconds(i64::from(settings.retry_interval_seconds)),
                    );
                    self.save(entry).await?;
                }
            }
            if !shutdown.is_cancelled() {
                self.observe_enrollment_conditions(&mut entries, &pool, &settings, shutdown)
                    .await?;
            }
            if settings.paused || shutdown.is_cancelled() {
                return Ok(Vec::new());
            }
            let mut jobs = self
                .claim_recovery_preparations(
                    &mut entries,
                    &pool,
                    &gate,
                    settings.concurrency.saturating_sub(gate.load()),
                )
                .await?;
            let mut reserved: std::collections::BTreeSet<_> =
                jobs.iter().map(|(e, _, _)| e.email.clone()).collect();
            for (entry, _, _) in &jobs {
                if let Some(prepared) = &entry.maintenance.recovery_preparation
                    && let Some(mother) = entries.iter().find(|e| e.id == prepared.mother_id)
                {
                    reserved.insert(mother.email.clone());
                }
            }
            let team_targets: std::collections::BTreeSet<_> = entries
                .iter()
                .filter_map(|e| e.maintenance.team.batch.as_ref())
                // Uncertain team results reserve only other team mutations, not
                // the existing automatic relogin path for expired credentials.
                .filter(|b| b.status.active())
                .flat_map(|b| {
                    b.items
                        .iter()
                        .filter(|i| {
                            i.status != crate::model::team_maintenance::TeamTaskStatus::Succeeded
                        })
                        .map(|i| i.email.clone())
                })
                .collect();
            for mut entry in entries.clone() {
                if shutdown.is_cancelled() {
                    break;
                }
                if let Some(index) = seat_recovery::next(&entries, &entry, Utc::now()) {
                    if gate.load() + jobs.len() >= settings.concurrency {
                        break;
                    }
                    let task = &entry.maintenance.team.recovery.tasks[index];
                    if entries.iter().any(|child| {
                        child.id == task.entry_id
                            && (child.status.active()
                                || child.status == ReloginStatus::Uncertain
                                || child.maintenance.blocks_login())
                    }) {
                        continue;
                    }
                    let keys = [
                        entry.email.clone(),
                        task.email.clone(),
                        format!("team:{}", task.workspace_id),
                    ];
                    if keys
                        .iter()
                        .any(|key| gate.active.contains_key(key) || reserved.contains(key))
                    {
                        continue;
                    }
                    if gate
                        .team_ready
                        .get(&task.workspace_id)
                        .is_some_and(|at| *at > tokio::time::Instant::now())
                    {
                        continue;
                    }
                    if let Some(request) = self.claim_recovery(&mut entry, &pool, index).await? {
                        if let Some(current) = entries.iter_mut().find(|e| e.id == entry.id) {
                            *current = entry.clone();
                        }
                        reserved.extend(keys);
                        jobs.push((entry, request, CancellationToken::new()));
                        continue;
                    }
                }
                if entry.maintenance.team.busy() {
                    if gate.load() + jobs.len() >= settings.concurrency {
                        break;
                    }
                    let keys = team::lock_keys(&entry);
                    if keys
                        .iter()
                        .any(|email| gate.active.contains_key(email) || reserved.contains(email))
                    {
                        continue;
                    }
                    if let Some(request) = self.claim_team(&mut entry, &pool).await? {
                        reserved.extend(keys);
                        jobs.push((entry, request, CancellationToken::new()));
                    }
                    continue;
                }
                if reserved.contains(&entry.email) || team_targets.contains(&entry.email) {
                    continue;
                }
                if entry.maintenance.job.is_some() {
                    if gate.load() + jobs.len() >= settings.concurrency {
                        break;
                    }
                    if gate.active.contains_key(&entry.email) {
                        continue;
                    }
                    entry.maintenance.recovery_preparation = None;
                    if let Some(request) = self.claim_maintenance_job(&mut entry, &pool).await? {
                        reserved.insert(entry.email.clone());
                        jobs.push((entry, request, CancellationToken::new()));
                    }
                    continue;
                }
                if entry.maintenance.blocks_login() || entry.maintenance.login_paused {
                    continue;
                }
                if entry.validate_totp().is_err() {
                    continue;
                }
                if gate.load() + jobs.len() >= settings.concurrency {
                    break;
                }
                if gate.active.contains_key(&entry.email)
                    || matches!(
                        entry.status,
                        ReloginStatus::Running | ReloginStatus::Uncertain
                    )
                {
                    continue;
                }
                if entry
                    .enrollment_plan
                    .as_ref()
                    .is_some_and(|plan| plan.state.waiting())
                    && !matches!(
                        entry.status,
                        ReloginStatus::Queued | ReloginStatus::AwaitingWorkspace
                    )
                    && !(entry.status == ReloginStatus::Ready && entry.enrollment.is_some())
                {
                    let plan = entry.enrollment_plan.as_ref().expect("waiting plan");
                    if plan.quota_trigger.is_some() && entry.automatic_stop_reason().is_some() {
                        // A quota observation cannot authorize retrying a terminal
                        // failure from an earlier manual attempt. Keep its evidence
                        // and saved rule for an explicit administrator decision.
                        entry.enrollment_plan.as_mut().expect("waiting plan").state =
                            EnrollmentPlanState::Failed;
                        self.save(&mut entry).await?;
                        continue;
                    }
                    if plan.state == EnrollmentPlanState::WaitingQuota
                        || (plan.state == EnrollmentPlanState::Scheduled
                            && plan.when.is_none_or(|time| time > Utc::now()))
                    {
                        continue;
                    }
                    if let Err(error) = Self::activate_enrollment_plan(&mut entry, &pool) {
                        entry.enrollment_plan.as_mut().expect("waiting plan").state =
                            EnrollmentPlanState::Failed;
                        entry.message = error.message().to_owned();
                        self.save(&mut entry).await?;
                        continue;
                    }
                    entry.automatic_attempts = 0;
                    entry.next_attempt_at = None;
                    entry.stop_reason = None;
                    self.save(&mut entry).await?;
                }
                if entry.status != ReloginStatus::Queued {
                    entry.maintenance.queued_login = None;
                    if entry.status == ReloginStatus::Ready
                        && entry.synced_at.is_none()
                        && let Some(enrollment) = entry.enrollment.clone()
                    {
                        if let Err(error) = self.push_entry(&mut entry, &enrollment.context).await {
                            if entry.status == ReloginStatus::Ready {
                                entry.status = ReloginStatus::Failed;
                            }
                            entry.message = format!("入池未完成：{}", error.message());
                            self.save(&mut entry).await?;
                        }
                        continue;
                    }
                    let now = Utc::now();
                    if !recovery::view(&entry, &pool, &settings, now).waiting() {
                        continue;
                    }
                    if entry.enrollment.is_some() && entry.target.is_none() {
                        // Older failed enrollments did not count their first login.
                        entry.automatic_attempts = entry.automatic_attempts.max(1);
                    } else {
                        let target = match select_target(&entry, &pool) {
                            Ok(Some(target)) => target,
                            Ok(None) | Err(_) => continue,
                        };
                        let Some(account) = pool.iter().find(|account| {
                            account.id == target.account_id && needs_relogin(account)
                        }) else {
                            continue;
                        };
                        if recovery::can_retry_cached_push(&entry, account, now) {
                            // Reserve the same retry budget without starting another login.
                            let previous_deadline = entry.next_attempt_at.take();
                            entry.automatic_attempts += 1;
                            self.save(&mut entry).await?;
                            if shutdown.is_cancelled() {
                                entry.automatic_attempts -= 1;
                                entry.next_attempt_at = previous_deadline;
                                self.save(&mut entry).await?;
                                break;
                            }
                            let interval = chrono::Duration::seconds(i64::from(
                                settings.retry_interval_seconds,
                            ));
                            self.push_login_result(&mut entry, interval).await?;
                            continue;
                        }
                        if entry.synced_at.is_some() || !recovery::same_attempt(&entry, account) {
                            entry.automatic_attempts = 0;
                            entry.next_attempt_at = None;
                        }
                        entry.target = Some(ReloginTarget::from_account(account)?);
                        entry.automatic_job = true;
                        entry.workspace_mode = ReloginWorkspaceMode::Original;
                        entry.workspace_targets.clear();
                        entry.workspace_choices.clear();
                        entry.selected_workspace_id = None;
                        entry.manual_push_context = None;
                        entry.clear_enrollment();
                    }
                }
                let target_account = entry
                    .target
                    .as_ref()
                    .and_then(|target| pool.iter().find(|account| account.id == target.account_id));
                if entry.automatic_job
                    && (!entry.automatic
                        || target_account.is_none_or(|account| !needs_relogin(account)))
                {
                    entry.status = ReloginStatus::Pending;
                    entry.message = "账号已恢复或自动重登已关闭".to_owned();
                    self.save(&mut entry).await?;
                    continue;
                }
                entry.begin_attempt();
                if let (Some(target), Some(account)) = (&entry.target, target_account)
                    && !target.matches_account(account)
                {
                    entry.status = ReloginStatus::Failed;
                    entry.message = "原凭据已变化，请重新发起重登".to_owned();
                    self.save(&mut entry).await?;
                    continue;
                }
                if entry.target.is_some() && target_account.is_none() {
                    entry.status = ReloginStatus::Failed;
                    entry.message = "原账号已删除".to_owned();
                    self.save(&mut entry).await?;
                    continue;
                }
                if entry.workspace_mode == ReloginWorkspaceMode::Highest {
                    let candidates: Vec<_> = entry
                        .workspace_targets
                        .iter()
                        .filter_map(|target| {
                            pool.iter().find(|account| {
                                target.matches_account(account)
                                    && account.email.as_ref().is_some_and(|email| {
                                        email.eq_ignore_ascii_case(&entry.email)
                                    })
                            })
                        })
                        .collect();
                    if candidates.len() != entry.workspace_targets.len()
                        || (entry
                            .maintenance
                            .queued_login
                            .as_ref()
                            .and_then(|queued| queued.route.as_ref())
                            .is_none()
                            && candidates.first().is_some_and(|first| {
                                candidates
                                    .iter()
                                    .any(|account| !egress::same_maintenance_route(account, first))
                            }))
                    {
                        entry.status = ReloginStatus::Failed;
                        entry.message = "原账号或代理已变化，请重新发起重登".to_owned();
                        self.save(&mut entry).await?;
                        continue;
                    }
                }
                if entry.automatic_job || (entry.enrollment.is_some() && entry.target.is_none()) {
                    entry.automatic_attempts += 1;
                }
                let workspace_id = if entry.workspace_mode == ReloginWorkspaceMode::Highest {
                    entry.selected_workspace_id.clone()
                } else {
                    entry
                        .target
                        .as_ref()
                        .map(|target| target.workspace_id.clone())
                        .or_else(|| entry.selected_workspace_id.clone())
                        .or_else(|| entry.preferred_workspace_id.clone())
                };
                let mut route_entry = entry.clone();
                if let Some(route) = entry
                    .maintenance
                    .queued_login
                    .as_ref()
                    .and_then(|queued| queued.route.as_ref())
                {
                    if !pool.iter().any(|account| route.matches_account(account)) {
                        entry.status = ReloginStatus::Failed;
                        entry.message = "原账号出口归属已变化，请重新发起重登".to_owned();
                        self.save(&mut entry).await?;
                        continue;
                    }
                    route_entry.target = Some(route.clone());
                }
                let login = self.login_request(&route_entry, &pool, workspace_id).await;
                let request = match login {
                    Ok(request) => request,
                    Err(error) => {
                        entry.status = ReloginStatus::Failed;
                        entry.message = error.message().to_owned();
                        entry.next_attempt_at = Some(
                            Utc::now()
                                + chrono::Duration::seconds(i64::from(
                                    settings.retry_interval_seconds,
                                )),
                        );
                        self.save(&mut entry).await?;
                        continue;
                    }
                };
                if entry.automatic_job {
                    let now = Utc::now();
                    entry.automatic_started_at = recovery::recent_starts(&entry, now);
                    entry.automatic_started_at.push(now);
                }
                entry.attempted_target = entry.target.clone();
                entry.stop_reason = None;
                entry.synced_at = None;
                entry.credential = None;
                entry.status = ReloginStatus::Running;
                entry.maintenance.recovery_preparation = None;
                entry.message = "正在登录并验证工作区".to_owned();
                if let Some(queued) = &entry.maintenance.queued_login {
                    entry.maintenance.view.action = Some(queued.action.action());
                    entry.maintenance.view.state = "running".to_owned();
                    entry.maintenance.view.message =
                        format!("正在{}", queued.action.action().label());
                    entry.maintenance.view.checked_at = Some(Utc::now());
                }
                self.save(&mut entry).await?;
                let cancellation = CancellationToken::new();
                reserved.insert(entry.email.clone());
                jobs.push((entry, request, cancellation));
            }
            // Publish in-memory occupancy only after all fallible claim writes complete.
            for (entry, _, cancellation) in &jobs {
                if entry.maintenance.team.recovery.running() {
                    for key in seat_recovery::lock_keys(entry)
                        .into_iter()
                        .filter(|key| key != &entry.email)
                    {
                        gate.active.insert(
                            key,
                            ActiveLogin {
                                counts_slot: false,
                                recovery_preparation: false,
                                preparation_mother: None,
                                cancellation: cancellation.clone(),
                                owner: Arc::downgrade(owner),
                            },
                        );
                    }
                }
                if entry.maintenance.team.busy() {
                    for key in team::lock_keys(entry)
                        .into_iter()
                        .filter(|e| e != &entry.email)
                    {
                        gate.active.insert(
                            key,
                            ActiveLogin {
                                counts_slot: false,
                                recovery_preparation: false,
                                preparation_mother: None,
                                cancellation: cancellation.clone(),
                                owner: Arc::downgrade(owner),
                            },
                        );
                    }
                }
                let preparation_mother = entry
                    .maintenance
                    .recovery_preparation
                    .as_ref()
                    .and_then(|p| entries.iter().find(|e| e.id == p.mother_id))
                    .map(|e| e.email.clone());
                if let Some(email) = &preparation_mother {
                    gate.active.insert(
                        email.clone(),
                        ActiveLogin {
                            counts_slot: false,
                            recovery_preparation: false,
                            preparation_mother: None,
                            cancellation: cancellation.clone(),
                            owner: Arc::downgrade(owner),
                        },
                    );
                }
                gate.active.insert(
                    entry.email.clone(),
                    ActiveLogin {
                        counts_slot: true,
                        recovery_preparation: entry.maintenance.recovery_preparation.is_some(),
                        preparation_mother,
                        cancellation: cancellation.clone(),
                        owner: Arc::downgrade(owner),
                    },
                );
            }
            jobs
        };
        Ok(jobs)
    }

    async fn execute(
        &self,
        entry: ReloginEntry,
        request: ReloginRequest,
        cancellation: CancellationToken,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        if entry.maintenance.recovery_preparation.is_some() {
            return self
                .execute_recovery_preparation(entry, request, cancellation, shutdown)
                .await;
        }
        if entry.maintenance.team.recovery.running() {
            return self
                .execute_recovery(entry, request, cancellation, shutdown)
                .await;
        }
        if entry.maintenance.team.busy() {
            return self
                .execute_team(entry, request, cancellation, shutdown)
                .await;
        }
        if entry.maintenance.job.is_some() {
            return self
                .execute_maintenance_job(entry, request, cancellation, shutdown)
                .await;
        }
        if let Some(queued) = &entry.maintenance.queued_login {
            let action = queued.action.action();
            let request = crate::model::relogin_maintenance::MaintenanceRequest {
                target: entry.selected_workspace_id.clone(),
                login: request,
                action,
                device_id_hash: None,
                pending_totp: None,
            };
            let outcome = tokio::select! {
                biased;
                () = shutdown.cancelled() => Err(AdminError::conflict("服务正在停止，任务已取消")),
                () = cancellation.cancelled() => Err(AdminError::conflict("重登任务已取消")),
                outcome = tokio::time::timeout(Duration::from_secs(300), self.provider.maintain_relogin(request)) => {
                    match outcome {
                        Ok(outcome) => outcome.map_err(|error| map_provider_error(error, "relogin maintenance")),
                        Err(_) => Err(AdminError::unavailable("重登超时，请检查网络和代理")),
                    }
                }
            };
            return self
                .finish_maintenance(&entry, action, &cancellation, outcome)
                .await
                .map(|_| ());
        }
        let workspace_locked = request.workspace_id.is_some();
        let mut authentication_rejected = false;
        let mut workspace_missing = false;
        let outcome = tokio::select! {
            biased;
            () = shutdown.cancelled() => Err((AdminError::conflict("服务正在停止，任务已取消"), None, Vec::new(), None)),
            () = cancellation.cancelled() => Err((AdminError::conflict("重登任务已取消"), None, Vec::new(), None)),
            outcome = tokio::time::timeout(Duration::from_secs(300), self.provider.relogin(request)) => {
                match outcome {
                    Ok(outcome) => outcome.map_err(|error| {
                        let reason = error.relogin_stop_reason();
                        authentication_rejected = error.authentication_rejected();
                        workspace_missing = error.workspace_missing();
                        let choices = error.relogin_workspace_choices().to_vec();
                        let session = error.relogin_web_session().cloned();
                        (map_provider_error(error, "relogin"), reason, choices, session)
                    }),
                    Err(_) => Err((AdminError::unavailable("重登超时，请检查网络和代理"), None, Vec::new(), None)),
                }
            }
        };
        let mut gate = self.gate.lock().await;
        gate.active.remove(&entry.email);
        let Some(mut current) = self
            .entries()
            .await?
            .into_iter()
            .find(|current| current.id == entry.id)
        else {
            return Ok(());
        };
        if current.revision != entry.revision || cancellation.is_cancelled() {
            return Ok(());
        }
        let retry_interval = chrono::Duration::seconds(i64::from(
            self.store()?
                .settings()
                .await
                .map_err(store_error)?
                .retry_interval_seconds,
        ));
        current.workspace_choices.clear();
        match outcome {
            Ok(credential) => {
                if !credential.email.eq_ignore_ascii_case(&current.email)
                    || current
                        .selected_workspace_id
                        .as_ref()
                        .is_some_and(|workspace| workspace != &credential.workspace_id)
                    || current.target.as_ref().is_some_and(|target| {
                        target.user_id != credential.user_id
                            || target.workspace_id != credential.workspace_id
                    })
                    || (current.manual_push_context.is_none()
                        && current.workspace_mode == ReloginWorkspaceMode::Original
                        && current
                            .preferred_workspace_id
                            .as_ref()
                            .is_some_and(|workspace| workspace != &credential.workspace_id))
                    || (current.workspace_mode == ReloginWorkspaceMode::Highest
                        && (credential.user_id.is_empty()
                            || current
                                .workspace_targets
                                .iter()
                                .any(|target| target.user_id != credential.user_id)))
                {
                    current.status = ReloginStatus::Failed;
                    current.message = "新凭据身份或工作区不一致，未推送".to_owned();
                } else {
                    if let Some(session) = &credential.web_session {
                        current.maintenance.session = Some(session.clone());
                        current.maintenance.view.session_state = "valid".to_owned();
                        current.maintenance.view.session_checked_at = Some(session.verified_at);
                    }
                    current.credential = Some(credential);
                    current.synced_at = None;
                    current.status = ReloginStatus::Ready;
                    current.message = "已获取新 JSON，凭证验证通过".to_owned();
                }
            }
            Err((error, reason, choices, session)) => {
                if let Some(session) =
                    session.filter(|session| session.email.eq_ignore_ascii_case(&current.email))
                {
                    current.maintenance.view.session_state = "valid".to_owned();
                    current.maintenance.view.session_checked_at = Some(session.verified_at);
                    current.maintenance.session = Some(session);
                }
                if reason.is_none()
                    && !workspace_locked
                    && !current.automatic_job
                    && current.manual_push_context.is_none()
                    && current.target.is_none()
                    && validate_workspace_choices(&choices).is_ok()
                {
                    current.status = ReloginStatus::AwaitingWorkspace;
                    current.message = "有多个同级工作区，请选择后继续".to_owned();
                    current.workspace_choices = choices;
                } else {
                    current.status = ReloginStatus::Failed;
                    current.message = error.message().to_owned();
                    current.stop_reason = reason;
                    if let Some(attempt) = current.last_attempt.as_mut() {
                        attempt.authentication_rejected = authentication_rejected;
                        if attempt.source == ReloginAttemptSource::Automatic {
                            attempt.workspace_missing = Some(workspace_missing && workspace_locked);
                        }
                    }
                }
            }
        }
        current.next_attempt_at = if current.status == ReloginStatus::Failed
            && current.automatic_stop_reason().is_none()
        {
            Some(Utc::now() + retry_interval)
        } else {
            None
        };
        self.save(&mut current).await?;
        if current.status == ReloginStatus::Ready
            && ((current.automatic_job && current.automatic)
                || current.manual_push_context.is_some()
                || current.enrollment.is_some())
            && !shutdown.is_cancelled()
            && !self.store()?.settings().await.map_err(store_error)?.paused
        {
            self.push_login_result(&mut current, retry_interval).await?;
        }
        Ok(())
    }

    async fn push_login_result(
        &self,
        entry: &mut ReloginEntry,
        retry_interval: chrono::Duration,
    ) -> Result<(), AdminError> {
        let context = entry
            .manual_push_context
            .clone()
            .or_else(|| {
                entry
                    .enrollment
                    .as_ref()
                    .map(|enrollment| enrollment.context.clone())
            })
            .unwrap_or_else(|| MutationContext {
                actor: MutationActor::System,
                request_id: format!("relogin_{}", uuid::Uuid::now_v7()),
            });
        if let Err(error) = self.push_entry(entry, &context).await {
            entry.next_attempt_at = Some(Utc::now() + retry_interval);
            if entry.status == ReloginStatus::Ready
                && (entry.manual_push_context.is_some() || entry.enrollment.is_some())
            {
                entry.status = ReloginStatus::Failed;
            }
            entry.message = format!("新凭据已保存，推送未完成：{}", error.message());
            self.save(entry).await?;
        }
        Ok(())
    }
}
