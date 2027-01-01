//! 命名代理持有认证信息，账号保留解析后的 URL 供 Provider 传输使用。

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use gateway_admin::{
    model::{
        MutationContext, Revision as AdminRevision,
        account_groups::{AccountGroupColor, AccountGroupRef},
        proxies::*,
    },
    ports::{
        proxy::{
            PROXY_BINDINGS, PROXY_BUSY, PROXY_REFERENCE, PROXY_STALE, ProxyImportGuard,
            ProxyImportReservation, ProxyStore,
        },
        store::{AdminStoreError, AdminStoreResult},
    },
};
use gateway_core::{
    account::{OutboundProxy, ProviderAccountId},
    routing::AccountGroupId,
};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder, Row as _, Transaction, postgres::PgRow};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{append_admin_audit_event_in_transaction, bump_config_revision_in_transaction};
use crate::{
    ConflictKind, Revision, StoreError, StoreResult, admin_revision, admin_store_error,
    mutation_audit, postgres_unavailable,
};

const ENTITY: &str = "outbound proxy";
const SELECT: &str = "select p.*, counts.* from outbound_proxies p
    cross join lateral (
      select count(*) as account_count,
        count(*) filter (where a.outbound_proxy_id=p.id) as business_count,
        count(*) filter (where a.credential_proxy_id=p.id) as maintenance_count
      from provider_accounts a where a.outbound_proxy_id=p.id or a.credential_proxy_id=p.id
    ) counts";

// 同一条语句计算全部目标，资料按身份去重，快照按目标、角色及引用位置区分。
async fn deletion_preview(
    connection: &mut PgConnection,
    ids: &[String],
) -> AdminStoreResult<ProxyDeletePreview> {
    let rows = sqlx::query_as::<_, (String, String, i64, i64, i64)>(concat!(
        "with pending as (",
        include_str!("proxies/pending_refs.sql"),
        "), bindings(ref, role_id, subject) as (
            select outbound_proxy_id, 1, id from provider_accounts where outbound_proxy_id=any($1)
            union all
            select credential_proxy_id, 2, id from provider_accounts where credential_proxy_id=any($1)
            union all
            select ref, slot + 2, profile_id from pending
        )
        select target.id, encode(sha256(convert_to(jsonb_build_array(target.id,
            jsonb_agg(jsonb_build_array(role_id, subject) order by role_id, subject collate \"C\")
            filter (where role_id is not null))::text, 'UTF8')), 'hex'),
            count(*) filter (where role_id=1), count(*) filter (where role_id=2),
            (select count(distinct profile_id) from pending)
        from unnest($1::text[]) target(id)
        left join bindings on ref=target.id group by target.id"
    ))
    .bind(ids)
    .fetch_all(connection)
    .await
    .map_err(|error| store_error(unavailable().with_source(error)))?;
    let mut preview = ProxyDeletePreview {
        business: 0,
        maintenance: 0,
        pending: 0,
        snapshots: BTreeMap::new(),
    };
    for (id, snapshot, business, maintenance, pending) in rows {
        preview.snapshots.insert(id, snapshot);
        preview.business += business as u64;
        preview.maintenance += maintenance as u64;
        preview.pending = pending as u64;
    }
    Ok(preview)
}

#[derive(Clone)]
pub struct PgProxyRepository {
    pool: PgPool,
    import_slots: Arc<Semaphore>,
}

impl PgProxyRepository {
    async fn lock_import_binding(
        &self,
        connection: &mut PgConnection,
        id: &str,
    ) -> AdminStoreResult<ImportProxyBinding> {
        let acquired: bool =
            sqlx::query_scalar("select pg_try_advisory_lock_shared(hashtextextended($1, 739219))")
                .bind(id)
                .fetch_one(&mut *connection)
                .await
                .map_err(|_| store_error(unavailable()))?;
        if !acquired {
            return Err(store_error(conflict(id)));
        }
        let record = self.get(id).await?;
        if !record.enabled {
            return Err(store_error(conflict(id)));
        }
        Ok(ImportProxyBinding {
            id: record.id,
            proxy: record.proxy,
        })
    }

    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            import_slots: Arc::new(Semaphore::new(4)),
        }
    }
}

struct PgProxyImportGuard {
    // 独立会话持有咨询锁，避免空闲事务超时，也不给提交事务占用的连接池制造死锁。
    // 每个仓储最多增加四个会话；取消请求或进程退出时，关闭连接会自动释放锁。
    _connection: PgConnection,
    _slot: OwnedSemaphorePermit,
}

impl ProxyImportGuard for PgProxyImportGuard {}

async fn exclude_active_imports(
    transaction: &mut Transaction<'_, Postgres>,
    id: &str,
) -> AdminStoreResult<()> {
    let acquired: bool =
        sqlx::query_scalar("select pg_try_advisory_xact_lock(hashtextextended($1, 739219))")
            .bind(id)
            .fetch_one(&mut **transaction)
            .await
            .map_err(|_| store_error(unavailable()))?;
    if !acquired {
        return Err(admin_store_error(PROXY_BUSY, conflict(id)));
    }
    Ok(())
}

