//! Only routing settings cross workspaces. Callers hold the account egress lock.
use super::*;
use std::collections::BTreeMap;

#[derive(PartialEq, Eq)]
struct Route {
    binding: Option<String>,
    url: Option<String>,
    source: String,
    mode: Option<String>,
    maintenance: Option<String>,
}

fn conflict() -> StoreError {
    StoreError::Conflict {
        entity: "principal egress",
        id: "workspace".into(),
        kind: ConflictKind::InvalidTransition,
    }
}

async fn routes(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[String],
) -> StoreResult<BTreeMap<String, Vec<(String, Route)>>> {
    let rows = sqlx::query(
        "select a.id, a.upstream_user_id, a.outbound_proxy_id, a.outbound_proxy_url,
                a.request_proxy_source, a.credential_proxy_id, o.mode
         from provider_accounts a
         left join provider_egress_account_overrides o on o.provider_account_id=a.id
         where a.provider_kind='openai' and a.authentication_kind = 'oauth'
           and a.upstream_user_id in (
             select upstream_user_id from provider_accounts
             where id=any($1) and provider_kind='openai' and authentication_kind = 'oauth'
               and nullif(trim(upstream_user_id),'') is not null)
         order by a.id for update of a",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| postgres_unavailable("resolve account workspace routes").with_source(e))?;
    let mut groups = BTreeMap::new();
    for row in rows {
        let route = Route {
            binding: get(&row, "outbound_proxy_id")?,
            url: get(&row, "outbound_proxy_url")?,
            source: get(&row, "request_proxy_source")?,
            mode: get(&row, "mode")?,
            maintenance: get(&row, "credential_proxy_id")?,
        };
        groups
            .entry(get::<String>(&row, "upstream_user_id")?)
            .or_insert_with(Vec::new)
            .push((get(&row, "id")?, route));
    }
    Ok(groups)
}

pub(crate) async fn principal_route_ids(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[String],
    business: bool,
    maintenance: bool,
) -> StoreResult<Vec<String>> {
    if !business && !maintenance {
        return Ok(ids.to_vec());
    }
    let mut selected = ids.iter().cloned().collect::<BTreeSet<_>>();
    for group in routes(tx, ids).await?.into_values() {
        // Selecting all workspaces explicitly is how an administrator reconciles old differences.
        if group.iter().all(|(id, _)| selected.contains(id)) {
            continue;
        }
        let original = &group[0].1;
        for (id, row) in &group {
            if (maintenance && row.maintenance != original.maintenance)
                || (business
                    && (row.binding != original.binding
                        || row.url != original.url
                        || row.source != original.source
                        || row.mode != original.mode))
            {
                return Err(conflict());
            }
            selected.insert(id.clone());
        }
    }
    Ok(selected.into_iter().collect())
}

pub(super) async fn inherit_new_workspaces(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[String],
    created: &BTreeSet<String>,
    settings: Option<&AccountImportSettings>,
) -> StoreResult<()> {
    if !created.is_empty()
        && settings.is_some_and(|settings| {
            settings.template_proxy_mode
                == Some(gateway_admin::model::accounts::ImportTemplateProxyMode::DefaultForNew)
        })
    {
        let created_ids = created.iter().cloned().collect::<Vec<_>>();
        let default_ids = sqlx::query_scalar::<_, String>(
            "select a.id from provider_accounts a
             where a.id = any($1::text[]) and a.provider_kind = 'openai'
               and not (
                 a.authentication_kind = 'oauth'
                 and nullif(trim(a.upstream_user_id), '') is not null
                 and exists (
                   select 1 from provider_accounts b
                   where b.provider_kind = 'openai'
                     and b.authentication_kind = 'oauth'
                     and b.upstream_user_id = a.upstream_user_id
                     and b.id <> a.id
                     and not (b.id = any($1::text[]))
                 )
               )
             order by a.id",
        )
        .bind(&created_ids)
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| postgres_unavailable("resolve new account default exits").with_source(e))?;
        if !default_ids.is_empty() {
            super::super::egress::set_account_modes_in_transaction(
                tx,
                &default_ids,
                Some(gateway_core::provider_ports::egress::EgressMode::Unchanged),
            )
            .await?;
        }
    }
    // The first workspace has nothing to inherit. Avoid loading route columns
    // when seeding historical databases that predate maintenance bindings.
    if let [id] = ids
        && !sqlx::query_scalar::<_, bool>(
            "select exists(select 1 from provider_accounts a
               join provider_accounts b on b.provider_kind=a.provider_kind
                and b.upstream_user_id=a.upstream_user_id and b.id<>a.id
               where a.id=$1 and a.provider_kind='openai'
                and a.authentication_kind = 'oauth'
                and b.authentication_kind = 'oauth')",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| postgres_unavailable("check sibling workspaces").with_source(e))?
    {
        return Ok(());
    }
    for group in routes(tx, ids).await?.into_values().filter(|g| g.len() > 1) {
        let mut existing = group.iter().filter(|(id, _)| !created.contains(id));
        let Some((_, original)) = existing.next() else {
            if group.iter().any(|(_, route)| route != &group[0].1) {
                return Err(conflict());
            }
            continue;
        };
        if existing.any(|(_, route)| route != original) {
            return Err(conflict());
        }
        let mut new_ids = Vec::new();
        for (id, route) in &group {
            if !created.contains(id) || route == original {
                continue;
            }
            // An omitted field inherits. A conflicting explicit selection must never
            // appear to have been applied while a different route is actually saved.
            if (route.binding.is_some() && route.binding != original.binding)
                || settings.is_some_and(|s| {
                    (s.credential_proxy_id.is_some() && route.maintenance != original.maintenance)
                        || (s.request_proxy_source.is_some() && route.source != original.source)
                        || (s.egress_mode.is_some() && route.mode != original.mode)
                        || (s.clear_outbound_proxy && original.binding.is_some())
                })
            {
                return Err(conflict());
            }
            new_ids.push(id.clone());
        }
        if new_ids.is_empty() {
            continue;
        }
        sqlx::query(
            "update provider_accounts set outbound_proxy_id=$2, outbound_proxy_url=$3,
             request_proxy_source=$4, credential_proxy_id=$5 where id=any($1)",
        )
        .bind(&new_ids)
        .bind(&original.binding)
        .bind(&original.url)
        .bind(&original.source)
        .bind(&original.maintenance)
        .execute(&mut **tx)
        .await
        .map_err(|e| postgres_unavailable("inherit workspace routes").with_source(e))?;
        let mode = original
            .mode
            .as_deref()
            .map(|s| {
                gateway_core::provider_ports::egress::EgressMode::parse(s).ok_or_else(conflict)
            })
            .transpose()?;
        super::super::egress::set_account_modes_in_transaction(tx, &new_ids, mode).await?;
    }
    Ok(())
}
