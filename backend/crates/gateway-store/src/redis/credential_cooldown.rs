//! 请求调度用的可丢失 Provider 级 cooldown Redis 存储。

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use gateway_admin::model::accounts::AccountRuntimeSnapshot;
use gateway_core::{
    account::{CredentialRevision, ProviderAccountId},
    provider_ports::{
        ProviderCooldown, ProviderCooldownPort, ProviderCooldownScope, ProviderScopedCooldown,
        ProviderStoreError, ProviderStoreErrorKind,
    },
};
use redis::{Script, aio::ConnectionManager};
use std::{collections::HashSet, sync::LazyLock, time::SystemTime};
use uuid::Uuid;

use crate::{Revision, StoreError, StoreResult, redis_unavailable, require_nonempty};

use super::{namespace, resource_fingerprint};

const COOLDOWN_READ_BATCH_SIZE: usize = 128;
const COOLDOWN_READ_IN_FLIGHT: usize = 4;

/// 复用同一连接，保留输入顺序和每个失败项的位置。
pub(super) async fn read_account_batches<'a, T, R, F>(
    accounts: &'a [T],
    account_id: impl Fn(&T) -> &ProviderAccountId,
    read: impl Fn(&'a [T]) -> F,
) -> Vec<StoreResult<Option<R>>>
where
    F: Future<Output = Vec<StoreResult<Option<R>>>>,
{
    if accounts.is_empty() {
        return Vec::new();
    }
    if accounts.len() <= COOLDOWN_READ_BATCH_SIZE {
        return read(accounts).await;
    }
    let mut results = Vec::with_capacity(accounts.len());
    let mut seen = HashSet::with_capacity(
        accounts
            .len()
            .min(COOLDOWN_READ_BATCH_SIZE * COOLDOWN_READ_IN_FLIGHT),
    );
    let mut remaining = accounts;
    while !remaining.is_empty() {
        // 读取会迁移或清理旧状态。NOSCRIPT 重试时，同一账号的后批不能抢先执行。
        seen.clear();
        let mut end = 0;
        for batch in remaining
            .chunks(COOLDOWN_READ_BATCH_SIZE)
            .take(COOLDOWN_READ_IN_FLIGHT)
        {
            if !seen.is_empty() && batch.iter().any(|item| seen.contains(account_id(item))) {
                break;
            }
            seen.extend(batch.iter().map(&account_id));
            end += batch.len();
        }
        let (group, rest) = remaining.split_at(end);
        remaining = rest;
        for values in
            futures::future::join_all(group.chunks(COOLDOWN_READ_BATCH_SIZE).map(&read)).await
        {
            results.extend(values);
        }
    }
    results
}

const WRITE_SCRIPT: &str = r#"
local current = tonumber(redis.call('HGET', KEYS[1], 'revision') or '0')
local incoming = tonumber(ARGV[1])
local incoming_until = tonumber(ARGV[2])
if current > incoming then return 0 end
local current_until = tonumber(redis.call('HGET', KEYS[1], 'until_ms') or '0')
local clock = redis.call('TIME')
local now_ms = (tonumber(clock[1]) * 1000) + math.floor(tonumber(clock[2]) / 1000)
if current == incoming and current_until >= incoming_until then
  if incoming_until > now_ms and #KEYS > 1 then
    redis.call('HSET', KEYS[1], 'observation_token', ARGV[4])
  end
  return 0
end
if incoming_until <= now_ms then
  redis.call('DEL', KEYS[1])
  if #KEYS > 1 then redis.call('ZREM', KEYS[2], ARGV[3]) end
  return 0
end
redis.call('HSET', KEYS[1], 'revision', ARGV[1], 'until_ms', ARGV[2])
if #KEYS > 1 then redis.call('HSET', KEYS[1], 'observation_token', ARGV[4]) end
local ttl = incoming_until - now_ms + 60000
redis.call('PEXPIRE', KEYS[1], ttl)
if #KEYS > 1 then redis.call('ZADD', KEYS[2], incoming_until, ARGV[3]) end
return 1
"#;

static WRITE_ACCOUNT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        &[
            super::account_error_protection::MIGRATE,
            "migrate_protection(KEYS[1], KEYS[3], KEYS[2], KEYS[4], ARGV[3])\n",
            WRITE_SCRIPT,
        ]
        .concat(),
    )
});

// 模型事实与目录索引同次写入；普通成功只清整账号冷却，不触碰这里的期限
const WRITE_SCOPED: &str = r#"
local current = tonumber(redis.call('HGET', KEYS[1], 'revision') or '0')
local incoming = tonumber(ARGV[1])
local until_ms = tonumber(ARGV[2])
local limited_ms = tonumber(ARGV[4])
local clock = redis.call('TIME')
local now_ms = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
if current > incoming or until_ms <= now_ms then return 0 end
if current == incoming then
  local previous = tonumber(redis.call('HGET', KEYS[1], 'until_ms') or '0')
  local limited = tonumber(redis.call('HGET', KEYS[1], 'rate_limited_until_ms') or '0')
  if previous >= until_ms and limited >= limited_ms then return 0 end
  until_ms = math.max(previous, until_ms)
  limited_ms = math.max(limited, limited_ms)
