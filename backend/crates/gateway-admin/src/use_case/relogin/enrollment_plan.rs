use super::*;

impl DefaultReloginService {
    pub(super) async fn inherit_import_settings(
        &self,
        entry: &ReloginEntry,
        enrollment: &mut ReloginEnrollment,
    ) -> Result<(), AdminError> {
        if let Some(route) = &entry.maintenance.import_egress {
            let original = enrollment.config.clone();
            team::inherit_egress(&mut enrollment.config, route);
            if original != enrollment.config {
                self.resolve_plan_settings(enrollment, None).await?;
            }
        }
        Ok(())
    }

    async fn resolve_plan_settings(
        &self,
        enrollment: &mut ReloginEnrollment,
        template: Option<&ReloginTemplateSelection>,
    ) -> Result<(), AdminError> {
        if let Some(selection) = template {
            let template = self.templates.resolve(selection.clone()).await?;
            enrollment.config.name = template.config.name;
            enrollment.config.turn_state_injection_enabled = enrollment
                .config
                .turn_state_injection_enabled
                .or(template.config.turn_state_injection_enabled);
        }
        enrollment.settings()?;
        self.store()?
            .validate_template_references(&enrollment.config)
            .await
            .map_err(super::super::account_templates::template_error)
    }

    pub(super) async fn arrange_imported_enrollments(
        &self,
        command: ImportedEnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        let ImportedEnrollmentPlanCommand {
            revisions,
            mode,
            when,
            mut enrollment,
            template,
            quota_rule,
        } = command;
        validate_ids(&revisions.keys().cloned().collect::<Vec<_>>())?;
        if mode == EnrollmentPlanMode::Cancel {
            return Err(AdminError::invalid("请在对应账号的安排中取消计划"));
        }
        self.validate_plan_timing(mode, when).await?;
        self.resolve_plan_settings(&mut enrollment, template.as_ref())
            .await?;
        let gate = self.gate.lock().await;
        let mut entries: BTreeMap<_, _> = self
            .entries()
            .await?
            .into_iter()
            .map(|e| (e.id.clone(), e))
            .collect();
        let pool = self.pool().await?;
        let quota_trigger = quota_trigger(mode, quota_rule, &pool)?;
        let mut results = Vec::with_capacity(revisions.len());
        for (id, revision) in revisions {
            let outcome = async {
                let entry = entries
                    .get_mut(&id)
                    .ok_or_else(|| AdminError::not_found("资料不存在"))?;
                if entry.revision != revision
                    || entry.status != ReloginStatus::Pending
                    || entry.enrollment_plan.is_some()
                    || entry.enrollment.is_some()
                    || entry.maintenance.blocks_login()
                    || gate.active.contains_key(&entry.email)
                    || !matching_accounts(entry, &pool).is_empty()
                {
                    return Err(AdminError::conflict("资料已变化、已有安排或已入池"));
                }
                entry.validate_totp()?;
                let mut enrollment = enrollment.clone();
                self.inherit_import_settings(entry, &mut enrollment).await?;
                Self::apply_enrollment_plan(
                    entry,
                    mode,
                    when,
                    enrollment,
                    template.clone(),
                    quota_trigger.clone(),
                    &pool,
                )?;
                entry.revision = revision
                    .checked_add(1)
                    .filter(|r| *r <= i64::MAX as u64)
                    .ok_or_else(|| AdminError::internal("重登资料版本超出范围"))?;
                entry.updated_at = Utc::now();
                self.store()?
                    .save_enrollment_plan(entry, revision, context)
                    .await
                    .map_err(store_error)
            }
            .await;
            results.push(result(id, outcome));
        }
        Ok(results)
    }
    pub(super) async fn arrange_enrollment(
        &self,
        command: EnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let gate = self.gate.lock().await;
        let entry = self
            .entries()
            .await?
            .into_iter()
            .find(|row| row.id == command.id)
            .ok_or_else(|| AdminError::not_found("账号资料不存在"))?;
        let pool = self.pool().await?;
        self.edit_enrollment_plan(entry, command, &gate, &pool, context, false)
            .await
    }