fn store_error(error: StoreError) -> AdminStoreError {
    admin_store_error(ENTITY, error)
}

async fn rollback_delete(
    transaction: Transaction<'_, Postgres>,
    error: AdminStoreError,
) -> AdminStoreError {
    match transaction.rollback().await {
        Ok(()) => error,
        Err(cleanup) => {
            let source = gateway_core::error::ErrorSource::new(error.clone()).with_cleanup(cleanup);
            error.with_source(source)
        }
    }
}
fn unavailable() -> StoreError {
    postgres_unavailable("outbound proxy operation")
}
fn conflict(id: &str) -> StoreError {
    StoreError::Conflict {
        entity: ENTITY,
        id: id.to_owned(),
        kind: ConflictKind::InvalidTransition,
    }
}
fn invalid() -> StoreError {
    StoreError::InvalidData {
        entity: ENTITY,
        message: "invalid proxy record".to_owned(),
    }
}

pub(super) fn detected_location_from_row(
    row: &PgRow,
) -> StoreResult<Option<DetectedProxyLocation>> {
    let detected_location = row
        .try_get::<Option<sqlx::types::Json<DetectedProxyLocation>>, _>("detected_location_json")
        .map_err(|_| invalid())?
        .map(|value| value.0);
    if detected_location
        .as_ref()
        .is_some_and(|value| !value.location.validate())
    {
        return Err(invalid());
    }
    Ok(detected_location)
}

fn record(row: PgRow) -> StoreResult<ProxyRecord> {
    let count = |name: &str| {
        u64::try_from(row.try_get::<i64, _>(name).map_err(|_| invalid())?).map_err(|_| invalid())
    };
    let success: Option<bool> = row.try_get("last_test_success").map_err(|_| invalid())?;
    let ip: Option<String> = row.try_get("last_test_ip").map_err(|_| invalid())?;
    let ipv4: Option<String> = row.try_get("last_test_ipv4").map_err(|_| invalid())?;
    let ipv6: Option<String> = row.try_get("last_test_ipv6").map_err(|_| invalid())?;
    let latency: Option<i64> = row.try_get("last_test_latency_ms").map_err(|_| invalid())?;
    let detected_location = detected_location_from_row(&row)?;
    Ok(ProxyRecord {
        enabled: row.try_get("enabled").map_err(|_| invalid())?,
        auto_location: row.try_get("auto_location").map_err(|_| invalid())?,
        detected_location,
        request_location: row
            .try_get::<Option<sqlx::types::Json<gateway_core::account::RequestLocation>>, _>(
                "request_location_json",
            )
            .map_err(|_| invalid())?
            .map(|value| value.0),
        id: row.try_get("id").map_err(|_| invalid())?,
        name: row.try_get("name").map_err(|_| invalid())?,
        proxy: OutboundProxy::parse(
            &row.try_get::<String, _>("proxy_url")
                .map_err(|_| invalid())?,
        )
        .map_err(|_| invalid())?
        .with_max_websocket_connections(
            u32::try_from(
                row.try_get::<i64, _>("max_websocket_connections")
                    .map_err(|_| invalid())?,
            )
            .map_err(|_| invalid())?,
        ),
        revision: AdminRevision::new(
            u64::try_from(row.try_get::<i64, _>("revision").map_err(|_| invalid())?)
                .map_err(|_| invalid())?,
        )
        .map_err(|_| invalid())?,
        account_count: count("account_count")?,
        business_account_count: count("business_count")?,
        maintenance_account_count: count("maintenance_count")?,
        pending_profile_count: None,
        last_test_at: row.try_get("last_test_at").map_err(|_| invalid())?,
        last_test: success
            .map(|success| -> StoreResult<_> {
                Ok(ProxyTestResult {
                    location: row
                        .try_get::<sqlx::types::Json<ProxyLocationDetection>, _>(
                            "last_location_detection_json",
                        )
                        .map_err(|_| invalid())?
                        .0,
                    success,
                    latency_ms: u64::try_from(latency.ok_or_else(invalid)?)
                        .map_err(|_| invalid())?,
                    exit_ip: ip.map(|ip| ip.parse().map_err(|_| invalid())).transpose()?,
                    exit_ipv4: ipv4
                        .map(|ip| ip.parse().map_err(|_| invalid()))
                        .transpose()?,
                    exit_ipv6: ipv6
                        .map(|ip| ip.parse().map_err(|_| invalid()))
                        .transpose()?,
                    message: row
                        .try_get::<Option<String>, _>("last_test_message")
                        .map_err(|_| invalid())?
                        .unwrap_or_default(),
                })
            })
            .transpose()?,
        created_at: row.try_get("created_at").map_err(|_| invalid())?,
        updated_at: row.try_get("updated_at").map_err(|_| invalid())?,
    })
}