end
redis.call('HSET', KEYS[1], 'revision', incoming, 'until_ms', until_ms, 'rate_limited_until_ms', limited_ms)
redis.call('PEXPIREAT', KEYS[1], until_ms + 60000)
if limited_ms > now_ms then
  redis.call('ZADD', KEYS[2], limited_ms, ARGV[3])
  local latest = redis.call('ZRANGE', KEYS[2], -1, -1, 'WITHSCORES')
  redis.call('PEXPIREAT', KEYS[2], tonumber(latest[2]) + 60000)
  redis.call('ZADD', KEYS[3], 'GT', latest[2], ARGV[5])
else
  redis.call('ZREM', KEYS[2], ARGV[3])
end
return 1
"#;

const ACTIVE_SCOPES: &str = r#"
local clock = redis.call('TIME')
local now_ms = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now_ms)
return redis.call('ZRANGE', KEYS[1], 0, -1)
"#;

const READ_SCOPED: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local function read(key)
  if redis.call('EXISTS', key) == 0 then return {0, '0', '0', '0'} end
  local revision, until_ms, limited_ms = unpack(redis.call('HMGET', key, 'revision', 'until_ms', 'rate_limited_until_ms'))
  if not revision or not until_ms or tonumber(until_ms) <= now then
    redis.call('DEL', key)
    return {0, '0', '0', '0'}
  end
  return {1, revision, until_ms, limited_ms or '0'}
end
"#;

static READ_MODEL: LazyLock<Script> =
    LazyLock::new(|| Script::new(&[READ_SCOPED, "return read(KEYS[1])"].concat()));

static READ_MODELS: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        &[
            "if #KEYS > 1 and redis.call('EXISTS', unpack(KEYS)) == 0 then return false end\n",
            READ_SCOPED,
            r#"
local results = {}
for i, key in ipairs(KEYS) do
  local ok, value = pcall(read, key)
  results[i] = ok and value or false
end
return results
"#,
        ]
        .concat(),
    )
});

const READ_SCRIPT: &str = r#"
local revision = redis.call('HGET', KEYS[1], 'revision')
local until_ms = redis.call('HGET', KEYS[1], 'until_ms')
if revision == false or until_ms == false then
  redis.call('DEL', KEYS[1])
  if #KEYS > 1 then redis.call('ZREM', KEYS[2], ARGV[1]) end
  return {0, '0', '0', ''}
end
local clock = redis.call('TIME')
local now_ms = (tonumber(clock[1]) * 1000) + math.floor(tonumber(clock[2]) / 1000)
if tonumber(until_ms) <= now_ms then
  redis.call('DEL', KEYS[1])
  if #KEYS > 1 then redis.call('ZREM', KEYS[2], ARGV[1]) end
  return {0, '0', '0', ''}
end
return {1, revision, until_ms, redis.call('HGET', KEYS[1], 'observation_token') or ''}
"#;

const INVALIDATE_SCRIPT: &str = r#"
local current = tonumber(redis.call('HGET', KEYS[1], 'revision') or '0')
if current > tonumber(ARGV[1]) then return 0 end
redis.call('DEL', KEYS[1])
if #KEYS > 1 then redis.call('ZREM', KEYS[2], ARGV[2]) end
return 1
"#;

const RECOVER_OBSERVED_SCRIPT: &str = r#"
if redis.call('HGET', KEYS[1], 'revision') ~= ARGV[1]
   or redis.call('HGET', KEYS[1], 'until_ms') ~= ARGV[2]
   or ARGV[4] == ''
   or redis.call('HGET', KEYS[1], 'observation_token') ~= ARGV[4] then return 0 end
redis.call('DEL', KEYS[1])
redis.call('ZREM', KEYS[2], ARGV[3])
return 1
"#;

// Account reads and clears must migrate before inspecting expiry or deleting the legacy key.
fn account_cooldown_script(script: &str, account_arg: usize) -> Script {
    Script::new(
        &[
            super::account_error_protection::MIGRATE,
            &format!(
                "migrate_protection(KEYS[1], KEYS[3], KEYS[2], KEYS[4], ARGV[{account_arg}])\n"
            ),
            script,
        ]
        .concat(),
    )
}
static READ_ACCOUNT: LazyLock<Script> = LazyLock::new(|| account_cooldown_script(READ_SCRIPT, 1));
// 每项仍走单条读取使用的迁移和过期逻辑，保留观察令牌及失败项位置。
static READ_ACCOUNTS: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        &[
            super::account_error_protection::MIGRATE,
            r#"
local function read(KEYS, ARGV)
  migrate_protection(KEYS[1], KEYS[3], KEYS[2], KEYS[4], ARGV[1])
"#,
            READ_SCRIPT,
            r#"
end
local rows = {}
for i, account in ipairs(ARGV) do
  local ok, row = pcall(read, {KEYS[2*i+1], KEYS[1], KEYS[2*i+2], KEYS[2]}, {account})
  rows[i] = ok and row or false
end
return rows
"#,
        ]
        .concat(),
    )
});
static INVALIDATE_ACCOUNT: LazyLock<Script> =
    LazyLock::new(|| account_cooldown_script(INVALIDATE_SCRIPT, 2));
