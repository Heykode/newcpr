//! 恢复前后读取事实，发送前持久化意图，不自动重放结果未知的写操作。
use super::*;

pub(super) fn directory(snapshot: &TeamSnapshot) -> Result<(), AdminError> {
    let holds = snapshot
        .held_members
        .as_ref()
        .ok_or_else(|| AdminError::conflict("请先扫描临停成员"))?;
    if snapshot.members_unavailable
        || snapshot.invitations_unavailable
        || snapshot.seats_error.is_some()
    {
        return Err(AdminError::conflict(
            "成员、邀请或席位数据不完整，请重新扫描",
        ));
    }
    for rows in [&snapshot.members, holds] {
        let mut ids = BTreeSet::new();
        let mut emails = BTreeSet::new();
        if rows.iter().any(|m| {
            m.id.is_empty()
                || m.email.is_empty()
                || m.role.is_empty()
                || !ids.insert(&m.id)
                || !emails.insert(m.email.to_ascii_lowercase())
        }) {
            return Err(AdminError::conflict("成员身份不完整或重复"));
        }
    }
    if snapshot.invitations.iter().any(|i| i.email.is_empty()) {
        return Err(AdminError::conflict("邀请身份不完整"));
    }
    Ok(())
}

pub(super) fn candidate<'a>(
    snapshot: &'a TeamSnapshot,
    id: &str,
    mother: &str,
) -> Result<&'a TeamMember, AdminError> {
    let member = snapshot
        .held_members
        .as_ref()
        .and_then(|rows| rows.iter().find(|m| m.id == id))
        .ok_or_else(|| AdminError::conflict("所选临停成员不存在"))?;
    if member.active
        || member.deactivated_at.is_none()
        || member.reclaimable_seat_type.as_deref() != Some("prolite")
        || member.email.eq_ignore_ascii_case(mother)
        || !regular(member)
        || snapshot.members.iter().any(|m| {
            (m.id == id || m.email.eq_ignore_ascii_case(&member.email))
                && (m.id != id
                    || !m.email.eq_ignore_ascii_case(&member.email)
                    || m.active
                    || !regular(m))
        })
        || snapshot
            .invitations
            .iter()
            .any(|i| i.email.eq_ignore_ascii_case(&member.email))
    {
        return Err(AdminError::conflict(
            "目标不是可恢复的原 Premium 临停普通成员",
        ));
    }
    Ok(member)
}

fn regular(member: &TeamMember) -> bool {
    matches!(member.role.as_str(), "member" | "user" | "standard-user")
}

pub(super) fn member<'a>(
    snapshot: &'a TeamSnapshot,
    task: &RecoveryTask,
) -> Result<Option<&'a TeamMember>, AdminError> {
    let rows: Vec<_> = snapshot
        .members
        .iter()
        .filter(|m| m.id == task.member_id || m.email.eq_ignore_ascii_case(&task.email))
        .collect();
    if rows.len() > 1
        || rows.first().is_some_and(|m| {
            m.id != task.member_id || !m.email.eq_ignore_ascii_case(&task.email) || !regular(m)
        })
    {
        return Err(AdminError::conflict("目标成员身份或角色已变化，恢复已停止"));
    }
    Ok(rows.first().copied().filter(|m| m.active))
}

fn available(snapshot: &TeamSnapshot) -> Result<u64, AdminError> {
    for kind in ["default", "prolite"] {
        let seats: Vec<_> = snapshot
            .seats
            .iter()
            .filter(|s| s.seat_type == kind)
            .collect();
        if seats.len() != 1
            || seats[0].paid.is_none()
            || seats[0].held.is_none()
            || seats[0].available.is_none()
        {
            return Err(AdminError::conflict("实时普通或 Premium 席位容量不完整"));
        }
    }
    snapshot
        .seats
        .iter()
        .find(|s| s.seat_type == "default")
        .and_then(|s| s.available)
        .ok_or_else(|| AdminError::conflict("普通席位容量未知"))
}

fn advance(task: &mut RecoveryTask, step: RecoveryStep, message: &str) {
    task.step = step;
    task.retry_mutation = false;
    task.checks = 0;
    task.next_at =
        Utc::now() + chrono::Duration::seconds(task.settings.operation_interval_seconds.into());
    task.record(message);
}

fn wait(task: &mut RecoveryTask, message: &str) {
    task.next_at = Utc::now()
        + chrono::Duration::seconds(i64::from(task.settings.operation_interval_seconds.max(2)));
    task.record(message);
}

