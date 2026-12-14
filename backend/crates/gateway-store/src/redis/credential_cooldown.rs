//! 请求调度用的可丢失 Provider 级 cooldown Redis 存储。

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use gateway_admin::model::accounts::AccountRuntimeSnapshot;
use gateway_core::{
    account::{CredentialRevision, ProviderAccountId},
    provider_ports::{
        ModelQuotaProbe, ProviderCooldown, ProviderCooldownPort, ProviderCooldownScope,
        ProviderScopedCooldown, ProviderStoreError, ProviderStoreErrorKind,
    },
};
use redis::{Script, aio::ConnectionManager};
use std::{sync::LazyLock, time::SystemTime};
use uuid::Uuid;

use crate::{Revision, StoreError, StoreResult, redis_unavailable, require_nonempty};

use super::{namespace, resource_fingerprint};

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

// 普通期限和待探测额度独立保存。待探测项用 +inf 保留索引，只有同代结果能改期或解除
const WRITE_SCOPED: &str = r#"
local revision, until_ms, limited_ms, generation = unpack(redis.call('HMGET', KEYS[1],
  'revision', 'until_ms', 'rate_limited_until_ms', 'probe_generation'))
local current = tonumber(revision or '0')
local incoming = tonumber(ARGV[1])
local model, account, expected = ARGV[3], ARGV[5], ARGV[9]
local clock = redis.call('TIME')
local now_ms = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
if current > incoming then return 0 end
if expected ~= '' and (current ~= incoming or generation ~= expected) then return 0 end
if expected == '' and ARGV[6] == '' and tonumber(ARGV[2]) <= now_ms then return 0 end
if current < incoming then
  redis.call('DEL', KEYS[1])
  until_ms, limited_ms, generation = 0, 0, false
end
until_ms, limited_ms = tonumber(until_ms or '0'), tonumber(limited_ms or '0')
if ARGV[6] ~= '' then
  local at, step = tonumber(ARGV[7]), tonumber(ARGV[8])
  if expected == '' and generation then
    at = math.max(at, tonumber(redis.call('HGET', KEYS[1], 'probe_at_ms')))
    step = math.max(step, tonumber(redis.call('HGET', KEYS[1], 'probe_step')))
  end
  generation = ARGV[6]
  redis.call('HSET', KEYS[1], 'probe_generation', generation, 'probe_at_ms', at, 'probe_step', step)
elseif expected ~= '' then
  redis.call('HDEL', KEYS[1], 'probe_generation', 'probe_at_ms', 'probe_step')
  generation = false
else
  local deadline, limited = tonumber(ARGV[2]), tonumber(ARGV[4])
  if until_ms >= deadline and limited_ms >= limited then return 0 end
  until_ms, limited_ms = math.max(until_ms, deadline), math.max(limited_ms, limited)
end
if generation or until_ms > now_ms then
  redis.call('HSET', KEYS[1], 'revision', incoming, 'until_ms', until_ms, 'rate_limited_until_ms', limited_ms)
  if generation then redis.call('PERSIST', KEYS[1])
  else redis.call('PEXPIREAT', KEYS[1], until_ms + 60000) end
else
  redis.call('DEL', KEYS[1])
end
if generation or limited_ms > now_ms then
  redis.call('ZADD', KEYS[2], generation and '+inf' or limited_ms, model)
else
  redis.call('ZREM', KEYS[2], model)
end
local latest = redis.call('ZRANGE', KEYS[2], -1, -1, 'WITHSCORES')
if latest[2] then
  if latest[2] == 'inf' then redis.call('PERSIST', KEYS[2])
  else redis.call('PEXPIREAT', KEYS[2], tonumber(latest[2]) + 60000) end
  redis.call('ZADD', KEYS[3], latest[2], account)
else
  redis.call('ZREM', KEYS[3], account)
end
return 1
"#;