static RECOVER_OBSERVED_ACCOUNT: LazyLock<Script> =
    LazyLock::new(|| account_cooldown_script(RECOVER_OBSERVED_SCRIPT, 3));

const ACTIVE_COOLDOWNS_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now_ms = (tonumber(clock[1]) * 1000) + math.floor(tonumber(clock[2]) / 1000)
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now_ms)
return redis.call('ZRANGEBYSCORE', KEYS[1], '(' .. now_ms, '+inf', 'WITHSCORES')
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialCooldown {
    pub provider_account_id: String,
    pub credential_revision: Revision,
    pub cooldown_until: DateTime<Utc>,
}

#[async_trait]
pub trait CredentialCooldownRepository: Send + Sync {
    async fn cache_credential_cooldown(&self, cooldown: &CredentialCooldown) -> StoreResult<bool>;
    async fn read_credential_cooldown(
        &self,
        provider_account_id: &str,
    ) -> StoreResult<Option<CredentialCooldown>>;
    async fn invalidate_credential_cooldown(
        &self,
        provider_account_id: &str,
        through_revision: Revision,
    ) -> StoreResult<bool>;
    /// 删除账号时清除该账号全部 account/model scope cooldown key。
    async fn delete_account_cooldowns(&self, provider_account_id: &str) -> StoreResult<bool>;
}

#[derive(Clone)]
pub struct RedisCredentialCooldownRepository {
    pub(super) connection: ConnectionManager,
    pub(super) namespace: String,
    pub(super) protection_enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

struct StoredCooldown {
    revision: Revision,
    until: DateTime<Utc>,
    observation_token: Option<String>,
}

impl RedisCredentialCooldownRepository {
    pub fn new(connection: ConnectionManager, key_namespace: &str) -> StoreResult<Self> {
        Ok(Self {
            connection,
            namespace: namespace(key_namespace)?,
            protection_enabled: Default::default(),
        })
    }

    pub(super) fn key(&self, provider_account_id: &str) -> StoreResult<String> {
        let fingerprint = resource_fingerprint("credential cooldown", provider_account_id)?;
        Ok(self.cooldown_key(&fingerprint))
    }

    pub(super) fn cooldown_key(&self, fingerprint: &str) -> String {
        format!("{}:account:{fingerprint}:cooldown", self.namespace)
    }

    pub(super) fn active_index_key(&self) -> String {
        format!("{}:account:active-cooldowns", self.namespace)
    }

    fn model_index_key(&self, account: &str) -> StoreResult<String> {
        Ok(format!("{}:models", self.key(account)?))
    }

    fn active_model_index_key(&self) -> String {
        format!("{}:account:active-model-cooldowns", self.namespace)
    }