    pub(super) async fn arrange_enrollment_batch(
        &self,
        command: BatchEnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        validate_ids(&command.revisions.keys().cloned().collect::<Vec<_>>())?;
        self.validate_plan_timing(command.mode, command.when)
            .await?;
        let gate = self.gate.lock().await;
        let mut entries: BTreeMap<_, _> = self
            .entries()
            .await?
            .into_iter()
            .map(|entry| (entry.id.clone(), entry))
            .collect();
        let pool = self.pool().await?;
        // Reject an invalid shared rule before committing any member of the batch.
        quota_trigger(command.mode, command.quota_rule.clone(), &pool)?;
        let mut results = Vec::with_capacity(command.revisions.len());
        for (id, revision) in command.revisions {
            let outcome = match entries.remove(&id) {
                Some(entry) => {
                    self.edit_enrollment_plan(
                        entry,
                        EnrollmentPlanCommand {
                            id: id.clone(),
                            revision,
                            mode: command.mode,
                            when: command.when,
                            enrollment: command.enrollment.clone(),
                            template: command.template.clone(),
                            quota_rule: command.quota_rule.clone(),
                        },
                        &gate,
                        &pool,
                        context,
                        command.keep_existing_settings,
                    )
                    .await
                }
                None => Err(AdminError::not_found("账号资料不存在")),
            };
            results.push(result(id, outcome));
        }
        Ok(results)
    }

    async fn edit_enrollment_plan(
        &self,
        mut entry: ReloginEntry,
        mut command: EnrollmentPlanCommand,
        gate: &Gate,
        pool: &[AccountRecord],
        context: &MutationContext,
        keep_existing_settings: bool,
    ) -> Result<(), AdminError> {
        if entry.revision != command.revision {
            return Err(AdminError::conflict("资料已变化，请刷新后重新确认"));
        }
        if entry.status.active()
            || entry.status == ReloginStatus::Uncertain
            || gate.active.contains_key(&entry.email)
            || entry.maintenance.blocks_login()
        {
            return Err(AdminError::conflict("请先完成或取消当前账号任务"));
        }
        if !matching_accounts(&entry, pool).is_empty() {
            return Err(AdminError::conflict(
                "账号已在号池中，请通过账号维护更新凭据",
            ));
        }
        let confirmed = command
            .quota_rule
            .as_ref()
            .is_some_and(|rule| rule.monitor_binding.is_some());
        let quota_trigger = quota_trigger(command.mode, command.quota_rule, pool)?;
        // Legacy callers may edit the original rule, but cannot silently adopt
        // another identity that has taken over the same pool row.
        if !confirmed
            && let Some(new) = &quota_trigger
            && let Some(old) = entry
                .enrollment_plan
                .as_ref()
                .and_then(|plan| plan.quota_trigger.as_ref())
            && old.rule.account_id == new.rule.account_id
            && (old.user_id != new.user_id || old.workspace_id != new.workspace_id)
        {
            return Err(AdminError::conflict("监控账号身份已变化，请重新选择"));
        }
        if command.mode == EnrollmentPlanMode::Cancel {
            let plan = entry
                .enrollment_plan
                .as_mut()
                .filter(|plan| plan.state.waiting())
                .ok_or_else(|| AdminError::conflict("当前没有待执行的安排"))?;
            plan.state = EnrollmentPlanState::Draft;
            plan.when = None;
            plan.quota_trigger = None;
            // An early attempt can retain its own pending push or retry intent.
            // Cancelling the plan must also disarm that enrollment, keeping settings.
            entry.clear_enrollment();
            entry.next_attempt_at = None;
            entry.message = "已取消安排，保留入池设置".to_owned();
        } else {
            entry.validate_totp()?;
            self.validate_plan_timing(command.mode, command.when)
                .await?;
            let saved = keep_existing_settings
                .then(|| {
                    entry
                        .enrollment_plan
                        .as_ref()
                        .map(|plan| (plan.enrollment.clone(), plan.template.clone()))
                        .or_else(|| {
                            entry
                                .enrollment
                                .clone()
                                .map(|enrollment| (enrollment, None))
                        })
                })
                .flatten();
            let preserving = saved.is_some();
            let mut enrollment = if let Some((mut enrollment, template)) = saved {
                // Rescheduling preserves frozen account settings, but this administrator
                // owns the new execution intent and its subsequent audit context.
                enrollment.context = context.clone();
                command.template = template;
                enrollment
            } else {
                command
                    .enrollment
                    .ok_or_else(|| AdminError::invalid("缺少入池设置"))?
            };
            if !preserving && let Some(route) = &entry.maintenance.import_egress {
                team::inherit_egress(&mut enrollment.config, route);
            }
            self.resolve_plan_settings(
                &mut enrollment,
                if preserving {
                    None
                } else {
                    command.template.as_ref()
                },
            )
            .await?;
            Self::apply_enrollment_plan(
                &mut entry,
                command.mode,
                command.when,
                enrollment,
                command.template,
                quota_trigger,
                pool,
            )?;
        }
        let expected = entry.revision;
        entry.revision = expected
            .checked_add(1)
            .filter(|revision| *revision <= i64::MAX as u64)
            .ok_or_else(|| AdminError::internal("重登资料版本超出范围"))?;
        entry.updated_at = Utc::now();
        self.store()?
            .save_enrollment_plan(&mut entry, expected, context)
            .await
            .map_err(store_error)
    }