// 只推进仍处于原版本的待探测项。原地换代，保留并发更新的退避、独立冷却和索引。
const CARRY_TRANSPORT_QUOTAS: &str = r#"
for i, key in ipairs(KEYS) do
  local revision, generation = unpack(redis.call('HMGET', key, 'revision', 'probe_generation'))
  if revision == ARGV[1] and generation then
    redis.call('HSET', key, 'revision', ARGV[2], 'probe_generation', ARGV[i + 2])
  end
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
local revision = redis.call('HGET', KEYS[1], 'revision')
local until_ms = redis.call('HGET', KEYS[1], 'until_ms')
local clock = redis.call('TIME')
local now_ms = (tonumber(clock[1]) * 1000) + math.floor(tonumber(clock[2]) / 1000)
local generation = redis.call('HGET', KEYS[1], 'probe_generation')
if not revision or not until_ms or (not generation and tonumber(until_ms) <= now_ms) then
  redis.call('DEL', KEYS[1])
  return {0, '0', '0', '0', '', '0', '0'}
end
return {1, revision, until_ms, redis.call('HGET', KEYS[1], 'rate_limited_until_ms') or '0',
  generation or '', redis.call('HGET', KEYS[1], 'probe_at_ms') or '0', redis.call('HGET', KEYS[1], 'probe_step') or '0'}
"#;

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
redis.call('ZREM', KEYS[2], ARGV[2])
if #KEYS == 3 then
  local latest = redis.call('ZRANGE', KEYS[2], -1, -1, 'WITHSCORES')
  if latest[2] then
    redis.call('ZADD', KEYS[3], latest[2], ARGV[3])
    if latest[2] ~= 'inf' then redis.call('PEXPIREAT', KEYS[2], tonumber(latest[2]) + 60000) end
  else redis.call('ZREM', KEYS[3], ARGV[3]) end