    pub(super) async fn read_model_cooldowns(
        &self,
        account: &str,
    ) -> StoreResult<Vec<ProviderScopedCooldown>> {
        let models: Vec<String> = Script::new(ACTIVE_SCOPES)
            .key(self.model_index_key(account)?)
            .invoke_async(&mut self.connection.clone())
            .await
            .map_err(|source| {
                redis_unavailable("list account model cooldowns").with_source(source)
            })?;
        let account =
            ProviderAccountId::new(account).map_err(|_| invalid("invalid cooldown account"))?;
        let scopes = models
            .into_iter()
            .map(|model| {
                gateway_core::routing::UpstreamModelId::new(model)
                    .map(ProviderCooldownScope::upstream_model)
                    .map_err(|_| invalid("invalid cooldown model"))
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let mut cooldowns = Vec::new();
        for scopes in scopes.chunks(128) {
            let values = self
                .read_script_batch(
                    READ_MODELS.prepare_invoke(),
                    scopes,
                    |command, scope| {
                        command.key(self.scoped_key(account.as_str(), scope)?);
                        Ok(())
                    },
                    |scope, value| {
                        let value = redis::from_redis_value(value).map_err(|source| {
                            redis_unavailable("decode model cooldown").with_source(source)
                        })?;
                        parse_scoped_cooldown(value, &account, scope)
                    },
                )
                .await;
            for (scope, value) in scopes.iter().zip(values) {
                if let Some(cooldown) = value?
                    && let Some(until) = cooldown
                        .rate_limited_until()
                        .filter(|until| *until > SystemTime::now())
                {
                    cooldowns.push(
                        ProviderScopedCooldown::new(
                            account.clone(),
                            cooldown.credential_revision(),
                            scope.clone(),
                            until,
                        )
                        .with_rate_limited_until(Some(until)),
                    );
                }
            }
        }
        Ok(cooldowns)
    }

    fn scoped_key(
        &self,
        provider_account_id: &str,
        scope: &ProviderCooldownScope,
    ) -> StoreResult<String> {
        let scope_fingerprint = resource_fingerprint("credential cooldown scope", scope.value())?;
        self.scoped_key_for_digest(provider_account_id, scope, &scope_fingerprint)
    }

    fn scoped_key_for_digest(
        &self,
        provider_account_id: &str,
        scope: &ProviderCooldownScope,
        scope_fingerprint: &str,
    ) -> StoreResult<String> {
        let account_fingerprint = resource_fingerprint("credential cooldown", provider_account_id)?;
        Ok(format!(
            "{}:account:{account_fingerprint}:cooldown:{}:{scope_fingerprint}",
            self.namespace,
            scope.kind(),
        ))
    }

    async fn cache_at_key(
        &self,
        key: String,
        credential_revision: Revision,
        cooldown_until: DateTime<Utc>,
        index_member: Option<&str>,
    ) -> StoreResult<bool> {
        let until_ms = cooldown_until.timestamp_millis();
        if until_ms <= 0 {
            return Err(invalid("cooldown expiry must be positive"));
        }
        let mut connection = self.connection.clone();
        let written = if let Some(index_member) = index_member {
            WRITE_ACCOUNT
                .key(key)
                .key(self.active_index_key())
                .key(self.protection_key(index_member)?)
                .key(self.protection_index_key())
                .arg(credential_revision.get())
                .arg(until_ms)
                .arg(index_member)
                .arg(Uuid::new_v4().to_string())
                .invoke_async::<i64>(&mut connection)
                .await
        } else {
            Script::new(WRITE_SCRIPT)
                .key(key)
                .arg(credential_revision.get())
                .arg(until_ms)
                .arg("")
                .invoke_async::<i64>(&mut connection)
                .await
        }
        .map_err(|error| redis_unavailable("cache credential cooldown").with_source(error))?;
        Ok(written == 1)
    }

    async fn read_at_key(
        &self,
        key: String,
        index_member: Option<&str>,
    ) -> StoreResult<Option<StoredCooldown>> {
        let mut connection = self.connection.clone();
        let result = if let Some(index_member) = index_member {
            READ_ACCOUNT
                .key(key)
                .key(self.active_index_key())
                .key(self.protection_key(index_member)?)
                .key(self.protection_index_key())
                .arg(index_member)
                .invoke_async(&mut connection)
                .await
        } else {
            Script::new(READ_SCRIPT)
                .key(key)
                .arg("")
                .invoke_async(&mut connection)
                .await
        };
        parse_stored_cooldown(
            result.map_err(|error| {
                redis_unavailable("read credential cooldown").with_source(error)
            })?,
        )
    }

    /// 整批 nil 表示所有事实键均不存在，数组内的 nil 仅标记该项读取失败
    /// 编码失败的项不占回复位置
    pub(super) async fn read_script_batch<T, R>(
        &self,
        mut command: redis::ScriptInvocation<'_>,
        batch: &[T],
        append: impl Fn(&mut redis::ScriptInvocation<'_>, &T) -> StoreResult<()>,
        decode: impl Fn(&T, redis::Value) -> StoreResult<Option<R>>,
    ) -> Vec<StoreResult<Option<R>>> {
        let inputs: Vec<_> = batch
            .iter()
            .map(|item| append(&mut command, item))
            .collect();
        let values = crate::timing::observe(
            "redis_cooldown_batch",
            command.invoke_async::<Option<Vec<Option<redis::Value>>>>(&mut self.connection.clone()),
        )
        .await;
        let mut values = match values {
            Ok(None) => {
                return inputs
                    .into_iter()
                    .map(|input| input.map(|()| None))
                    .collect();
            }
            Ok(Some(values)) => values.into_iter(),
            Err(source) => {
                let error = redis_unavailable("read cooldown batch").with_source(source);
                return inputs
                    .into_iter()
                    .map(|input| input.and(Err(error.clone())))
                    .collect();
            }
        };
        inputs
            .into_iter()
            .zip(batch)
            .map(|(input, item)| {
                input?;
                let value = values
                    .next()
                    .ok_or_else(|| invalid("missing cooldown batch response"))?
                    .ok_or_else(|| invalid("invalid cooldown batch entry"))?;
                decode(item, value)
            })
            .collect()
    }

    async fn invalidate_at_key(
        &self,
        key: String,
        through_revision: Revision,
        index_member: Option<&str>,
    ) -> StoreResult<bool> {
        let mut connection = self.connection.clone();
        let removed = if let Some(index_member) = index_member {
            INVALIDATE_ACCOUNT
                .key(key)
                .key(self.active_index_key())
                .key(self.protection_key(index_member)?)
                .key(self.protection_index_key())
                .arg(through_revision.get())
                .arg(index_member)
                .invoke_async::<i64>(&mut connection)
                .await
        } else {
            Script::new(INVALIDATE_SCRIPT)
                .key(key)
                .arg(through_revision.get())
                .arg("")
                .invoke_async::<i64>(&mut connection)
                .await
        }
        .map_err(|error| redis_unavailable("invalidate credential cooldown").with_source(error))?;
        Ok(removed == 1)
    }

    pub(crate) async fn active_cooldowns(&self) -> StoreResult<AccountRuntimeSnapshot> {
        let mut connection = self.connection.clone();
        let values = Script::new(ACTIVE_COOLDOWNS_SCRIPT)
            .key(self.active_index_key())
            .invoke_async::<Vec<String>>(&mut connection)
            .await
            .map_err(|error| {
                redis_unavailable("list active credential cooldowns").with_source(error)
            })?;
        if values.len() % 2 != 0 {
            return Err(invalid("active cooldown index is invalid"));
        }
        let mut rate_limited_until = std::collections::BTreeMap::new();
        for pair in values.as_chunks::<2>().0 {
            let until_ms = pair[1]
                .parse::<i64>()
                .map_err(|_| invalid("active cooldown expiry is invalid"))?;
            let until = DateTime::from_timestamp_millis(until_ms)
                .ok_or_else(|| invalid("active cooldown expiry is invalid"))?;
            rate_limited_until.insert(pair[0].clone(), until);
        }
        let accounts: Vec<String> = Script::new(ACTIVE_SCOPES)
            .key(self.active_model_index_key())
            .invoke_async(&mut connection)
            .await
            .map_err(|error| {
                redis_unavailable("list model cooldown accounts").with_source(error)
            })?;
        let mut model_cooldowns = std::collections::BTreeMap::new();
        for batch in accounts.chunks(super::ACCOUNT_STATE_READ_CONCURRENCY) {
            for (account, models) in
                futures::future::join_all(batch.iter().map(|account| async move {
                    (account, self.read_model_cooldowns(account).await)
                }))
                .await
            {
                let models = models?;
                if !models.is_empty() {
                    model_cooldowns.insert(account.clone(), models);
                }
            }
        }
        Ok(AccountRuntimeSnapshot {
            model_cooldowns,
            error_protections: Default::default(),
            rate_limited_until,
            in_flight: None,
        })
    }
}

#[async_trait]
impl CredentialCooldownRepository for RedisCredentialCooldownRepository {
    async fn cache_credential_cooldown(&self, cooldown: &CredentialCooldown) -> StoreResult<bool> {
        require_nonempty(
            "credential cooldown",
            "provider_account_id",
            &cooldown.provider_account_id,
        )?;
        self.cache_at_key(
            self.key(&cooldown.provider_account_id)?,
            cooldown.credential_revision,
            cooldown.cooldown_until,
            Some(&cooldown.provider_account_id),
        )
        .await
    }

    async fn read_credential_cooldown(
        &self,
        provider_account_id: &str,
    ) -> StoreResult<Option<CredentialCooldown>> {
        require_nonempty(
            "credential cooldown",
            "provider_account_id",
            provider_account_id,
        )?;
        self.read_at_key(self.key(provider_account_id)?, Some(provider_account_id))
            .await
            .map(|value| {
                value.map(|record| CredentialCooldown {
                    provider_account_id: provider_account_id.to_owned(),
                    credential_revision: record.revision,
                    cooldown_until: record.until,
                })
            })
    }

    async fn invalidate_credential_cooldown(
        &self,
        provider_account_id: &str,
        through_revision: Revision,
    ) -> StoreResult<bool> {
        require_nonempty(
            "credential cooldown",
            "provider_account_id",
            provider_account_id,
        )?;
        self.invalidate_at_key(
            self.key(provider_account_id)?,
            through_revision,
            Some(provider_account_id),
        )
        .await
    }

    async fn delete_account_cooldowns(&self, provider_account_id: &str) -> StoreResult<bool> {
        require_nonempty(
            "credential cooldown",
            "provider_account_id",
            provider_account_id,
        )?;
        // 账号删除：清除该账号的 account key 与全部 model-scoped key。
        // 用 SCAN 精确匹配命名空间内该账号前缀，避免 KEYS 阻塞。
        let mut connection = self.connection.clone();
        let account_key = self.key(provider_account_id)?;
        let mut keys = vec![
            account_key.clone(),
            self.protection_key(provider_account_id)?,
            self.protection_state_key(provider_account_id)?,
        ];
        let pattern = format!(
            "{}:account:{}:cooldown:*",
            self.namespace,
            resource_fingerprint("credential cooldown", provider_account_id)?
        );
        let mut cursor = 0_i64;
        loop {
            let (next, found): (i64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(100)
                .query_async(&mut connection)
                .await
                .map_err(|error| {
                    redis_unavailable("scan account cooldown keys").with_source(error)
                })?;
            keys.extend(found);
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        if keys.is_empty() {
            return Ok(false);
        }
        let removed: i64 = redis::cmd("DEL")
            .arg(keys)
            .query_async(&mut connection)
            .await
            .map_err(|error| {
                redis_unavailable("delete account cooldown keys").with_source(error)
            })?;
        let index_removed: i64 = redis::cmd("ZREM")
            .arg(self.active_index_key())
            .arg(provider_account_id)
            .query_async(&mut connection)
            .await
            .map_err(|error| {
                redis_unavailable("remove active account cooldown").with_source(error)
            })?;
        let _: i64 = redis::cmd("ZREM")
            .arg(self.protection_index_key())
            .arg(provider_account_id)
            .query_async(&mut connection)
            .await
            .map_err(|error| redis_unavailable("remove protection index").with_source(error))?;
        let _: i64 = redis::cmd("ZREM")
            .arg(self.active_model_index_key())
            .arg(provider_account_id)
            .query_async(&mut connection)
            .await
            .map_err(|error| redis_unavailable("remove model cooldown index").with_source(error))?;
        Ok(removed > 0 || index_removed > 0)
    }
}

impl ProviderCooldownPort for RedisCredentialCooldownRepository {
    fn publish_protection_policy<'a>(
        &'a self,
        policy: &'a gateway_core::account::AccountErrorProtection,
        revision: gateway_core::routing::ConfigRevision,
    ) -> futures::future::BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            self.publish_policy(policy, revision)
                .await
                .map_err(|error| provider_unavailable("publish protection").with_source(error))
        })
    }
    fn begin_protection<'a>(
        &'a self,
        account: &'a ProviderAccountId,
        revision: CredentialRevision,
        fingerprint: &'a str,
        snapshot_revision: gateway_core::routing::ConfigRevision,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<gateway_core::provider_ports::AccountProtectionGuard>, ProviderStoreError>,
    > {
        Box::pin(async move {
            self.begin_account_protection(account, revision, fingerprint, snapshot_revision)
                .await
                .map_err(|error| provider_unavailable("begin protection").with_source(error))
        })
    }
    fn advance_protection_revision<'a>(
        &'a self,
        account: &'a ProviderAccountId,
        revision: CredentialRevision,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.advance_account_protection_revision(account, revision)
                .await
                .map_err(|error| provider_unavailable("advance protection").with_source(error))
        })
    }
    fn record_protection_failure<'a>(
        &'a self,
        guard: &'a gateway_core::provider_ports::AccountProtectionGuard,
        policy: &'a gateway_core::account::AccountErrorProtection,
        matched: &'a [gateway_core::account::AccountProtectionMatch],
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.protection_failure(guard, policy, matched)
                .await
                .map_err(|error| {
                    provider_unavailable("record protection failure").with_source(error)
                })
        })
    }
    fn record_protection_success<'a>(
        &'a self,
        guard: &'a gateway_core::provider_ports::AccountProtectionGuard,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.protection_success(guard).await.map_err(|error| {
                provider_unavailable("record protection success").with_source(error)
            })
        })
    }
    fn read_protection<'a>(
        &'a self,
        account: &'a ProviderAccountId,
        revision: CredentialRevision,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<gateway_core::provider_ports::AccountProtectionState>, ProviderStoreError>,
    > {
        Box::pin(async move {
            self.read_account_protection(account.as_str(), Some(revision))
                .await
                .map_err(|error| provider_unavailable("read protection").with_source(error))
        })
    }

    fn read_many<'a>(
        &'a self,
        account_ids: &'a [ProviderAccountId],
    ) -> futures::future::BoxFuture<'a, Vec<Result<Option<ProviderCooldown>, ProviderStoreError>>>
    {
        Box::pin(async move {
            let values = read_account_batches(
                account_ids,
                |account| account,
                |batch| {
                    let mut command = READ_ACCOUNTS.key(self.active_index_key());
                    command.key(self.protection_index_key());
                    self.read_script_batch(
                        command,
                        batch,
                        |command, account| {
                            let fingerprint =
                                resource_fingerprint("credential cooldown", account.as_str())?;
                            let cooldown = self.cooldown_key(&fingerprint);
                            let protection = self.protection_key_for_digest(&fingerprint);
                            command.key(cooldown).key(protection).arg(account.as_str());
                            Ok(())
                        },
                        |_, value| {
                            let value = redis::from_redis_value(value).map_err(|source| {
                                redis_unavailable("decode cooldown").with_source(source)
                            })?;
                            parse_stored_cooldown(value)
                        },
                    )
                },
            )
            .await;
            account_ids
                .iter()
                .zip(values)
                .map(|(account, value)| {
                    let value = value.map_err(|source| {
                        provider_unavailable("read credential cooldown").with_source(source)
                    })?;
                    value
                        .map(|record| {
                            let revision = CredentialRevision::new(record.revision.get())
                                .map_err(|_| provider_invalid("decode credential cooldown"))?;
                            Ok(ProviderCooldown::new(
                                account.clone(),
                                revision,
                                record.until.into(),
                            )
                            .with_observation_token(record.observation_token))
                        })
                        .transpose()
                })
                .collect()
        })
    }

    fn read_protection_many<'a>(
        &'a self,
        accounts: &'a [(ProviderAccountId, CredentialRevision)],
    ) -> futures::future::BoxFuture<
        'a,
        Vec<
            Result<
                Option<gateway_core::provider_ports::AccountProtectionState>,
                ProviderStoreError,
            >,
        >,
    > {
        Box::pin(async move {
            self.read_account_protections(accounts)
                .await
                .into_iter()
                .map(|result| {
                    result.map_err(|error| {
                        provider_unavailable("read protection batch").with_source(error)
                    })
                })
                .collect()
        })
    }

    fn clear_if_observed<'a>(
        &'a self,
        observed: &'a ProviderCooldown,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let Some(observation_token) = observed.observation_token() else {
                return Ok(false);
            };
            let key = self
                .key(observed.account_id().as_str())
                .map_err(|_| provider_invalid("encode cooldown key"))?;
            let until: DateTime<Utc> = observed.until().into();
            let result: i64 = RECOVER_OBSERVED_ACCOUNT
                .key(key)
                .key(self.active_index_key())
                .key(
                    self.protection_key(observed.account_id().as_str())
                        .map_err(|_| provider_invalid("protection key"))?,
                )
                .key(self.protection_index_key())
                .arg(observed.credential_revision().get())
                .arg(until.timestamp_millis())
                .arg(observed.account_id().as_str())
                .arg(observation_token)
                .invoke_async(&mut self.connection.clone())
                .await
                .map_err(|_| provider_unavailable("recover observed cooldown"))?;
            Ok(result == 1)
        })
    }

    fn put_if_later(
        &self,
        cooldown: ProviderCooldown,
    ) -> futures::future::BoxFuture<'_, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let record = CredentialCooldown {
                provider_account_id: cooldown.account_id().as_str().to_owned(),
                credential_revision: Revision::new(cooldown.credential_revision().get())
                    .map_err(|_| provider_invalid("encode credential cooldown"))?,
                cooldown_until: cooldown.until().into(),
            };
            CredentialCooldownRepository::cache_credential_cooldown(self, &record)
                .await
                .map_err(|error| {
                    provider_unavailable("cache credential cooldown").with_source(error)
                })
        })
    }

    fn read<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> futures::future::BoxFuture<'a, Result<Option<ProviderCooldown>, ProviderStoreError>> {
        Box::pin(async move {
            self.read_at_key(
                self.key(account_id.as_str())
                    .map_err(|_| provider_invalid("encode cooldown key"))?,
                Some(account_id.as_str()),
            )
            .await
            .map_err(|error| provider_unavailable("read credential cooldown").with_source(error))?
            .map(|record| {
                let revision = CredentialRevision::new(record.revision.get())
                    .map_err(|_| provider_invalid("decode credential cooldown"))?;
                Ok(
                    ProviderCooldown::new(account_id.clone(), revision, record.until.into())
                        .with_observation_token(record.observation_token),
                )
            })
            .transpose()
        })
    }

    fn clear<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        through_revision: CredentialRevision,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let revision = Revision::new(through_revision.get())
                .map_err(|_| provider_invalid("encode credential cooldown revision"))?;
            CredentialCooldownRepository::invalidate_credential_cooldown(
                self,
                account_id.as_str(),
                revision,
            )
            .await
            .map_err(|error| provider_unavailable("clear credential cooldown").with_source(error))
        })
    }

    fn put_scoped_if_later(
        &self,
        cooldown: ProviderScopedCooldown,
    ) -> futures::future::BoxFuture<'_, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let revision = Revision::new(cooldown.credential_revision().get())
                .map_err(|_| provider_invalid("encode scoped credential cooldown"))?;
            let account = cooldown.account_id().as_str();
            let key = self
                .scoped_key(account, cooldown.scope())
                .map_err(|_| provider_invalid("encode scoped credential cooldown"))?;
            let index = self
                .model_index_key(account)
                .map_err(|_| provider_invalid("encode model cooldown index"))?;
            let until: DateTime<Utc> = cooldown.until().into();
            let written: i64 = Script::new(WRITE_SCOPED)
                .key(key)
                .key(index)
                .key(self.active_model_index_key())
                .arg(revision.get())
                .arg(until.timestamp_millis())
                .arg(cooldown.scope().value())
                .arg(
                    cooldown
                        .rate_limited_until()
                        .map(DateTime::<Utc>::from)
                        .map_or(0, |time| time.timestamp_millis()),
                )
                .arg(account)
                .invoke_async(&mut self.connection.clone())
                .await
                .map_err(|source| {
                    provider_unavailable("cache scoped credential cooldown")
                        .with_source(redis_unavailable("write model cooldown").with_source(source))
                })?;
            Ok(written == 1)
        })
    }

    fn list_model_cooldowns<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> futures::future::BoxFuture<'a, Result<Vec<ProviderScopedCooldown>, ProviderStoreError>>
    {
        Box::pin(async move {
            self.read_model_cooldowns(account_id.as_str())
                .await
                .map_err(|source| {
                    provider_unavailable("list account model cooldowns").with_source(source)
                })
        })
    }

    fn read_scoped<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        scope: &'a ProviderCooldownScope,
    ) -> futures::future::BoxFuture<'a, Result<Option<ProviderScopedCooldown>, ProviderStoreError>>
    {
        Box::pin(async move {
            let key = self
                .scoped_key(account_id.as_str(), scope)
                .map_err(|_| provider_invalid("encode scoped credential cooldown"))?;
            let value = READ_MODEL
                .key(key)
                .invoke_async(&mut self.connection.clone())
                .await
                .map_err(|source| redis_unavailable("read scoped cooldown").with_source(source))
                .and_then(|value| parse_scoped_cooldown(value, account_id, scope));
            value.map_err(|source| {
                provider_unavailable("read scoped credential cooldown").with_source(source)
            })
        })
    }

    fn read_scoped_many<'a>(
        &'a self,
        account_ids: &'a [ProviderAccountId],
        scope: &'a ProviderCooldownScope,
    ) -> futures::future::BoxFuture<
        'a,
        Vec<Result<Option<ProviderScopedCooldown>, ProviderStoreError>>,
    > {
        Box::pin(async move {
            let digest = resource_fingerprint("credential cooldown scope", scope.value());
            read_account_batches(
                account_ids,
                |account| account,
                |batch| {
                    self.read_script_batch(
                        READ_MODELS.prepare_invoke(),
                        batch,
                        |command, account| {
                            let digest = digest.as_ref().map_err(Clone::clone)?;
                            command.key(self.scoped_key_for_digest(
                                account.as_str(),
                                scope,
                                digest,
                            )?);
                            Ok(())
                        },
                        |account, value| {
                            let value = redis::from_redis_value(value).map_err(|source| {
                                redis_unavailable("decode scoped cooldown").with_source(source)
                            })?;
                            parse_scoped_cooldown(value, account, scope)
                        },
                    )
                },
            )
            .await
            .into_iter()
            .map(|value| {
                value.map_err(|source| {
                    provider_unavailable("read scoped credential cooldown").with_source(source)
                })
            })
            .collect()
        })
    }

    fn clear_scoped<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        scope: &'a ProviderCooldownScope,
        through_revision: CredentialRevision,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let key = self
                .scoped_key(account_id.as_str(), scope)
                .map_err(|_| provider_invalid("encode model cooldown"))?;
            let index = self
                .model_index_key(account_id.as_str())
                .map_err(|_| provider_invalid("encode model index"))?;
            let removed: i64 = Script::new(INVALIDATE_SCRIPT)
                .key(key)
                .key(index)
                .arg(through_revision.get())
                .arg(scope.value())
                .invoke_async(&mut self.connection.clone())
                .await
                .map_err(|error| {
                    provider_unavailable("clear scoped credential cooldown").with_source(error)
                })?;
            Ok(removed == 1)
        })
    }

    fn clear_all<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.delete_account_cooldowns(account_id.as_str())
                .await
                .map_err(|error| {
                    provider_unavailable("clear all credential cooldowns").with_source(error)
                })
        })
    }
}

