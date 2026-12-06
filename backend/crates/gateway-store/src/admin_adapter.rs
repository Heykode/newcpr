//! Admin 认证与设置 adapter。

use super::*;

pub(crate) struct AdminAuthStoreAdapter {
    pub(crate) security: postgres::PgAdminSecurityAuditRepository,
    pub(crate) settings: postgres::PgRuntimeSettingsRepository,
    pub(crate) state: redis::RedisAdminAuthStateRepository,
}

pub(crate) struct AdminSettingsStoreAdapter {
    pub(crate) control_plane: postgres::PgControlPlaneRepository,
    pub(crate) notifications: postgres::PgNotificationRepository,
}

#[async_trait::async_trait]
impl SettingsStore for AdminSettingsStoreAdapter {
    async fn load_pricing(&self) -> AdminStoreResult<gateway_admin::model::pricing::StoredPricing> {
        self.control_plane
            .load_pricing()
            .await
            .map_err(|error| admin_store_error("model pricing", error))
    }

    async fn sync_pricing(
        &self,
        changes: gateway_admin::model::pricing::PricingSyncChanges,
        context: &MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::Revision> {
        let audit = mutation_audit(
            context,
            "model_pricing.sync",
            "model_pricing",
            "models.dev",
            vec!["synced".to_owned()],
        );
        let revision = self
            .control_plane
            .sync_pricing(changes, audit)
            .await
            .map_err(|error| admin_store_error("model pricing sync", error))?;
        admin_revision(revision)
    }

    async fn update_pricing(
        &self,
        command: gateway_admin::model::pricing::UpdatePricing,
        context: &MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::Revision> {
        let audit = mutation_audit(
            context,
            "model_pricing.update",
            "model_pricing",
            &command.provider,
            command.models.clone(),
        );
        let revision = self
            .control_plane
            .update_pricing(command, audit)
            .await
            .map_err(|error| admin_store_error("model pricing", error))?;
        admin_revision(revision)
    }

    async fn load_notification_channels(
        &self,
    ) -> AdminStoreResult<gateway_admin::model::notifications::StoredNotificationChannels> {
        self.notifications
            .load_channels()
            .await
            .map_err(|error| admin_store_error("notification channels", error))
    }

    async fn replace_notification_channels(
        &self,
        command: gateway_admin::model::notifications::ReplaceNotificationChannels,
        context: &MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::notifications::NotificationChannelsView> {
        self.notifications
            .replace_channels(command, context)
            .await
            .map_err(|error| admin_store_error("notification channels", error))
    }
    async fn load_user_agent_override(
        &self,
        provider_kind: &gateway_core::routing::ProviderKind,
    ) -> AdminStoreResult<gateway_core::provider_ports::ProviderUserAgentOverride> {
        self.control_plane
            .load_user_agent_override(provider_kind)
            .await
            .map_err(|error| admin_store_error("outbound user-agent", error))
    }

    async fn replace_user_agent_override(
        &self,
        provider_kind: &gateway_core::routing::ProviderKind,
        selection: gateway_core::provider_ports::ProviderUserAgentOverride,
        context: &MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::Revision> {
        let revision = self
            .control_plane
            .replace_user_agent_override(
                provider_kind,
                selection,
                mutation_audit(
                    context,
                    "outbound_user_agent.replace",
                    "provider_outbound_user_agents",
                    provider_kind.as_str(),
                    vec![
                        "mode".to_owned(),
                        "custom_user_agent".to_owned(),
                        "configuration_json".to_owned(),
                    ],
                ),
            )
            .await
            .map_err(|error| admin_store_error("outbound user-agent", error))?;
        admin_revision(revision)
    }

    async fn load_runtime_settings(&self) -> AdminStoreResult<AdminRuntimeSettings> {
        let snapshot = postgres::ControlPlaneRepository::load_control_plane(&self.control_plane)
            .await
            .map_err(|error| admin_store_error("runtime settings", error))?;
        admin_runtime_settings(snapshot.settings)
    }

    async fn admin_api_key_exists(&self) -> AdminStoreResult<bool> {
        postgres::ControlPlaneRepository::load_control_plane(&self.control_plane)
            .await
            .map(|snapshot| snapshot.settings.admin_api_key.is_some())
            .map_err(|error| admin_store_error("admin API key", error))
    }

    async fn replace_runtime_settings(
        &self,
        command: ReplaceRuntimeSettings,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminRuntimeSettings> {
        let current = postgres::ControlPlaneRepository::load_control_plane(&self.control_plane)
            .await
            .map_err(|error| admin_store_error("runtime settings", error))?;
        let has_prompt_rewrite_rules = command.prompt_rewrite_rules.is_some();
        let replacement = postgres::ControlPlaneReplacement {
            expected_revision: store_revision(command.expected_revision)?,
            settings: postgres::RuntimeSettingsUpdate {
                provider_settings: command.provider_settings,
                prompt_rewrite_rules: command.prompt_rewrite_rules,
                request_profile_updates: command.request_profile_updates,
                codex_privacy_policy: command.codex_privacy_policy,
                account_affinity: command.account_affinity,
                excel_default_models: current.settings.excel_default_models,
                turn_state_injection_enabled: command.turn_state_injection_enabled,
                turn_state_probe_proxy_id: command.turn_state_probe_proxy_id,
                turn_state_probe_concurrency: command.turn_state_probe_concurrency,
                turn_state_models: command.turn_state_models.map_or_else(
                    || current.settings.turn_state_models,
                    |models| {
                        models
                            .into_iter()
                            .map(|model| model.as_str().to_owned())
                            .collect()
                    },
                ),
                responses_max_decompressed_body_bytes: command
                    .responses_max_decompressed_body_bytes
                    .unwrap_or(current.settings.responses_max_decompressed_body_bytes),
                refresh_margin_seconds: command.refresh_margin_seconds,
                refresh_concurrency: command.refresh_concurrency,
                max_concurrent_per_account: command.max_concurrent_per_account,
                openai_request_settings: command.openai_request_settings,
                openai_websocket_pool: command.openai_websocket_pool,
                openai_guardian_reserved_concurrency: command
                    .openai_guardian_reserved_concurrency
                    .unwrap_or(current.settings.openai_guardian_reserved_concurrency),
                account_warmup_enabled: command
                    .account_warmup_enabled
                    .unwrap_or(current.settings.account_warmup_enabled),
                account_warmup_cron: command
                    .account_warmup_cron
                    .unwrap_or(current.settings.account_warmup_cron),
                account_warmup_model: command
                    .account_warmup_model
                    .unwrap_or(current.settings.account_warmup_model),
                codex_quota_overdraft_enabled: command
                    .codex_quota_overdraft_enabled
                    .unwrap_or(current.settings.codex_quota_overdraft_enabled),
                codex_quota_overdraft_probe_model: command
                    .codex_quota_overdraft_probe_model
                    .unwrap_or(current.settings.codex_quota_overdraft_probe_model),
                request_interval_ms: command.request_interval_ms,
                session_affinity_ttl_hours: command.session_affinity_ttl_hours,
                rotation_strategy: command.rotation_strategy.as_str().to_owned(),
                quota_reset_window_weights: command.quota_reset_window_weights,
                model_mappings: store_model_mappings(command.model_mappings),
                min_codex_desktop_version: command.min_codex_desktop_version,
                min_codex_cli_version: command.min_codex_cli_version,
                usage_retention_days: command.usage_retention_days,
                ops_event_retention_days: command.ops_event_retention_days,
                audit_retention_days: command.audit_retention_days,
                request_tuning: command.request_tuning,
            },
            audit: mutation_audit(
                context,
                "settings.replace",
                "runtime_settings",
                "1",
                vec![
                    "provider_settings_json".to_owned(),
                    "model_mappings_json".to_owned(),
                    "turn_state_injection_enabled".to_owned(),
                    "turn_state_models".to_owned(),
                    "turn_state_probe_proxy_id".to_owned(),
                    "turn_state_probe_concurrency".to_owned(),
                    "responses_max_decompressed_body_bytes".to_owned(),
                    "refresh_margin_seconds".to_owned(),
                    "refresh_concurrency".to_owned(),
                    "max_concurrent_per_account".to_owned(),
                    "request_interval_ms".to_owned(),
                    "session_affinity_ttl_hours".to_owned(),
                    "account_affinity".to_owned(),
                    "codex_quota_overdraft".to_owned(),
                    "rotation_strategy".to_owned(),
                    "quota_reset_window_weights_json".to_owned(),
                    "min_codex_desktop_version".to_owned(),
                    "min_codex_cli_version".to_owned(),
                    "retention".to_owned(),
                ]
                .into_iter()
                .chain(has_prompt_rewrite_rules.then(|| "prompt_rewrite_rules_json".to_owned()))
                .collect(),
            ),
        };
        let snapshot = postgres::ControlPlaneRepository::replace_control_plane(
            &self.control_plane,
            replacement,
        )
        .await
        .map_err(|error| admin_store_error("runtime settings", error))?;
        admin_runtime_settings(snapshot.settings)
    }

    async fn replace_admin_api_key(
        &self,
        key: AdminApiKey,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        self.replace_admin_api_key_value(Some(key.expose_for_auth().to_owned()), context)
            .await
    }

    async fn delete_admin_api_key(
        &self,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        self.replace_admin_api_key_value(None, context).await
    }
}

impl AdminSettingsStoreAdapter {
    async fn replace_admin_api_key_value(
        &self,
        admin_api_key: Option<String>,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        let exists = admin_api_key.is_some();
        let revision = postgres::ControlPlaneRepository::replace_admin_api_key(
            &self.control_plane,
            admin_api_key,
            mutation_audit(
                context,
                if exists {
                    "admin_api_key.replace"
                } else {
                    "admin_api_key.delete"
                },
                "runtime_settings",
                "1",
                vec!["admin_api_key".to_owned()],
            ),
        )
        .await
        .map_err(|error| admin_store_error("admin API key", error))?;
        Ok(AdminApiKeyMutation {
            config_revision: admin_revision(revision)?,
            exists,
        })
    }
}

pub(crate) fn admin_runtime_settings(
    settings: postgres::RuntimeSettings,
) -> AdminStoreResult<AdminRuntimeSettings> {
    let rotation_strategy = AdminRotationStrategy::parse(settings.rotation_strategy.as_str())
        .ok_or_else(|| {
            AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                "runtime settings",
                "rotation strategy is invalid",
            )
        })?;
    let model_mappings = settings
        .model_mappings
        .into_iter()
        .map(|(public, upstream)| {
            let public = gateway_core::routing::PublicModelId::new(public).map_err(|_| {
                AdminStoreError::new(
                    AdminStoreErrorKind::Invalid,
                    "runtime settings",
                    "public model mapping is invalid",
                )
            })?;
            let upstream = gateway_core::routing::UpstreamModelId::new(upstream).map_err(|_| {
                AdminStoreError::new(
                    AdminStoreErrorKind::Invalid,
                    "runtime settings",
                    "upstream model mapping is invalid",
                )
            })?;
            Ok((public, upstream))
        })
        .collect::<AdminStoreResult<ModelMappings>>()?;
    Ok(AdminRuntimeSettings {
        prompt_rewrite_rules: settings.prompt_rewrite_rules,
        provider_settings: settings.provider_settings,
        request_profiles: settings.request_profiles,
        codex_privacy_policy: settings.codex_privacy_policy,
        openai_request_settings: settings.openai_request_settings,
        openai_websocket_pool: settings.openai_websocket_pool,
        config_revision: admin_revision(settings.settings_revision)?,
        excel_default_models: settings.excel_default_models,
        turn_state_injection_enabled: settings.turn_state_injection_enabled,
        turn_state_probe_proxy_id: settings.turn_state_probe_proxy_id,
        turn_state_probe_concurrency: settings.turn_state_probe_concurrency,
        turn_state_models: settings
            .turn_state_models
            .into_iter()
            .map(|model| {
                gateway_core::routing::UpstreamModelId::new(model).map_err(|_| {
                    AdminStoreError::new(
                        AdminStoreErrorKind::Invalid,
                        "runtime settings",
                        "turn state model is invalid",
                    )
                })
            })
            .collect::<AdminStoreResult<Vec<_>>>()?,
        responses_max_decompressed_body_bytes: settings.responses_max_decompressed_body_bytes,
        model_mappings,
        refresh_margin_seconds: settings.refresh_margin_seconds,
        refresh_concurrency: settings.refresh_concurrency,
        max_concurrent_per_account: settings.max_concurrent_per_account,
        openai_guardian_reserved_concurrency: settings.openai_guardian_reserved_concurrency,
        account_warmup_enabled: settings.account_warmup_enabled,
        account_warmup_cron: settings.account_warmup_cron,
        account_warmup_model: settings.account_warmup_model,
        codex_quota_overdraft_enabled: settings.codex_quota_overdraft_enabled,
        codex_quota_overdraft_probe_model: settings.codex_quota_overdraft_probe_model,
        request_interval_ms: settings.request_interval_ms,
        session_affinity_ttl_hours: settings.session_affinity_ttl_hours,
        account_affinity: settings.account_affinity,
        rotation_strategy,
        quota_reset_window_weights: settings.quota_reset_window_weights,
        min_codex_desktop_version: settings.min_codex_desktop_version,
        min_codex_cli_version: settings.min_codex_cli_version,
        usage_retention_days: settings.usage_retention_days,
        ops_event_retention_days: settings.ops_event_retention_days,
        audit_retention_days: settings.audit_retention_days,
        request_tuning: settings.request_tuning,
        updated_at: settings.updated_at,
    })
}

pub(crate) fn store_model_mappings(
    mappings: ModelMappings,
) -> std::collections::BTreeMap<String, String> {
    mappings
        .into_iter()
        .map(|(public, upstream)| (public.as_str().to_owned(), upstream.as_str().to_owned()))
        .collect()
}

#[async_trait::async_trait]
impl AuthStore for AdminAuthStoreAdapter {
    async fn change_password(
        &self,
        admin_user_id: &str,
        expected_hash: &str,
        password_hash: &str,
        audit: AdminAuditModel,
    ) -> AdminStoreResult<bool> {
        postgres::AdminSecurityAuditRepository::change_password(
            &self.security,
            admin_user_id,
            expected_hash,
            password_hash,
            store_auth_audit(audit)?,
        )
        .await
        .map_err(|error| admin_store_error("administrator password", error))
    }

    async fn consume_password_change_attempt(
        &self,
        admin_user_id: &str,
        limit: u32,
        window_seconds: u64,
    ) -> AdminStoreResult<bool> {
        redis::AdminAuthStateRepository::consume_password_change_attempt(
            &self.state,
            admin_user_id,
            limit,
            window_seconds,
        )
        .await
        .map_err(|error| admin_store_error("password change limit", error))
    }

    async fn load_password_hash(&self, admin_user_id: &str) -> AdminStoreResult<Option<String>> {
        postgres::AdminSecurityAuditRepository::password_hash(&self.security, admin_user_id)
            .await
            .map_err(|error| admin_store_error("admin authentication", error))
    }

    async fn create_password_hash_if_absent(
        &self,
        admin_user_id: &str,
        password_hash: &str,
    ) -> AdminStoreResult<bool> {
        postgres::AdminSecurityAuditRepository::create_password_hash_if_absent(
            &self.security,
            admin_user_id,
            password_hash,
        )
        .await
        .map_err(|error| admin_store_error("admin authentication", error))
    }

    async fn load_admin_api_key(&self) -> AdminStoreResult<Option<AdminApiKey>> {
        postgres::RuntimeSettingsRepository::load_runtime_settings(&self.settings)
            .await
            .map(|settings| settings.admin_api_key.map(AdminApiKey::new))
            .map_err(|error| admin_store_error("admin API key", error))
    }

    async fn load_session(&self, session_id: &str) -> AdminStoreResult<Option<AdminSession>> {
        redis::AdminAuthStateRepository::load_admin_session(&self.state, session_id)
            .await
            .map(|session| {
                session.map(|record| AdminSession {
                    admin_user_id: record.admin_user_id,
                    credential_fingerprint: record.credential_fingerprint,
                    expires_at: record.expires_at,
                    absolute_expires_at: record.absolute_expires_at,
                    renewal: record.renewal,
                })
            })
            .map_err(|error| admin_store_error("admin session", error))
    }

    async fn store_session(
        &self,
        session_id: &str,
        session: &AdminSession,
    ) -> AdminStoreResult<()> {
        redis::AdminAuthStateRepository::store_admin_session(
            &self.state,
            session_id,
            &redis::AdminSessionRecord {
                admin_user_id: session.admin_user_id.clone(),
                credential_fingerprint: session.credential_fingerprint.clone(),
                expires_at: session.expires_at,
                absolute_expires_at: session.absolute_expires_at,
                renewal: session.renewal.clone(),
            },
        )
        .await
        .map_err(|error| admin_store_error("admin session", error))
    }

    async fn delete_session(&self, session_id: &str) -> AdminStoreResult<Option<AdminSession>> {
        redis::AdminAuthStateRepository::delete_admin_session(&self.state, session_id)
            .await
            .map(|session| {
                session.map(|record| AdminSession {
                    admin_user_id: record.admin_user_id,
                    credential_fingerprint: record.credential_fingerprint,
                    expires_at: record.expires_at,
                    absolute_expires_at: record.absolute_expires_at,
                    renewal: record.renewal,
                })
            })
            .map_err(|error| admin_store_error("admin session", error))
    }

    async fn compare_exchange_session(
        &self,
        session_id: &str,
        expected: &AdminSession,
        replacement: Option<&AdminSession>,
    ) -> AdminStoreResult<Option<AdminSession>> {
        let replacement = replacement.map(|session| redis::AdminSessionRecord {
            admin_user_id: session.admin_user_id.clone(),
            credential_fingerprint: session.credential_fingerprint.clone(),
            expires_at: session.expires_at,
            absolute_expires_at: session.absolute_expires_at,
            renewal: session.renewal.clone(),
        });
        redis::AdminAuthStateRepository::compare_exchange_admin_session(
            &self.state,
            session_id,
            &redis::AdminSessionRecord {
                admin_user_id: expected.admin_user_id.clone(),
                credential_fingerprint: expected.credential_fingerprint.clone(),
                expires_at: expected.expires_at,
                absolute_expires_at: expected.absolute_expires_at,
                renewal: expected.renewal.clone(),
            },
            replacement.as_ref(),
        )
        .await
        .map(|session| {
            session.map(|record| AdminSession {
                admin_user_id: record.admin_user_id,
                credential_fingerprint: record.credential_fingerprint,
                expires_at: record.expires_at,
                absolute_expires_at: record.absolute_expires_at,
                renewal: record.renewal,
            })
        })
        .map_err(|error| admin_store_error("admin session renewal", error))
    }

    async fn append_audit_event(&self, event: AdminAuditModel) -> AdminStoreResult<()> {
        postgres::AdminSecurityAuditRepository::append_admin_audit_event(
            &self.security,
            store_auth_audit(event)?,
        )
        .await
        .map_err(|error| admin_store_error("admin audit", error))
    }
}

fn store_auth_audit(event: AdminAuditModel) -> AdminStoreResult<postgres::AdminAuditEvent> {
    let config_revision = event
        .config_revision
        .map(|revision| i64::try_from(revision.get()))
        .transpose()
        .map_err(|_| {
            AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                "admin audit",
                "config revision is outside the supported range",
            )
        })?;
    let actor_kind = match event.actor_kind {
        gateway_admin::model::auth::AuditActorKind::AdminSession => {
            postgres::AdminAuditActorKind::AdminSession
        }
        gateway_admin::model::auth::AuditActorKind::AdminApiKey => {
            postgres::AdminAuditActorKind::AdminApiKey
        }
        gateway_admin::model::auth::AuditActorKind::System => postgres::AdminAuditActorKind::System,
        gateway_admin::model::auth::AuditActorKind::Anonymous => {
            postgres::AdminAuditActorKind::Anonymous
        }
    };
    Ok(postgres::AdminAuditEvent {
        id: event.id,
        actor_kind,
        actor_admin_user_id: event.actor_admin_user_id,
        actor_ref: event.actor_ref,
        admin_request_id: event.request_id,
        action: event.action,
        entity_kind: event.entity_kind,
        entity_ref: event.entity_ref,
        config_revision,
        changed_fields: event.changed_fields,
        created_at: event.occurred_at,
    })
}
