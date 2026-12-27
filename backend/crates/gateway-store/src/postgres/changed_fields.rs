//! Snapshot only editable fields under the configuration lock. Never load a
//! plaintext key, credential, proxy URL or a usage counter into the audit path.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::{Postgres, Transaction, types::Json};

use crate::{StoreResult, postgres_unavailable};

type Fields = BTreeMap<String, serde_json::Value>;
pub(super) struct EditableRows(BTreeMap<String, Fields>);

impl EditableRows {
    pub(super) async fn keys(
        tx: &mut Transaction<'_, Postgres>,
        ids: &[String],
    ) -> StoreResult<Self> {
        Self::read(tx, ids, "select k.id, jsonb_build_object(
            'name', k.name, 'label', k.label, 'enabled', k.enabled,
            'max_concurrency', k.max_concurrency, 'requests_per_minute', k.requests_per_minute,
            'daily_limit_usd', trim_scale(k.daily_limit_usd)::text, 'weekly_limit_usd', trim_scale(k.weekly_limit_usd)::text,
            'starts_at', k.starts_at, 'expires_at', k.expires_at,
            'peer_sharing_json', k.peer_sharing_json,
            'provider_request_profiles_json', sha256(convert_to(k.provider_request_profiles_json::text, 'UTF8')),
            'group_ids', array(select account_group_id from client_api_key_groups
                               where client_api_key_id = k.id order by account_group_id))
            from client_api_keys k where k.id = any($1) order by k.id for update of k").await
    }

    pub(super) async fn accounts(
        tx: &mut Transaction<'_, Postgres>,
        ids: &[String],
    ) -> StoreResult<Self> {
        Self::read(tx, ids, "select a.id, jsonb_build_object(
            'enabled', a.enabled, 'concurrency_limit', a.concurrency_limit,'rpm_limit',a.rpm_limit,'weight', a.weight,
            'turn_state_injection_enabled', a.turn_state_injection_enabled,
            'request_proxy_source', a.request_proxy_source, 'model_access', a.model_access_json,
            'outbound_proxy', jsonb_build_array(a.outbound_proxy_id, sha256(convert_to(a.outbound_proxy_url, 'UTF8'))),
            'credential_proxy_id', a.credential_proxy_id,
            'transport', coalesce(a.provider_credentials_json->>'transport','prefer_websocket'),
            'custom_name', a.custom_name, 'auto_use_quota_credits', a.auto_use_quota_credits,
            'quota_settings', a.quota_settings, 'egress_mode', e.mode,
            'purchase_cost', jsonb_build_array(trim_scale(p.monthly_cost_cny)::text, p.cycle_anchor),
            'groups', array(select account_group_id from account_group_accounts
                            where provider_account_id = a.id order by account_group_id))
            from provider_accounts a
            left join provider_egress_account_overrides e on e.provider_account_id = a.id
            left join account_purchase_bindings b on b.provider_account_ref = a.id
            left join account_purchase_identities p on p.id = b.identity_id
            where a.id = any($1) order by a.id for update of a").await
    }

    async fn read(
        tx: &mut Transaction<'_, Postgres>,
        ids: &[String],
        sql: &'static str,
    ) -> StoreResult<Self> {
        let rows = sqlx::query_as::<_, (String, Json<Fields>)>(sql)
            .bind(ids)
            .fetch_all(&mut **tx)
            .await
            .map_err(|source| {
                postgres_unavailable("read editable fields for audit").with_source(source)
            })?;
        Ok(Self(
            rows.into_iter()
                .map(|(id, Json(fields))| (id, fields))
                .collect(),
        ))
    }

    pub(super) fn changes(&self, saved: &Self) -> Vec<String> {
        let mut fields = BTreeSet::new();
        for (id, row) in &saved.0 {
            let previous = self.0.get(id);
            for (key, value) in row {
                let old = previous.and_then(|fields| fields.get(key));
                if old == Some(value) {
                    continue;
                }
                fields.insert(key.clone());
                if key == "group_ids" {
                    let restricted =
                        |v: &serde_json::Value| v.as_array().is_some_and(|ids| !ids.is_empty());
                    match (old.is_some_and(restricted), restricted(value)) {
                        (true, false) => {
                            fields.insert("routing_scope:groups->all".to_owned());
                        }
                        (false, true) => {
                            fields.insert("routing_scope:all->groups".to_owned());
                        }
                        _ => {}
                    }
                }
            }
        }
        fields.into_iter().collect()
    }
}