pub(super) fn invalid(message: &str) -> StoreError {
    StoreError::InvalidData {
        entity: "credential cooldown",
        message: message.to_owned(),
    }
}

fn provider_unavailable(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::Unavailable, operation)
}

fn provider_invalid(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::InvalidData, operation)
}

fn parse_stored_cooldown(
    (present, revision, until_ms, observation_token): (i64, String, String, String),
) -> StoreResult<Option<StoredCooldown>> {
    if present == 0 {
        return Ok(None);
    }
    let revision = revision
        .parse::<u64>()
        .map_err(|_| invalid("cached cooldown revision is invalid"))?;
    let until_ms = until_ms
        .parse::<i64>()
        .map_err(|_| invalid("cached cooldown expiry is invalid"))?;
    let cooldown_until = DateTime::from_timestamp_millis(until_ms)
        .ok_or_else(|| invalid("cached cooldown expiry is invalid"))?;
    Ok(Some(StoredCooldown {
        revision: Revision::new(revision)?,
        until: cooldown_until,
        observation_token: (!observation_token.is_empty()).then_some(observation_token),
    }))
}

type ScopedCooldownReply = (i64, String, i64, i64);

fn parse_scoped_cooldown(
    (present, revision, until_ms, limited_ms): ScopedCooldownReply,
    account: &ProviderAccountId,
    scope: &ProviderCooldownScope,
) -> StoreResult<Option<ProviderScopedCooldown>> {
    if present == 0 {
        return Ok(None);
    }
    let revision = revision
        .parse::<u64>()
        .map_err(|source| invalid("cached cooldown revision is invalid").with_source(source))?;
    let revision =
        CredentialRevision::new(revision).map_err(|_| invalid("invalid cooldown revision"))?;
    let deadline = |ms| {
        DateTime::from_timestamp_millis(ms)
            .map(SystemTime::from)
            .ok_or_else(|| invalid("cached cooldown expiry is invalid"))
    };
    Ok(Some(
        ProviderScopedCooldown::new(
            account.clone(),
            revision,
            scope.clone(),
            deadline(until_ms)?,
        )
        .with_rate_limited_until((limited_ms > 0).then(|| deadline(limited_ms)).transpose()?),
    ))
}
