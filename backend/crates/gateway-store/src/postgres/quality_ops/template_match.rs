//! Compare only fields actually controlled by an account template.

use super::*;
use gateway_admin::model::relogin_templates::ReloginTemplateConfig;
use serde_json::{Value, json};

pub(super) async fn matches(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    account: &str,
    config: &ReloginTemplateConfig,
) -> AdminStoreResult<bool> {
    let mut current: Value = sqlx::query_scalar(
        "select jsonb_build_object(
         'provider_kind',a.provider_kind,'enabled',a.enabled,'concurrency_limit',a.concurrency_limit,'rpm_limit',a.rpm_limit,'weight',a.weight,
         'platform_icon',a.platform_icon,'credential_proxy_id',a.credential_proxy_id,
         'turn_state_injection_enabled',a.turn_state_injection_enabled,
         'request_proxy_source',a.request_proxy_source,'model_access_json',a.model_access_json,
         'outbound_proxy_id',a.outbound_proxy_id,'outbound_proxy_url',a.outbound_proxy_url,
         'egress_mode',(select mode from provider_egress_account_overrides where provider_account_id=a.id),
         'group_ids',(select coalesce(jsonb_agg(account_group_id order by account_group_id),'[]')
            from account_group_accounts where provider_account_id=a.id))
         from provider_accounts a where a.id=$1",
    )
    .bind(account).fetch_one(&mut **tx).await.map_err(unavailable)?;
    let mut groups = config.group_ids.clone();
    groups.sort();
    let mut desired = json!({
        "enabled":config.enabled, "group_ids":groups,
    });
    if let Some(rpm) = config.rpm_limit {
        desired["rpm_limit"] = json!(rpm);
    }
    if let Some(limit) = config.concurrency_limit {
        desired["concurrency_limit"] = json!(limit);
    }
    if let Some(weight) = config.weight {
        desired["weight"] = json!(weight);
    }
    if let Some(icon) = &config.platform_icon {
        desired["platform_icon"] = if icon.is_empty() {
            Value::Null
        } else {
            json!(icon)
        };
    }
    if let Some(value) = &config.credential_proxy_id {
        desired["credential_proxy_id"] = json!(value);
    }
    if let Some(value) = config.turn_state_injection_enabled {
        desired["turn_state_injection_enabled"] = json!(value);
    }
    if let Some(value) = config.request_proxy_source {
        desired["request_proxy_source"] = json!(value.as_str());
    }
    if let Some(value) = &config.model_access {
        desired["model_access_json"] = serde_json::to_value(value).map_err(unavailable)?;
    }
    // The shared mutation helper resets direct/proxy IPv6 overrides only on OpenAI.
    // That implicit reset is outside a non-OpenAI account's template scope.
    let ignores_egress = current["provider_kind"].as_str() != Some("openai")
        && config.egress_mode
            == Some(Some(
                gateway_core::provider_ports::egress::EgressMode::Unchanged,
            ))
        && config.request_proxy_source == Some(gateway_core::account::RequestProxySource::Account)
        && !config.preserve_outbound_proxy;
    if let Some(value) = config.egress_mode
        && !ignores_egress
    {
        desired["egress_mode"] = json!(value.map(|mode| mode.as_str()));
    }
    if !config.preserve_outbound_proxy {
        let (_, proxy) = super::super::proxies::resolve_proxy_selection(
            tx,
            &match &config.outbound_proxy_id {
                Some(id) => gateway_admin::model::proxies::AccountProxySelection::Saved(id.clone()),
                None => gateway_admin::model::proxies::AccountProxySelection::Direct,
            },
        )
        .await
        .map_err(unavailable)?;
        desired["outbound_proxy_id"] = json!(config.outbound_proxy_id);
        desired["outbound_proxy_url"] = json!(
            proxy
                .as_ref()
                .map(gateway_core::account::OutboundProxy::expose_url)
        );
    }
    // Model allow/deny lists are sets; a presentation-only reorder is a no-op.
    for value in [&mut current, &mut desired] {
        if let Some(models) = value
            .get_mut("model_access_json")
            .and_then(|value| value.get_mut("models"))
            .and_then(Value::as_array_mut)
        {
            models.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
    }
    Ok(desired.as_object().is_some_and(|fields| {
        fields
            .iter()
            .all(|(key, value)| current.get(key) == Some(value))
    }))
}