fn pending(task: &mut RecoveryTask, message: &str) -> Result<(), AdminError> {
    task.checks += 1;
    if task.checks >= 12 {
        return Err(AdminError::conflict(format!(
            "{message}；多次核实仍未确认，请核对后重试"
        )));
    }
    wait(task, message);
    Ok(())
}

impl DefaultReloginService {
    async fn recovery_read(
        &self,
        mother: &mut ReloginEntry,
        login: &mut ReloginRequest,
        task: &RecoveryTask,
        operation: TeamOperation,
        cancellation: &CancellationToken,
    ) -> Result<TeamOutcome, AdminError> {
        let outcome = self
            .provider
            .maintain_team(TeamRequest {
                login: login.clone(),
                operation,
                workspace_id: task.workspace_id.clone(),
                email: Some(task.email.clone()),
                member_id: Some(task.member_id.clone()),
                seat_type: "prolite".into(),
                source_workspace_id: None,
                mutation: None,
            })
            .await
            .map_err(|e| map_provider_error(e, "seat recovery read"))?;
        let _gate = self.gate.lock().await;
        if cancellation.is_cancelled()
            || self
                .store()?
                .entry_revision(&mother.id)
                .await
                .map_err(store_error)?
                != Some(mother.revision)
        {
            return Err(AdminError::conflict("恢复任务已暂停或资料变化"));
        }
        if let Some(session) = &outcome.session {
            mother.maintenance.session = Some(session.clone());
            login.web_session = Some(session.clone());
        }
        if let Some(snapshot) = &outcome.snapshot {
            mother.maintenance.team.snapshot = Some(snapshot.clone());
            mother.maintenance.team.snapshot_error = None;
        }
        if outcome.session.is_some() || outcome.snapshot.is_some() {
            self.save_team(mother).await?;
        }
        Ok(outcome)
    }

    async fn recovery_write(
        &self,
        mother: &mut ReloginEntry,
        login: &ReloginRequest,
        task: &mut RecoveryTask,
        operation: TeamOperation,
        child: Option<&ReloginEntry>,
        cancellation: &CancellationToken,
    ) -> Result<(), AdminError> {
        {
            let _gate = self.gate.lock().await;
            if cancellation.is_cancelled()
                || self.store()?.settings().await.map_err(store_error)?.paused
                || self
                    .store()?
                    .entry_revision(&mother.id)
                    .await
                    .map_err(store_error)?
                    != Some(mother.revision)
            {
                return Err(AdminError::conflict("恢复任务已暂停或资料变化"));
            }
            if let Some(child) = child
                && self
                    .store()?
                    .entry_revision(&child.id)
                    .await
                    .map_err(store_error)?
                    != Some(child.revision)
            {
                return Err(AdminError::conflict("子号资料已变化"));
            }
            match task.step {
                RecoveryStep::Join => task.join_sent = true,
                RecoveryStep::Confirm => task.confirm_sent = true,
                RecoveryStep::Switch => task.switch_sent = true,
                RecoveryStep::Remove => task.remove_sent = true,
                RecoveryStep::ManualRemove => task.manual_remove_sent = true,
                _ => return Err(AdminError::conflict("恢复写入阶段不合法")),
            }
            task.retry_mutation = false;
            task.mutation_started_at = Some(Utc::now());
            task.next_at = Utc::now()
                + chrono::Duration::seconds(task.settings.operation_interval_seconds.into());
            task.record("已记录发送意图，等待核实上游结果");
            let slot = mother
                .maintenance
                .team
                .recovery
                .tasks
                .iter_mut()
                .find(|t| t.id == task.id)
                .ok_or_else(|| AdminError::conflict("恢复任务已删除"))?;
            *slot = task.clone();
            self.save(mother).await?;
        }
        let result = self
            .provider
            .maintain_team(TeamRequest {
                login: login.clone(),
                operation,
                workspace_id: task.workspace_id.clone(),
                email: Some(task.email.clone()),
                member_id: Some(task.member_id.clone()),
                seat_type: if operation == TeamOperation::SwitchSeat {
                    "default"
                } else {
                    "prolite"
                }
                .into(),
                source_workspace_id: None,
                mutation: (operation == TeamOperation::SwitchSeat)
                    .then(|| (task.flow_id.clone(), task.mutation_id.clone())),
            })
            .await
            .map_err(|e| map_provider_error(e, "seat recovery mutation"));
        if let Ok(outcome) = &result
            && let Some(session) = &outcome.session
        {
            let _gate = self.gate.lock().await;
            if !cancellation.is_cancelled()
                && self
                    .store()?
                    .entry_revision(&mother.id)
                    .await
                    .map_err(store_error)?
                    == Some(mother.revision)
            {
                if let Some(original) = child {
                    if let Some(mut current) = self
                        .store()?
                        .entry(&original.id)
                        .await
                        .map_err(store_error)?
                        && current.revision == original.revision
                        && current.maintenance.recovery_owner.as_deref() == Some(&task.id)
                    {
                        current.maintenance.session = Some(session.clone());
                        self.save(&mut current).await?;
                    }
                } else {
                    mother.maintenance.session = Some(session.clone());
                    self.save(mother).await?;
                }
            }
        }
        result.map(|_| ())
    }