    async fn validate_plan_timing(
        &self,
        mode: EnrollmentPlanMode,
        when: Option<DateTime<Utc>>,
    ) -> Result<(), AdminError> {
        if mode == EnrollmentPlanMode::Now
            && self.store()?.settings().await.map_err(store_error)?.paused
        {
            return Err(AdminError::conflict("重登队列已暂停"));
        }
        if mode == EnrollmentPlanMode::Scheduled {
            if when.is_none_or(|time| time <= Utc::now()) {
                return Err(AdminError::invalid("请选择晚于现在的执行时间"));
            }
        } else if when.is_some() {
            return Err(AdminError::invalid("仅定时执行可指定执行时间"));
        }
        Ok(())
    }

    fn apply_enrollment_plan(
        entry: &mut ReloginEntry,
        mode: EnrollmentPlanMode,
        when: Option<DateTime<Utc>>,
        enrollment: ReloginEnrollment,
        template: Option<ReloginTemplateSelection>,
        quota_trigger: Option<EnrollmentQuotaTrigger>,
        pool: &[AccountRecord],
    ) -> Result<(), AdminError> {
        entry.clear_enrollment();
        entry.maintenance.import_egress = Some((&enrollment.config).into());
        if mode != EnrollmentPlanMode::Draft {
            entry.maintenance.login_paused = false;
        }
        entry.manual_push_context = None;
        entry.automatic_job = false;
        entry.automatic_attempts = 0;
        entry.next_attempt_at = None;
        entry.stop_reason = None;
        let previous_schedule = if mode == EnrollmentPlanMode::Now {
            entry
                .enrollment_plan
                .take()
                .filter(|plan| plan.state.waiting())
        } else {
            None
        };
        let quota_trigger = quota_trigger.map(|new| {
            entry
                .enrollment_plan
                .as_ref()
                .filter(|plan| plan.state.waiting())
                .and_then(|plan| plan.quota_trigger.as_ref())
                .filter(|old| {
                    old.rule == new.rule
                        && old.user_id == new.user_id
                        && old.workspace_id == new.workspace_id
                })
                .cloned()
                .unwrap_or(new)
        });
        let latched = quota_trigger
            .as_ref()
            .is_some_and(|trigger| trigger.triggered_at.is_some());
        entry.enrollment_plan = Some(ReloginEnrollmentPlan {
            state: if mode == EnrollmentPlanMode::Scheduled {
                EnrollmentPlanState::Scheduled
            } else if latched {
                EnrollmentPlanState::QuotaTriggered
            } else if mode == EnrollmentPlanMode::Quota {
                EnrollmentPlanState::WaitingQuota
            } else {
                EnrollmentPlanState::Draft
            },
            when,
            enrollment,
            template,
            quota_trigger,
        });
        entry.message = if mode == EnrollmentPlanMode::Scheduled {
            "已安排定时入池"
        } else if latched {
            "已触发，等待登录入池"
        } else if mode == EnrollmentPlanMode::Quota {
            "等待触发条件"
        } else {
            "入池设置已保存"
        }
        .to_owned();
        if mode == EnrollmentPlanMode::Now {
            Self::activate_enrollment_plan(entry, pool)?;
            // The early attempt owns its enrollment. Its original schedule
            // remains durable until an actual pool commit, even on failure.
            if previous_schedule.is_some() {
                entry.enrollment_plan = previous_schedule;
            }
        }
        Ok(())
    }

    pub(super) fn activate_enrollment_plan(
        entry: &mut ReloginEntry,
        pool: &[AccountRecord],
    ) -> Result<(), AdminError> {
        if !matching_accounts(entry, pool).is_empty() {
            return Err(AdminError::conflict("账号已在号池中，未执行新账号入池"));
        }
        workspace::prepare_queue(entry, pool, ReloginWorkspaceMode::Original)?;
        let plan = entry
            .enrollment_plan
            .as_mut()
            .ok_or_else(|| AdminError::invalid("入池安排不存在"))?;
        plan.state = EnrollmentPlanState::Running;
        plan.when = None;
        entry.enrollment = Some(plan.enrollment.clone());
        entry.credential = None;
        entry.synced_at = None;
        entry.maintenance.login_paused = false;
        entry.automatic_job = false;
        entry.manual_push_context = None;
        entry.status = ReloginStatus::Queued;
        entry.message = "等待登录验证并入池".to_owned();
        Ok(())
    }
}