end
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
        Ok(format!("{}:account:{fingerprint}:cooldown", self.namespace))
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
            let script = Script::new(READ_SCOPED);
            let commands = scopes
                .iter()
                .map(|scope| {
                    let mut command = redis::cmd("EVALSHA");
                    command
                        .arg(script.get_hash())
                        .arg(1)
                        .arg(self.scoped_key(account.as_str(), scope)?);
                    Ok(command)
                })
                .collect();
            for (scope, value) in scopes
                .iter()
                .zip(self.read_script_batch(&script, commands).await)
            {
                let value = redis::from_redis_value(value?).map_err(|source| {
                    redis_unavailable("decode model cooldown").with_source(source)
                })?;
                if let Some(cooldown) = parse_scoped_cooldown(value, &account, scope)? {
                    if cooldown.quota_probe().is_some() {
                        cooldowns.push(cooldown);
                    } else if let Some(until) = cooldown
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
        }
        Ok(cooldowns)
    }

    pub(crate) async fn pending_model_probes(&self) -> StoreResult<Vec<ProviderScopedCooldown>> {
        let accounts: Vec<String> = redis::cmd("ZRANGEBYSCORE")
            .arg(self.active_model_index_key())
            .arg("+inf")
            .arg("+inf")
            .query_async(&mut self.connection.clone())
            .await
            .map_err(|source| redis_unavailable("list pending model probes").with_source(source))?;
        let mut pending = Vec::new();
        for account in accounts {
            pending.extend(
                self.read_model_cooldowns(&account)
                    .await?
                    .into_iter()
                    .filter(|model| model.quota_probe().is_some()),
            );
        }
        Ok(pending)
    }

    pub(crate) async fn write_model_cooldown(
        &self,
        cooldown: &ProviderScopedCooldown,
        probe: Option<ModelQuotaProbe>,
        expected: Option<uuid::Uuid>,
    ) -> StoreResult<bool> {
        let account = cooldown.account_id().as_str();
        let millis = |time| DateTime::<Utc>::from(time).timestamp_millis();
        let written: i64 = Script::new(WRITE_SCOPED)
            .key(self.scoped_key(account, cooldown.scope())?)
            .key(self.model_index_key(account)?)
            .key(self.active_model_index_key())
            .arg(cooldown.credential_revision().get())
            .arg(millis(cooldown.until()))
            .arg(cooldown.scope().value())
            .arg(cooldown.rate_limited_until().map_or(0, millis))
            .arg(account)
            .arg(probe.map(|p| p.generation.to_string()).unwrap_or_default())
            .arg(probe.map_or(0, |p| millis(p.at)))
            .arg(probe.map_or(0, |p| p.step))
            .arg(expected.map(|id| id.to_string()).unwrap_or_default())
            .invoke_async(&mut self.connection.clone())
            .await
            .map_err(|source| redis_unavailable("write model cooldown").with_source(source))?;
        Ok(written == 1)
    }

    fn scoped_key(
        &self,
        provider_account_id: &str,
        scope: &ProviderCooldownScope,
    ) -> StoreResult<String> {
        let account_fingerprint = resource_fingerprint("credential cooldown", provider_account_id)?;
        let scope_fingerprint = resource_fingerprint("credential cooldown scope", scope.value())?;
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

    /// 保留每条命令的错误，脚本失效时只补发尚未执行的 NOSCRIPT 项
    pub(super) async fn read_script_batch(
        &self,
        script: &Script,
        commands: Vec<StoreResult<redis::Cmd>>,
    ) -> Vec<StoreResult<redis::Value>> {
        let mut pipeline = redis::pipe();
        pipeline.ignore_errors();
        for command in commands.iter().filter_map(|command| command.as_ref().ok()) {
            pipeline.add_command(command.clone());
        }
        let mut connection = self.connection.clone();
        let values = pipeline
            .query_async::<Vec<redis::RedisResult<redis::Value>>>(&mut connection)
            .await;
        let values = match values {
            Ok(values) => {
                let mut retry = redis::pipe();
                retry.ignore_errors();
                let mut retry_indices = Vec::new();
                for (index, (command, value)) in pipeline.cmd_iter().zip(&values).enumerate() {
                    if value.as_ref().is_err_and(|error| {
                        error.kind() == redis::ErrorKind::Server(redis::ServerErrorKind::NoScript)
                    }) {
                        retry.add_command(command.clone());
                        retry_indices.push(index);
                    }
                }
                let mut values = values
                    .into_iter()
                    .map(|value| {
                        value.map_err(|source| {
                            redis_unavailable("read cooldown batch").with_source(source)
                        })
                    })
                    .collect::<Vec<_>>();
                if !retry_indices.is_empty() {
                    let retried = async {
                        script.load_async(&mut connection).await?;
                        retry
                            .query_async::<Vec<redis::RedisResult<redis::Value>>>(&mut connection)
                            .await
                    }
                    .await;
                    match retried {
                        Ok(retried) => {
                            for (index, value) in retry_indices.into_iter().zip(retried) {
                                values[index] = value.map_err(|source| {
                                    redis_unavailable("retry cooldown batch").with_source(source)
                                });
                            }
                        }
                        Err(source) => {
                            let error =
                                redis_unavailable("retry cooldown batch").with_source(source);
                            for index in retry_indices {
                                values[index] = Err(error.clone());
                            }
                        }
                    }
                }
                values
            }
            Err(source) => {
                vec![
                    Err(redis_unavailable("read cooldown batch").with_source(source));
                    pipeline.len()
                ]
            }
        };
        let mut values = values.into_iter();
        commands
            .into_iter()
            .map(|command| {
                command.and_then(|_| {
                    values
                        .next()
                        .unwrap_or_else(|| Err(invalid("missing cooldown batch response")))
                })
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
            let script = READ_ACCOUNT.clone();
            let mut results = Vec::with_capacity(account_ids.len());
            for batch in account_ids.chunks(128) {
                let commands = batch
                    .iter()
                    .map(|account| {
                        let mut command = redis::cmd("EVALSHA");
                        command
                            .arg(script.get_hash())
                            .arg(4)
                            .arg(self.key(account.as_str())?)
                            .arg(self.active_index_key())
                            .arg(self.protection_key(account.as_str())?)
                            .arg(self.protection_index_key())
                            .arg(account.as_str());
                        Ok(command)
                    })
                    .collect();
                let values = self.read_script_batch(&script, commands).await;
                results.extend(batch.iter().zip(values).map(|(account, value)| {
                    let value = value
                        .and_then(|value| {
                            redis::from_redis_value(value).map_err(|source| {
                                redis_unavailable("decode cooldown").with_source(source)
                            })
                        })
                        .and_then(parse_stored_cooldown)
                        .map_err(|source| {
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
                }));
            }
            results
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
            self.write_model_cooldown(&cooldown, cooldown.quota_probe(), None)
                .await
                .map_err(|source| {
                    provider_unavailable("cache scoped credential cooldown").with_source(source)
                })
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
            let value = Script::new(READ_SCOPED)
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

    fn carry_transport_model_quotas<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        previous: CredentialRevision,
        current: CredentialRevision,
    ) -> futures::future::BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            if previous.get().checked_add(1) != Some(current.get()) {
                return Err(provider_invalid("invalid transport revision transition"));
            }
            let account = account_id.as_str();
            let index = self
                .model_index_key(account)
                .map_err(|_| provider_invalid("encode model index"))?;
            let mut connection = self.connection.clone();
            let models: Vec<String> = redis::cmd("ZRANGEBYSCORE")
                .arg(index)
                .arg("+inf")
                .arg("+inf")
                .query_async(&mut connection)
                .await
                .map_err(|e| provider_unavailable("list transport model quotas").with_source(e))?;
            let script = Script::new(CARRY_TRANSPORT_QUOTAS);
            for batch in models.chunks(128) {
                let mut command = script.prepare_invoke();
                command.arg(previous.get()).arg(current.get());
                for model in batch {
                    let id = gateway_core::routing::UpstreamModelId::new(model.clone())
                        .map_err(|_| provider_invalid("invalid cooldown model"))?;
                    let key = self
                        .scoped_key(account, &ProviderCooldownScope::upstream_model(id))
                        .map_err(|_| provider_invalid("encode scoped credential cooldown"))?;
                    command.key(key).arg(Uuid::now_v7().to_string());
                }
                command
                    .invoke_async::<i64>(&mut connection)
                    .await
                    .map_err(|e| {
                        provider_unavailable("carry transport model quotas").with_source(e)
                    })?;
            }
            Ok(())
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
            let script = Script::new(READ_SCOPED);
            let mut results = Vec::with_capacity(account_ids.len());
            for batch in account_ids.chunks(128) {
                let commands = batch
                    .iter()
                    .map(|account| {
                        let mut command = redis::cmd("EVALSHA");
                        command
                            .arg(script.get_hash())
                            .arg(1)
                            .arg(self.scoped_key(account.as_str(), scope)?);
                        Ok(command)
                    })
                    .collect();
                let values = self.read_script_batch(&script, commands).await;
                results.extend(batch.iter().zip(values).map(|(account, value)| {
                    value
                        .and_then(|value| {
                            redis::from_redis_value(value).map_err(|source| {
                                redis_unavailable("decode scoped cooldown").with_source(source)
                            })
                        })
                        .and_then(|value| parse_scoped_cooldown(value, account, scope))
                        .map_err(|source| {
                            provider_unavailable("read scoped credential cooldown")
                                .with_source(source)
                        })
                }));
            }
            results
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
                .key(self.active_model_index_key())
                .arg(through_revision.get())
                .arg(scope.value())
                .arg(account_id.as_str())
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

type ScopedCooldownReply = (i64, String, i64, i64, String, i64, u8);

fn parse_scoped_cooldown(
    (present, revision, until_ms, limited_ms, generation, at_ms, step): ScopedCooldownReply,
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
    let probe = if generation.is_empty() {
        None
    } else {
        Some(ModelQuotaProbe {
            generation: generation
                .parse()
                .map_err(|_| invalid("invalid probe generation"))?,
            at: deadline(at_ms)?,
            step,
        })
    };
    Ok(Some(
        ProviderScopedCooldown::new(
            account.clone(),
            revision,
            scope.clone(),
            deadline(until_ms)?,
        )
        .with_rate_limited_until((limited_ms > 0).then(|| deadline(limited_ms)).transpose()?)
        .with_quota_probe(probe),
    ))
}