    pub(super) async fn recovery_step(
        &self,
        mother: &mut ReloginEntry,
        login: &mut ReloginRequest,
        task: &mut RecoveryTask,
        cancellation: &CancellationToken,
    ) -> Result<(), AdminError> {
        let child = self
            .store()?
            .entry(&task.entry_id)
            .await
            .map_err(store_error)?
            .filter(|e| {
                e.email.eq_ignore_ascii_case(&task.email)
                    && e.maintenance.recovery_owner.as_deref() == Some(&task.id)
            })
            .ok_or_else(|| AdminError::conflict("子号资料已删除、变化或预约失效"))?;
        if task.step == RecoveryStep::Dwell {
            let due = task
                .due_at
                .ok_or_else(|| AdminError::conflict("缺少停留截止时间"))?;
            if due > Utc::now() {
                task.next_at = due;
                return Ok(());
            }
        }
        if matches!(
            task.step,
            RecoveryStep::Cooldown | RecoveryStep::ManualCooldown
        ) {
            let manual = task.step == RecoveryStep::ManualCooldown;
            task.step = RecoveryStep::Done;
            task.status = if manual {
                RecoveryStatus::ManualDone
            } else {
                RecoveryStatus::Succeeded
            };
            task.lane = false;
            task.entry_lane = false;
            if manual {
                task.record("手动离队已结束；未标记自动恢复成功");
            } else {
                task.record("已核实成员离开、临停记录消失且普通席位恢复");
            }
            return Ok(());
        }
        let outcome = self
            .recovery_read(
                mother,
                login,
                task,
                TeamOperation::RecoverySnapshot,
                cancellation,
            )
            .await?;
        let snapshot = outcome
            .snapshot
            .filter(|s| s.workspace_id == task.workspace_id)
            .ok_or_else(|| AdminError::conflict("目标工作区快照缺失"))?;
        directory(&snapshot)?;
        let active = member(&snapshot, task)?;
        let held = snapshot
            .held_members
            .as_ref()
            .expect("validated")
            .iter()
            .any(|m| m.id == task.member_id || m.email.eq_ignore_ascii_case(&task.email));
        match task.step {
            RecoveryStep::ManualRemove => {
                if active.is_none() {
                    if snapshot
                        .invitations
                        .iter()
                        .any(|i| i.email.eq_ignore_ascii_case(&task.email))
                    {
                        return Err(AdminError::conflict(
                            "成员不在团队，但仍有邀请或申请，请先处理后继续",
                        ));
                    }
                    if task.lane && available(&snapshot)? < 1 {
                        return pending(task, "成员已离开，等待普通席位释放后结束手动离队");
                    }
                    advance(
                        task,
                        RecoveryStep::ManualCooldown,
                        if held {
                            "已核实成员离开；仍有临停记录，未标记席位恢复成功"
                        } else {
                            "已核实成员离开；已停止本次自动恢复"
                        },
                    );
                    task.next_at = Utc::now()
                        + chrono::Duration::seconds(task.settings.next_interval_seconds.into());
                } else {
                    if task.manual_remove_sent && !task.retry_mutation {
                        return pending(task, "手动离队请求已发送，等待实际成员离开");
                    }
                    let use_child = task
                        .manual_remove
                        .ok_or_else(|| AdminError::conflict("缺少手动离队方式"))?
                        == RecoveryRemove::ChildLeave;
                    if use_child && !task.exit_prepared {
                        advance(task, RecoveryStep::PrepareManualExit, "退出前准备子号登录");
                        return Ok(());
                    }
                    let pool = self.pool().await?;
                    let route = if use_child {
                        self.login_request(&child, &pool, Some(task.workspace_id.clone()))
                            .await?
                    } else {
                        login.clone()
                    };
                    self.recovery_write(
                        mother,
                        &route,
                        task,
                        if use_child {
                            TeamOperation::Leave
                        } else {
                            TeamOperation::Remove
                        },
                        use_child.then_some(&child),
                        cancellation,
                    )
                    .await?;
                    wait(task, "已发送手动离队请求，等待核实；不会继续自动换席");
                }
            }
            RecoveryStep::Inspect => {
                let target = candidate(&snapshot, &task.member_id, &mother.email)?;
                if !target.email.eq_ignore_ascii_case(&task.email) {
                    return Err(AdminError::conflict("临停成员邮箱已变化"));
                }
                advance(task, RecoveryStep::Join, "已核实原临停身份，等待拉回");
            }
            RecoveryStep::Join | RecoveryStep::Confirm | RecoveryStep::VerifyJoin => {
                if let Some(member) = active {
                    if member.seat_type != "prolite" {
                        return Err(AdminError::conflict("加入后不是 Premium 席位，未自动继续"));
                    }
                    if held {
                        return pending(task, "成员已加入，等待 Premium 临停记录解除");
                    }
                    let now = Utc::now();
                    task.joined_at = Some(now);
                    task.due_at =
                        Some(now + chrono::Duration::minutes(task.settings.dwell_minutes.into()));
                    advance(task, RecoveryStep::Dwell, "已确认原成员加入，开始停留");
                    task.next_at = task.due_at.expect("assigned");
                } else if task.step == RecoveryStep::VerifyJoin {
                    pending(task, "等待确认成员加入")?;
                } else {
                    let inspect = self
                        .recovery_read(mother, login, task, TeamOperation::Inspect, cancellation)
                        .await?;
                    if let Some(member) = inspect.member.as_ref()
                        && (member.id != task.member_id
                            || !member.email.eq_ignore_ascii_case(&task.email)
                            || !regular(member))
                    {
                        return Err(AdminError::conflict("成员身份变化，未继续拉回"));
                    }
                    if task.step == RecoveryStep::Join && (inspect.invited || inspect.requested) {
                        advance(
                            task,
                            RecoveryStep::Confirm,
                            "已核实邀请或申请，等待确认加入",
                        );
                    } else {
                        if task.step == RecoveryStep::Join {
                            let target = candidate(&snapshot, &task.member_id, &mother.email)?;
                            if !target.email.eq_ignore_ascii_case(&task.email) {
                                return Err(AdminError::conflict("临停身份已变化"));
                            }
                        } else if !inspect.invited && !inspect.requested {
                            if task.retry_mutation {
                                advance(
                                    task,
                                    RecoveryStep::Join,
                                    "未发现邀请或申请，重新核实后拉回",
                                );
                                task.retry_mutation = true;
                                return Ok(());
                            }
                            return pending(task, "邀请或申请尚未确认");
                        }
                        let sent = if task.step == RecoveryStep::Join {
                            task.join_sent
                        } else {
                            task.confirm_sent
                        };
                        if sent && !task.retry_mutation {
                            return Err(AdminError::conflict(
                                "上次发送结果尚未确认，未重复提交；核实后可重试",
                            ));
                        }
                        let operation = if task.step == RecoveryStep::Join {
                            match task.settings.join_method {
                                RecoveryJoin::MotherInvite => TeamOperation::Invite,
                                RecoveryJoin::ChildRequest => TeamOperation::RequestJoin,
                            }
                        } else if inspect.requested {
                            TeamOperation::Approve
                        } else if inspect.invited {
                            TeamOperation::Accept
                        } else {
                            return Err(AdminError::conflict("邀请或申请尚未确认，未继续"));
                        };
                        let use_child = matches!(
                            operation,
                            TeamOperation::RequestJoin | TeamOperation::Accept
                        );
                        let pool = self.pool().await?;
                        let route = if use_child {
                            self.login_request(&child, &pool, Some(task.workspace_id.clone()))
                                .await?
                        } else {
                            login.clone()
                        };
                        self.recovery_write(
                            mother,
                            &route,
                            task,
                            operation,
                            use_child.then_some(&child),
                            cancellation,
                        )
                        .await?;
                        let next = if task.step == RecoveryStep::Join {
                            RecoveryStep::Confirm
                        } else {
                            RecoveryStep::VerifyJoin
                        };
                        advance(task, next, "已发送，等待核实成员加入");
                    }
                }
            }
            RecoveryStep::Dwell => {
                if active.is_none_or(|m| m.seat_type != "prolite") {
                    return Err(AdminError::conflict("停留后成员或 Premium 席位已变化"));
                }
                advance(task, RecoveryStep::Switch, "停留结束，等待普通席位");
            }
            RecoveryStep::Switch => {
                let member =
                    active.ok_or_else(|| AdminError::conflict("成员已不在团队，未自动移出"))?;
                if member.seat_type == "default" && task.switch_sent {
                    task.lane = true;
                    advance(task, RecoveryStep::Remove, "已核实本任务切换为普通席位");
                } else {
                    if member.seat_type != "prolite" {
                        return Err(AdminError::conflict("席位已由其他操作改变，未自动移出"));
                    }
                    if task.switch_sent && !task.retry_mutation {
                        return pending(task, "席位切换结果待核实，未重复提交");
                    }
                    let capacity = available(&snapshot)?;
                    if capacity == 0 {
                        wait(task, "等待普通席位空闲，未购买席位");
                        return Ok(());
                    }
                    task.lane = true;
                    task.initial_available.get_or_insert(capacity);
                    self.recovery_write(
                        mother,
                        login,
                        task,
                        TeamOperation::SwitchSeat,
                        None,
                        cancellation,
                    )
                    .await?;
                    wait(task, "已发送席位切换，等待核实");
                }
            }
            RecoveryStep::Remove => {
                if active.is_none() {
                    if !task.remove_sent {
                        return Err(AdminError::conflict("成员已被其他操作移出，请人工核实"));
                    }
                    advance(
                        task,
                        RecoveryStep::VerifyRelease,
                        "已核实离队，等待席位释放",
                    );
                } else {
                    if !task.switch_sent || active.is_none_or(|m| m.seat_type != "default") {
                        return Err(AdminError::conflict(
                            "未核实本任务的普通席位切换，未移出成员",
                        ));
                    }
                    if task.remove_sent && !task.retry_mutation {
                        return pending(task, "移出结果待核实，未重复提交");
                    }
                    let use_child = task.settings.remove_method == RecoveryRemove::ChildLeave;
                    if use_child && !task.exit_prepared {
                        advance(task, RecoveryStep::PrepareExit, "退出前准备子号登录");
                        return Ok(());
                    }
                    let pool = self.pool().await?;
                    let route = if use_child {
                        self.login_request(&child, &pool, Some(task.workspace_id.clone()))
                            .await?
                    } else {
                        login.clone()
                    };
                    self.recovery_write(
                        mother,
                        &route,
                        task,
                        if use_child {
                            TeamOperation::RecoveryLeave
                        } else {
                            TeamOperation::RecoveryRemove
                        },
                        use_child.then_some(&child),
                        cancellation,
                    )
                    .await?;
                    advance(
                        task,
                        RecoveryStep::VerifyRelease,
                        "已发送离队操作，等待核实席位释放",
                    );
                }
            }
            RecoveryStep::VerifyRelease => {
                if active.is_none()
                    && !held
                    && !snapshot
                        .invitations
                        .iter()
                        .any(|i| i.email.eq_ignore_ascii_case(&task.email))
                    && available(&snapshot)? >= 1
                {
                    advance(
                        task,
                        RecoveryStep::Cooldown,
                        "成员已离开且席位已释放，等待操作间隔",
                    );
                    task.next_at = Utc::now()
                        + chrono::Duration::seconds(task.settings.next_interval_seconds.into());
                } else if active.is_some() {
                    task.step = RecoveryStep::Remove;
                    pending(task, "移出请求已发送，等待实际离队")?;
                } else {
                    pending(task, "等待临停记录消失及普通席位恢复")?;
                }
            }
            RecoveryStep::Prepare
            | RecoveryStep::PrepareExit
            | RecoveryStep::PrepareManualExit
            | RecoveryStep::Cooldown
            | RecoveryStep::ManualCooldown
            | RecoveryStep::Done => return Err(AdminError::conflict("恢复任务阶段不合法")),
        }
        Ok(())
    }
}