async fn transaction_record(
    transaction: &mut Transaction<'_, Postgres>,
    id: &str,
) -> StoreResult<ProxyRecord> {
    let mut builder = QueryBuilder::<Postgres>::new(SELECT);
    builder
        .push(" where p.id = ")
        .push_bind(id)
        .push(" for update of p");
    let row = builder
        .build()
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| conflict(id))?;
    record(row)
}

async fn save_test(
    transaction: &mut Transaction<'_, Postgres>,
    current: &ProxyRecord,
    result: ProxyTestResult,
) -> StoreResult<()> {
    let detected = current.detected_location_after_test(&result);
    if detected
        .as_ref()
        .is_some_and(|value| !value.location.validate())
    {
        return Err(invalid());
    }
    sqlx::query(
        "update outbound_proxies set last_test_at = now(), last_test_success = $2,
         last_test_latency_ms = $3, last_test_ip = $4, last_test_ipv4 = $5,
         last_test_ipv6 = $6, last_test_message = $7, last_location_detection_json = $8,
         detected_location_json = $9 where id = $1",
    )
    .bind(&current.id)
    .bind(result.success)
    .bind(i64::try_from(result.latency_ms).map_err(|_| invalid())?)
    .bind(result.exit_ip.map(|ip| ip.to_string()))
    .bind(result.exit_ipv4.map(|ip| ip.to_string()))
    .bind(result.exit_ipv6.map(|ip| ip.to_string()))
    .bind(result.message)
    .bind(sqlx::types::Json(result.location))
    .bind(detected.map(sqlx::types::Json))
    .execute(&mut **transaction)
    .await
    .map_err(|_| unavailable())?;
    Ok(())
}

async fn lock_url(
    transaction: &mut Transaction<'_, Postgres>,
    proxy: &OutboundProxy,
) -> StoreResult<()> {
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 739218))")
        .bind(proxy.expose_url())
        .execute(&mut **transaction)
        .await
        .map_err(|_| unavailable())?;
    Ok(())
}

/// 导入和旧版 URL 写入在账号事务内登记到共享代理目录。
pub(crate) async fn ensure_proxy_for_url(
    transaction: &mut Transaction<'_, Postgres>,
    proxy: &OutboundProxy,
    name: Option<&str>,
) -> StoreResult<(String, bool)> {
    lock_url(transaction, proxy).await?;
    if let Some(id) = sqlx::query_scalar::<_, String>("select id from outbound_proxies where proxy_url = $1 order by created_at, id limit 1 for share")
        .bind(proxy.expose_url()).fetch_optional(&mut **transaction).await.map_err(|_| unavailable())? {
        return Ok((id, false));
    }
    let id = format!("proxy_{}", uuid::Uuid::now_v7().simple());
    let generated_name = format!("Imported proxy {}", &id[id.len() - 8..]);
    sqlx::query("insert into outbound_proxies (id, name, proxy_url) values ($1, $2, $3)")
        .bind(&id)
        .bind(name.unwrap_or(&generated_name))
        .bind(proxy.expose_url())
        .execute(&mut **transaction)
        .await
        .map_err(|_| unavailable())?;
    Ok((id, true))
}