pub(super) fn view(
    entry: &ReloginEntry,
    exit_label: &str,
    credential_exit_label: &str,
    pool: &[AccountRecord],
) -> Option<ReloginEnrollmentPlanView> {
    // Existing immediate imports already persist their complete enrollment settings.
    let legacy = entry
        .enrollment
        .as_ref()
        .map(|enrollment| ReloginEnrollmentPlan {
            state: EnrollmentPlanState::Running,
            when: None,
            enrollment: enrollment.clone(),
            template: None,
            quota_trigger: None,
        });
    let plan = entry.enrollment_plan.as_ref().or(legacy.as_ref())?;
    let state = match plan.state {
        EnrollmentPlanState::Draft => "draft",
        EnrollmentPlanState::Scheduled => "scheduled",
        EnrollmentPlanState::WaitingQuota => "waiting_quota",
        EnrollmentPlanState::QuotaTriggered => "quota_triggered",
        EnrollmentPlanState::Done => "done",
        EnrollmentPlanState::CompletedEarly => "completed_early",
        EnrollmentPlanState::Failed => "failed",
        EnrollmentPlanState::Running => match entry.status {
            ReloginStatus::Failed => {
                if entry.automatic_stop_reason().is_some() {
                    "verification"
                } else {
                    "failed"
                }
            }
            ReloginStatus::AwaitingWorkspace => "verification",
            ReloginStatus::Uncertain => "uncertain",
            ReloginStatus::Queued => "queued",
            _ => "running",
        },
    };
    let mut config = plan.enrollment.config.clone();
    config.model_access = plan.enrollment.model_access.clone();
    let monitor = plan
        .quota_trigger
        .as_ref()
        .and_then(|trigger| pool.iter().find(|account| trigger.matches_monitor(account)));
    Some(ReloginEnrollmentPlanView {
        state,
        when: plan.when,
        quota_rule: plan
            .quota_trigger
            .as_ref()
            .map(|trigger| trigger.rule.clone()),
        quota_monitor_binding: monitor.map(AccountRecord::monitor_binding),
        quota_account_label: monitor.map(|account| {
            account
                .custom_name
                .as_ref()
                .or(account.email.as_ref())
                .unwrap_or(&account.name)
                .clone()
        }),
        quota_triggered_at: plan
            .quota_trigger
            .as_ref()
            .and_then(|trigger| trigger.triggered_at),
        quota_trigger_reason: plan.quota_trigger.as_ref().and_then(|trigger| {
            trigger
                .triggered_at
                .map(|_| trigger.reason.unwrap_or(EnrollmentCondition::WeeklyQuota))
        }),
        config,
        custom_name: plan.enrollment.custom_name.clone(),
        purchase_cost: plan.enrollment.purchase_cost.clone(),
        quality_template: plan.enrollment.quality_template.clone(),
        template: plan.template.clone(),
        exit_label: exit_label.to_owned(),
        credential_exit_label: credential_exit_label.to_owned(),
    })
}

fn quota_trigger(
    mode: EnrollmentPlanMode,
    rule: Option<EnrollmentQuotaRule>,
    pool: &[AccountRecord],
) -> Result<Option<EnrollmentQuotaTrigger>, AdminError> {
    if mode != EnrollmentPlanMode::Quota {
        if rule.is_some() {
            return Err(AdminError::invalid("仅按条件触发可指定触发规则"));
        }
        return Ok(None);
    }
    let mut rule = rule.ok_or_else(|| AdminError::invalid("请选择监控账号及触发条件"))?;
    rule.validate().map_err(AdminError::invalid)?;
    let account = pool
        .iter()
        .find(|account| {
            account.id == rule.account_id
                && account.provider_kind.as_str() == "openai"
                && account.authentication_kind == "oauth"
        })
        .ok_or_else(|| AdminError::invalid("请选择号池中的 Codex 账号"))?;
    if rule
        .monitor_binding
        .take()
        .is_some_and(|binding| binding != account.monitor_binding())
    {
        return Err(AdminError::conflict("监控账号身份已变化，请重新选择"));
    }
    Ok(Some(EnrollmentQuotaTrigger {
        rule,
        user_id: account.upstream_user_id.clone(),
        workspace_id: account.upstream_account_id.clone(),
        // The store arms each new probe condition at its own save, not batch start.
        armed_at: None,
        reason: None,
        triggered_at: None,
    }))
}
