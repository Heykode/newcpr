//! Targeted outbound user-agent persistence without replacing runtime settings.

use gateway_core::provider_ports::ProviderUserAgentOverride;
use gateway_core::routing::ProviderKind;
use sqlx::PgPool;

use super::{
    AdminAuditEvent, PgControlPlaneRepository, append_admin_audit_event_in_transaction,
    bump_config_revision_in_transaction,
};
use crate::{Revision, StoreError, StoreResult, postgres_unavailable};

pub(crate) async fn load_user_agent_override(
    pool: &PgPool,
    provider_kind: &ProviderKind,
) -> StoreResult<ProviderUserAgentOverride> {
    let row = sqlx::query_as::<_, (String, Option<String>, Option<serde_json::Value>)>(
        "select mode, custom_user_agent, configuration_json from provider_outbound_user_agents
         where provider_kind = $1",
    )
    .bind(provider_kind.as_str())
    .fetch_optional(pool)
    .await
    .map_err(|error| postgres_unavailable("load outbound user-agent").with_source(error))?;
    match row {
        None => Ok(ProviderUserAgentOverride::Default),
        Some((mode, None, None)) if mode == "default" => Ok(ProviderUserAgentOverride::Default),
        Some((mode, None, Some(serde_json::Value::Object(fields)))) if mode == "configuration" => {
            Ok(ProviderUserAgentOverride::Configuration {
                document: gateway_core::account::OpaqueProviderData::new(fields),
            })
        }
        Some((mode, Some(user_agent), None)) if mode == "custom" => {
            validate_custom(Some(&user_agent))?;
            Ok(ProviderUserAgentOverride::Custom { user_agent })
        }
        Some((mode, Some(user_agent), None)) if mode == "custom-auto-version" => {
            validate_custom(Some(&user_agent))?;
            Ok(ProviderUserAgentOverride::CustomAutoVersion { user_agent })
        }
        Some(_) => Err(invalid_selection()),
    }
}

impl PgControlPlaneRepository {
    pub async fn load_user_agent_override(
        &self,
        provider_kind: &ProviderKind,
    ) -> StoreResult<ProviderUserAgentOverride> {
        load_user_agent_override(&self.pool, provider_kind).await
    }

    pub async fn replace_user_agent_override(
        &self,
        provider_kind: &ProviderKind,
        selection: ProviderUserAgentOverride,
        mut audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        let (mode, custom) = match &selection {
            ProviderUserAgentOverride::Configuration { .. } => ("configuration", None),
            ProviderUserAgentOverride::Default => ("default", None),
            ProviderUserAgentOverride::Custom { user_agent } => {
                ("custom", Some(user_agent.as_str()))
            }
            ProviderUserAgentOverride::CustomAutoVersion { user_agent } => {
                ("custom-auto-version", Some(user_agent.as_str()))
            }
        };
        validate_custom(custom)?;
        let configuration = match &selection {
            ProviderUserAgentOverride::Configuration { document } => Some(
                serde_json::Value::Object(document.expose_to_provider().clone()),
            ),
            _ => None,
        };
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin outbound user-agent update").with_source(error)
        })?;
        let revision = bump_config_revision_in_transaction(&mut transaction).await?;
        if let ProviderUserAgentOverride::Configuration { document } = &selection {
            gateway_admin::model::settings::validate_request_profiles(std::iter::once(Some(
                document,
            )))
            .map_err(super::runtime_settings::invalid_profile)?;
            super::runtime_settings::check_profile_capacity(
                &mut transaction,
                &[provider_kind.as_str()],
                1,
            )
            .await?;
        }
        // An absent selection reads as default. Compare inside PostgreSQL so
        // neither the user agent nor the profile becomes audit data.
        audit.changed_fields = sqlx::query_scalar(
            "select array_remove(array[
                case when coalesce(u.mode, 'default') <> $2 then 'mode' end,
                case when u.custom_user_agent is distinct from $3 then 'custom_user_agent' end,
                case when u.configuration_json is distinct from $4 then 'configuration_json' end
             ], null)
             from (values ($1::text)) as requested(kind)
             left join provider_outbound_user_agents u on u.provider_kind = requested.kind",
        )
        .bind(provider_kind.as_str())
        .bind(mode)
        .bind(custom)
        .bind(&configuration)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| postgres_unavailable("compare outbound user-agent").with_source(error))?;
        sqlx::query("update runtime_settings set settings_revision = config_revision where id = 1")
            .execute(&mut *transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("advance profile settings revision").with_source(error)
            })?;
        sqlx::query(
            "insert into provider_outbound_user_agents
                 (provider_kind, mode, custom_user_agent, configuration_json)
             values ($1, $2, $3, $4)
             on conflict (provider_kind) do update
             set mode = excluded.mode, custom_user_agent = excluded.custom_user_agent, configuration_json = excluded.configuration_json,
                 updated_at = now()",
        )
        .bind(provider_kind.as_str())
        .bind(mode)
        .bind(custom)
        .bind(configuration)
        .execute(&mut *transaction)
        .await
        .map_err(|error| postgres_unavailable("save outbound user-agent").with_source(error))?;
        append_admin_audit_event_in_transaction(&mut transaction, audit, revision).await?;
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit outbound user-agent update").with_source(error)
        })?;
        Ok(revision)
    }
}

fn validate_custom(value: Option<&str>) -> StoreResult<()> {
    if value.is_some_and(|value| {
        value.trim().is_empty()
            || value.len() > 512
            || !value.is_ascii()
            || value.bytes().any(|byte| byte.is_ascii_control())
    }) {
        return Err(invalid_selection());
    }
    Ok(())
}

fn invalid_selection() -> StoreError {
    StoreError::InvalidData {
        entity: "provider outbound user-agent",
        message: "outbound user-agent selection is invalid".to_owned(),
    }
}