pub(crate) async fn resolve_proxy_selection(
    transaction: &mut Transaction<'_, Postgres>,
    selection: &AccountProxySelection,
) -> StoreResult<(Option<String>, Option<OutboundProxy>)> {
    match selection {
        AccountProxySelection::Direct => Ok((None, None)),
        AccountProxySelection::Url(proxy) => {
            let (id, _) = ensure_proxy_for_url(transaction, proxy, None).await?;
            Ok((Some(id), Some(proxy.clone())))
        }
        AccountProxySelection::Saved(id) => {
            let (value, enabled, limit) = sqlx::query_as::<_, (String, bool, i64)>(
                "select proxy_url, enabled, max_websocket_connections from outbound_proxies where id = $1 for share",
            )
            .bind(id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(|| StoreError::NotFound {
                entity: ENTITY,
                id: id.clone(),
            })?;
            if !enabled {
                return Err(conflict(id));
            }
            Ok((
                Some(id.clone()),
                Some(
                    OutboundProxy::parse(&value)
                        .map_err(|_| invalid())?
                        .with_max_websocket_connections(
                            u32::try_from(limit).map_err(|_| invalid())?,
                        ),
                ),
            ))
        }
    }
}

async fn audit(
    transaction: &mut Transaction<'_, Postgres>,
    context: &MutationContext,
    action: &str,
    id: &str,
    fields: &[&str],
    revision: Revision,
) -> StoreResult<()> {
    append_admin_audit_event_in_transaction(
        transaction,
        mutation_audit(
            context,
            action,
            "outbound_proxy",
            id,
            fields.iter().map(|value| (*value).to_owned()).collect(),
        ),
        revision,
    )
    .await
}

#[async_trait]
impl ProxyStore for PgProxyRepository {
    async fn test_targets(&self) -> AdminStoreResult<ProxyTestTargets> {
        let (revision, targets) = sqlx::query_as::<_, (i64, sqlx::types::Json<Vec<ProxyTestTarget>>)>(
            "select proxy_test_targets_revision, proxy_test_targets from runtime_settings where id = 1"
        ).fetch_one(&self.pool).await.map_err(|source| store_error(unavailable().with_source(source)))?;
        Ok(ProxyTestTargets {
            revision: AdminRevision::new(revision.try_into().map_err(|_| store_error(invalid()))?)
                .map_err(|_| store_error(invalid()))?,
            targets: targets.0,
        })
    }

    async fn replace_test_targets(
        &self,
        settings: &ProxyTestTargets,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminRevision> {
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|source| store_error(unavailable().with_source(source)))?;
        let revision = bump_config_revision_in_transaction(&mut transaction)
            .await
            .map_err(store_error)?;
        let updated = sqlx::query("update runtime_settings set proxy_test_targets = $1, proxy_test_targets_revision = $2 where id = 1 and proxy_test_targets_revision = $3")
            .bind(sqlx::types::Json(&settings.targets))
            .bind(i64::try_from(revision.get()).map_err(|_| store_error(invalid()))?)
            .bind(i64::try_from(settings.revision.get()).map_err(|_| store_error(invalid()))?)
            .execute(&mut *transaction).await.map_err(|source| store_error(unavailable().with_source(source)))?;
        if updated.rows_affected() == 0 {
            return Err(AdminStoreError::new(
                gateway_admin::ports::store::AdminStoreErrorKind::StaleRevision,
                "proxy test targets",
                "stale revision",
            ));
        }
        append_admin_audit_event_in_transaction(
            &mut transaction,
            mutation_audit(
                context,
                "update",
                "proxy_test_targets",
                "1",
                vec!["targets".to_owned()],
            ),
            revision,
        )
        .await
        .map_err(store_error)?;
        transaction
            .commit()
            .await
            .map_err(|source| store_error(unavailable().with_source(source)))?;
        admin_revision(revision)
    }

    async fn remove_account(
        &self,
        proxy_id: &str,
        account_id: &ProviderAccountId,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminRevision> {
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| store_error(unavailable()))?;
        let revision = bump_config_revision_in_transaction(&mut transaction)
            .await
            .map_err(store_error)?;
        sqlx::query("select id from provider_egress_settings where id=1 for update")
            .execute(&mut *transaction)
            .await
            .map_err(|_| store_error(unavailable()))?;
        let ids = super::provider_accounts::principal_route_ids(
            &mut transaction,
            &[account_id.to_string()],
            true,
            false,
        )
        .await
        .map_err(store_error)?;
        // 在同一条更新中校验绑定，避免旧弹窗清除账号后来选择的其他代理。
        let updated = sqlx::query(
            "update provider_accounts a
             set outbound_proxy_id = null, outbound_proxy_url = null,
                 (provider_quota_json, quota_observed_at, quota_group_limited_until) = (
                     select a.provider_quota_json, a.quota_observed_at, a.quota_group_limited_until
                     where a.quota_paused
                 ),
                 updated_at = greatest(now(), updated_at)
             where id = any($1) and outbound_proxy_id = $2",
        )
        .bind(&ids)
        .bind(proxy_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?;
        if updated.rows_affected() != ids.len() as u64 {
            return Err(store_error(conflict(proxy_id)));
        }
        append_admin_audit_event_in_transaction(
            &mut transaction,
            mutation_audit(
                context,
                "update",
                "provider_account",
                account_id.as_str(),
                vec!["outbound_proxy".to_owned()],
            ),
            revision,
        )
        .await
        .map_err(store_error)?;
        transaction
            .commit()
            .await
            .map_err(|_| store_error(unavailable()))?;
        admin_revision(revision)
    }

    async fn list_accounts(
        &self,
        query: ProxyAccountListQuery,
    ) -> AdminStoreResult<ProxyAccountPage> {
        if query.page == 0 {
            return Err(store_error(invalid()));
        }
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| store_error(unavailable()))?;
        // 数量和当前页共用只读快照，避免绑定变化使同一次响应的分页事实不一致。
        sqlx::query("set transaction isolation level repeatable read, read only")
            .execute(&mut *transaction)
            .await
            .map_err(|_| store_error(unavailable()))?;
        let total: i64 = sqlx::query_scalar(
            "select count(a.id) from outbound_proxies p
             left join provider_accounts a on (a.outbound_proxy_id = p.id or a.credential_proxy_id = p.id)
                 and (strpos(lower(a.name), lower($2)) > 0
                      or strpos(lower(coalesce(a.email, '')), lower($2)) > 0)
             where p.id = $1 group by p.id",
        )
        .bind(&query.proxy_id)
        .bind(&query.search)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?
        .ok_or_else(|| {
            store_error(StoreError::NotFound {
                entity: ENTITY,
                id: query.proxy_id.clone(),
            })
        })?;
        let mut items = sqlx::query(
            "select id, name, email, provider_kind, authentication_kind, plan_type, enabled, a.platform_icon as platform_icon,
                    outbound_proxy_id is not distinct from $1 as business_bound,
                    credential_proxy_id is not distinct from $1 as maintenance_bound
             from provider_accounts a
             where (outbound_proxy_id = $1 or credential_proxy_id = $1) and (strpos(lower(name), lower($2)) > 0
                 or strpos(lower(coalesce(email, '')), lower($2)) > 0)
             order by name, id limit $3 offset $4",
        )
        .bind(&query.proxy_id)
        .bind(&query.search)
        .bind(i64::from(query.page_size.get()))
        .bind(i64::from(query.page - 1) * i64::from(query.page_size.get()))
        .fetch_all(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?
        .into_iter()
        .map(|row| {
            Ok(ProxyAccountRef {
                business_bound: row.try_get("business_bound").map_err(|_| invalid())?,
                maintenance_bound: row.try_get("maintenance_bound").map_err(|_| invalid())?,
            platform_icon: row.try_get("platform_icon").map_err(|source| invalid().with_source(source))?,
                id: row.try_get("id").map_err(|_| invalid())?,
                name: row.try_get("name").map_err(|_| invalid())?,
                email: row.try_get("email").map_err(|_| invalid())?,
                provider_kind: row.try_get("provider_kind").map_err(|_| invalid())?,
                authentication_kind: row.try_get("authentication_kind").map_err(|_| invalid())?,
                plan_type: row.try_get("plan_type").map_err(|_| invalid())?,
                plan_type_display: None,
                groups: Vec::new(),
                enabled: row.try_get("enabled").map_err(|_| invalid())?,
            })
        })
        .collect::<StoreResult<Vec<_>>>()
        .map_err(store_error)?;
        if !items.is_empty() {
            // 仅批量加载当前页的分组，并沿用同一快照，避免逐账号查询。
            let account_ids: Vec<&str> = items.iter().map(|account| account.id.as_str()).collect();
            let rows = sqlx::query_as::<_, (String, String, String, String, bool)>(
                "select m.provider_account_id, g.id, g.name, g.color, g.enabled
                 from account_group_accounts m join account_groups g on g.id = m.account_group_id
                 where m.provider_account_id = any($1::text[])
                 order by m.provider_account_id, g.id",
            )
            .bind(&account_ids)
            .fetch_all(&mut *transaction)
            .await
            .map_err(|_| store_error(unavailable()))?;
            let mut groups = BTreeMap::<String, Vec<AccountGroupRef>>::new();
            for (account_id, group_id, name, color, enabled) in rows {
                groups.entry(account_id).or_default().push(AccountGroupRef {
                    id: AccountGroupId::new(group_id).map_err(|_| store_error(invalid()))?,
                    name,
                    color: AccountGroupColor::parse(&color)
                        .ok_or_else(|| store_error(invalid()))?,
                    enabled,
                });
            }
            for account in &mut items {
                account.groups = groups.remove(&account.id).unwrap_or_default();
            }
        }
        transaction
            .commit()
            .await
            .map_err(|_| store_error(unavailable()))?;
        Ok(ProxyAccountPage {
            items,
            total: u64::try_from(total).map_err(|_| store_error(invalid()))?,
            page: query.page,
            page_size: query.page_size.get(),
        })
    }

    async fn reserve_import_pair(
        &self,
        id: &str,
        additional: Option<&str>,
    ) -> AdminStoreResult<ProxyImportReservation> {
        let slot = self
            .import_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| store_error(conflict(id)))?;
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(|_| store_error(unavailable()))?
            .detach();
        let bindings = async {
            let binding = self.lock_import_binding(&mut connection, id).await?;
            let extra = match additional {
                Some(extra) if extra == id => Some(binding.clone()),
                Some(extra) => Some(self.lock_import_binding(&mut connection, extra).await?),
                None => None,
            };
            Ok((binding, extra))
        }
        .await;
        let (binding, additional) = match bindings {
            Ok(bindings) => bindings,
            Err(error) => {
                sqlx::query("select pg_advisory_unlock_all()")
                    .execute(&mut connection)
                    .await
                    .map_err(|_| store_error(unavailable()))?;
                return Err(error);
            }
        };
        Ok(ProxyImportReservation {
            binding,
            additional,
            guard: Box::new(PgProxyImportGuard {
                _connection: connection,
                _slot: slot,
            }),
        })
    }

    async fn list(&self, query: ProxyListQuery) -> AdminStoreResult<ProxyPage> {
        if query.page == 0 {
            return Err(store_error(invalid()));
        }
        let total: i64 = sqlx::query_scalar(
            "select count(*) from outbound_proxies where strpos(lower(name), lower($1)) > 0",
        )
        .bind(&query.search)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| store_error(unavailable()))?;
        let mut builder = QueryBuilder::<Postgres>::new(SELECT);
        builder
            .push(" where strpos(lower(p.name), lower(")
            .push_bind(&query.search)
            .push(")) > 0 order by p.created_at desc, p.id limit ")
            .push_bind(i64::from(query.page_size.get()))
            .push(" offset ")
            .push_bind(i64::from(query.page - 1) * i64::from(query.page_size.get()));
        let mut items = builder
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|_| store_error(unavailable()))?
            .into_iter()
            .map(record)
            .collect::<StoreResult<Vec<_>>>()
            .map_err(store_error)?;
        // Aggregate profile references once per catalog page, never on the request path.
        if !items.is_empty() {
            let ids: Vec<_> = items.iter().map(|item| item.id.as_str()).collect();
            let counts = sqlx::query_as::<_, (String, i64)>(concat!(
                "select ref, count(distinct profile_id) from (",
                include_str!("proxies/pending_refs.sql"),
                ") pending group by ref"
            ))
            .bind(ids)
            .fetch_all(&self.pool)
            .await
            .map_err(|_| store_error(unavailable()))?
            .into_iter()
            .collect::<BTreeMap<_, _>>();
            for item in &mut items {
                item.pending_profile_count =
                    Some(counts.get(&item.id).copied().unwrap_or_default() as u64);
            }
        }
        Ok(ProxyPage {
            items,
            total: u64::try_from(total).map_err(|_| store_error(invalid()))?,
            page: query.page,
            page_size: query.page_size.get(),
        })
    }

    async fn get(&self, id: &str) -> AdminStoreResult<ProxyRecord> {
        let mut builder = QueryBuilder::<Postgres>::new(SELECT);
        builder.push(" where p.id = ").push_bind(id);
        let row = builder
            .build()
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| store_error(unavailable()))?
            .ok_or_else(|| {
                store_error(StoreError::NotFound {
                    entity: ENTITY,
                    id: id.to_owned(),
                })
            })?;
        record(row).map_err(store_error)
    }

    async fn create(
        &self,
        command: NewProxy,
        context: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| store_error(unavailable()))?;
        let revision = bump_config_revision_in_transaction(&mut transaction)
            .await
            .map_err(store_error)?;
        let (id, created) =
            ensure_proxy_for_url(&mut transaction, &command.proxy, Some(&command.name))
                .await
                .map_err(store_error)?;
        if !created {
            return Err(store_error(conflict(&id)));
        }
        if command
            .request_location
            .as_ref()
            .is_some_and(|value| !value.validate())
        {
            return Err(store_error(invalid()));
        }
        sqlx::query("update outbound_proxies set request_location_json = $2, auto_location = $3, max_websocket_connections = $4 where id = $1")
            .bind(&id)
            .bind(command.request_location.as_ref().map(sqlx::types::Json))
            .bind(command.auto_location)
            .bind(i64::from(command.proxy.max_websocket_connections()))
            .execute(&mut *transaction)
            .await
            .map_err(|_| store_error(unavailable()))?;
        if let Some(test) = command.test {
            let current = transaction_record(&mut transaction, &id)
                .await
                .map_err(store_error)?;
            save_test(&mut transaction, &current, test)
                .await
                .map_err(store_error)?;
        }
        audit(
            &mut transaction,
            context,
            "create",
            &id,
            &["name", "proxy_url", "request_location", "auto_location"],
            revision,
        )
        .await
        .map_err(store_error)?;
        transaction
            .commit()
            .await
            .map_err(|_| store_error(unavailable()))?;
        Ok(ProxyMutation {
            config_revision: admin_revision(revision)?,
            record: self.get(&id).await?,
        })
    }

    async fn update(
        &self,
        command: UpdateProxy,
        context: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        if command
            .request_location
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|value| !value.validate())
        {
            return Err(store_error(invalid()));
        }
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| store_error(unavailable()))?;
        exclude_active_imports(&mut transaction, &command.id).await?;
        let revision = bump_config_revision_in_transaction(&mut transaction)
            .await
            .map_err(store_error)?;
        if let Some(proxy) = &command.proxy {
            lock_url(&mut transaction, proxy)
                .await
                .map_err(store_error)?;
            let duplicate: bool = sqlx::query_scalar(
                "select exists(select 1 from outbound_proxies where proxy_url = $1 and id <> $2)",
            )
            .bind(proxy.expose_url())
            .bind(&command.id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| store_error(unavailable()))?;
            if duplicate {
                return Err(store_error(conflict(&command.id)));
            }
        }
        let enabled_changed = if let Some(enabled) = command.enabled {
            sqlx::query_scalar::<_, bool>(
                "select enabled <> $2 from outbound_proxies where id = $1 for no key update",
            )
            .bind(&command.id)
            .bind(enabled)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| store_error(unavailable()))?
            .unwrap_or(false)
        } else {
            false
        };
        let changed = sqlx::query(
            "update outbound_proxies set name = $3, proxy_url = coalesce($4, proxy_url), revision = revision + 1, updated_at = now(),
             auto_location = coalesce($7, auto_location), enabled = coalesce($8, enabled),
             max_websocket_connections = coalesce($9, max_websocket_connections),
             detected_location_json = case when ($4 is not null and $4 <> proxy_url) or ($7 is not null and $7 <> auto_location) then null else detected_location_json end,
             last_location_detection_json = case when ($4 is not null and $4 <> proxy_url) or ($7 is not null and $7 <> auto_location) then '{\"status\":\"notRequested\"}'::jsonb else last_location_detection_json end,
             last_test_at = case when $4 is not null and $4 <> proxy_url then null else last_test_at end,
             last_test_success = case when $4 is not null and $4 <> proxy_url then null else last_test_success end,
             last_test_latency_ms = case when $4 is not null and $4 <> proxy_url then null else last_test_latency_ms end,
             last_test_ip = case when $4 is not null and $4 <> proxy_url then null else last_test_ip end,
             last_test_ipv4 = case when $4 is not null and $4 <> proxy_url then null else last_test_ipv4 end,
             last_test_ipv6 = case when $4 is not null and $4 <> proxy_url then null else last_test_ipv6 end,
             last_test_message = case when $4 is not null and $4 <> proxy_url then null else last_test_message end,
             request_location_json = case when $5 then $6 else request_location_json end
             where id = $1 and revision = $2")
            .bind(&command.id).bind(i64::try_from(command.revision.get()).map_err(|_| store_error(invalid()))?)
            .bind(&command.name).bind(command.proxy.as_ref().map(OutboundProxy::expose_url))
            .bind(command.request_location.is_some())
            .bind(command.request_location.as_ref().and_then(Option::as_ref).map(sqlx::types::Json))
            .bind(command.auto_location)
            .bind(command.enabled)
            .bind(command.max_websocket_connections.map(i64::from))
            .execute(&mut *transaction).await.map_err(|_| store_error(unavailable()))?;
        if changed.rows_affected() != 1 {
            let error = store_error(conflict(&command.id));
            return Err(match transaction.rollback().await {
                Ok(()) => error,
                Err(cleanup) => {
                    error.with_source(gateway_core::error::ErrorSource::cleanup(None, cleanup))
                }
            });
        }
        if let Some(test) = command.test {
            let current = transaction_record(&mut transaction, &command.id)
                .await
                .map_err(store_error)?;
            save_test(&mut transaction, &current, test)
                .await
                .map_err(store_error)?;
        }
        // 开关变化也要锁住绑定行，与在途额度写回串行；额度暂停仍需原快照作为依据。
        sqlx::query(
            "update provider_accounts a set outbound_proxy_url = p.proxy_url,
             (provider_quota_json, quota_observed_at, quota_group_limited_until) = (
                 select a.provider_quota_json, a.quota_observed_at, a.quota_group_limited_until
                 where a.quota_paused
             ),
             updated_at = case when a.outbound_proxy_url is distinct from p.proxy_url
                                or (not a.quota_paused and a.provider_quota_json is not null)
                               then greatest(now(), a.updated_at) else a.updated_at end
             from outbound_proxies p where p.id = $1 and a.outbound_proxy_id = p.id
               and (a.outbound_proxy_url is distinct from p.proxy_url or $2)",
        )
        .bind(&command.id)
        .bind(enabled_changed)
        .execute(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?;
        audit(
            &mut transaction,
            context,
            "update",
            &command.id,
            &[
                "name",
                "proxy_url",
                "request_location",
                "auto_location",
                "enabled",
                "max_websocket_connections",
            ],
            revision,
        )
        .await
        .map_err(store_error)?;
        transaction
            .commit()
            .await
            .map_err(|_| store_error(unavailable()))?;
        Ok(ProxyMutation {
            config_revision: admin_revision(revision)?,
            record: self.get(&command.id).await?,
        })
    }

    async fn preview_delete(&self, ids: &[String]) -> AdminStoreResult<ProxyDeletePreview> {
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(|_| store_error(unavailable()))?;
        deletion_preview(&mut connection, ids).await
    }

    async fn delete_checked(
        &self,
        command: &DeleteProxy,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminRevision> {
        let id = command.id.as_str();
        let revision = command.revision;
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| store_error(unavailable()))?;
        exclude_active_imports(&mut transaction, id).await?;
        let config_revision = bump_config_revision_in_transaction(&mut transaction)
            .await
            .map_err(store_error)?;
        // 账号改绑持有出口排他锁；只读检查可与无关的入池安排并行。
        if command.binding_snapshot.is_some() {
            sqlx::query("select id from provider_egress_settings where id=1 for share")
                .execute(&mut *transaction)
                .await
                .map_err(|_| store_error(unavailable()))?;
        }
        // Serialize new bindings with deletion and commit all unbindings together.
        let locked: Option<String> = sqlx::query_scalar(
            "select id from outbound_proxies where id = $1 and revision = $2 for update",
        )
        .bind(id)
        .bind(i64::try_from(revision.get()).map_err(|_| store_error(invalid()))?)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?;
        if locked.is_none() {
            return Err(
                rollback_delete(transaction, admin_store_error(PROXY_STALE, conflict(id))).await,
            );
        }
        if let Some(expected) = &command.binding_snapshot {
            // 资料引用变动由 0126 在对应代理上取 KEY SHARE。等行锁后另起语句读取已提交的变动。
            let live =
                deletion_preview(&mut transaction, std::slice::from_ref(&command.id)).await?;
            if live.snapshots.get(id) != Some(expected) {
                return Err(rollback_delete(
                    transaction,
                    admin_store_error(PROXY_BINDINGS, conflict(id)),
                )
                .await);
            }
        }
        let account_ids: Vec<String> = sqlx::query_scalar(
            "update provider_accounts a set outbound_proxy_id = null, outbound_proxy_url = null,
             (provider_quota_json, quota_observed_at, quota_group_limited_until) = (
                 select a.provider_quota_json, a.quota_observed_at, a.quota_group_limited_until
                 where a.quota_paused
             ),
             updated_at = greatest(now(), updated_at) where outbound_proxy_id = $1 returning id",
        )
        .bind(id)
        .fetch_all(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?;
        for account_id in account_ids {
            append_admin_audit_event_in_transaction(
                &mut transaction,
                mutation_audit(
                    context,
                    "update",
                    "provider_account",
                    &account_id,
                    vec!["outbound_proxy".to_owned()],
                ),
                config_revision,
            )
            .await
            .map_err(store_error)?;
        }
        let result = sqlx::query("delete from outbound_proxies where id = $1 and revision = $2")
            .bind(id)
            .bind(i64::try_from(revision.get()).map_err(|_| store_error(invalid()))?)
            .execute(&mut *transaction)
            .await;
        let failure = match result {
            Ok(row) if row.rows_affected() == 1 => None,
            Ok(_) => Some(admin_store_error(PROXY_STALE, conflict(id))),
            // PostgreSQL 18 为 RESTRICT 返回不同于普通外键违规的错误码。
            Err(error)
                if error.as_database_error().is_some_and(|db| {
                    db.is_foreign_key_violation() || db.code().as_deref() == Some("23001")
                }) =>
            {
                Some(admin_store_error(PROXY_REFERENCE, conflict(id)).with_source(error))
            }
            Err(error) => Some(store_error(unavailable().with_source(error))),
        };
        if let Some(error) = failure {
            // 先撤销解绑、审计和版本推进，再让调用者按错误提示重试。
            return Err(rollback_delete(transaction, error).await);
        }
        audit(
            &mut transaction,
            context,
            "delete",
            id,
            &[],
            config_revision,
        )
        .await
        .map_err(store_error)?;
        transaction
            .commit()
            .await
            .map_err(|_| store_error(unavailable()))?;
        admin_revision(config_revision)
    }

    async fn record_test(
        &self,
        id: &str,
        revision: AdminRevision,
        result: ProxyTestResult,
        context: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| store_error(unavailable()))?;
        exclude_active_imports(&mut transaction, id).await?;
        // Keep the same settings-before-proxy lock order as configuration edits.
        let config_revision: i64 = sqlx::query_scalar(
            "select config_revision from runtime_settings where id = 1 for update",
        )
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| store_error(unavailable()))?;
        let current = transaction_record(&mut transaction, id)
            .await
            .map_err(store_error)?;
        if current.revision != revision {
            // Release the import-exclusion lock before a caller retries with
            // the current revision on another pooled connection.
            transaction
                .rollback()
                .await
                .map_err(|_| store_error(unavailable()))?;
            return Err(store_error(conflict(id)));
        }
        save_test(&mut transaction, &current, result)
            .await
            .map_err(store_error)?;
        if current.auto_location {
            sqlx::query("update outbound_proxies set revision = revision + 1, updated_at = greatest(now(), updated_at) where id = $1")
                .bind(id)
                .execute(&mut *transaction)
                .await
                .map_err(|_| store_error(unavailable()))?;
        }
        let updated = transaction_record(&mut transaction, id)
            .await
            .map_err(store_error)?;
        let revision = if current.effective_location() != updated.effective_location() {
            bump_config_revision_in_transaction(&mut transaction)
                .await
                .map_err(store_error)?
        } else {
            Revision::new(u64::try_from(config_revision).map_err(|_| store_error(invalid()))?)
                .map_err(store_error)?
        };
        audit(
            &mut transaction,
            context,
            "test",
            id,
            &["last_test", "detected_location"],
            revision,
        )
        .await
        .map_err(store_error)?;
        transaction
            .commit()
            .await
            .map_err(|_| store_error(unavailable()))?;
        Ok(ProxyMutation {
            config_revision: admin_revision(revision)?,
            record: updated,
        })
    }
}
