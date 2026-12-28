//! Provider 会话亲和性的可丢失 Redis 映射。

use std::time::Duration;

use gateway_core::account::ProviderAccountId;
use gateway_core::policy::ClientApiKeyId;
use gateway_core::provider_ports::{
    BindingToken, ProviderAccountAdmission, ProviderSessionAffinityBinding,
    ProviderSessionAffinityKey, ProviderSessionAffinityPort, ProviderSessionAlias,
    ProviderSessionClaim, ProviderStoreError, ProviderStoreErrorKind,
};
use gateway_core::provider_ports::{ProviderResourceStore, ResourceUpdate};
use gateway_core::routing::ProviderKind;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};

use crate::StoreResult;

use super::{namespace, resource_fingerprint};

const CURSOR_TTL_MILLIS: u64 = 24 * 60 * 60 * 1000;

// 先比较全部快照再写入；失去首绑或轮询位置的请求不能续期或消耗名额
const ADMIT_ACCOUNT_SCRIPT: &str = r#"
local current = ARGV[2] ~= '' and (redis.call('GET', KEYS[1]) or '') or ''
if ARGV[2] ~= '' and current ~= ARGV[1] and not (ARGV[7] ~= '' and current == ARGV[7]) then return 0 end
if ARGV[4] ~= '' and (redis.call('GET', KEYS[#KEYS]) or '0') ~= ARGV[4] then return 0 end
if ARGV[2] ~= '' then redis.call('PSETEX', KEYS[1], ARGV[3], ARGV[2]) end
if ARGV[4] ~= '' then redis.call('PSETEX', KEYS[#KEYS], ARGV[6], ARGV[5]) end
return 1
"#;

const CLAIM_OR_LOAD_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if current then
  return current
end
redis.call('PSETEX', KEYS[1], tonumber(ARGV[2]), ARGV[1])
return ARGV[1]
"#;

const COMPARE_AND_BIND_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if not current then
  redis.call('PSETEX', KEYS[1], tonumber(ARGV[4]), ARGV[3])
  return ARGV[3]
end
local ok, decoded = pcall(cjson.decode, current)
if (ok and type(decoded) == 'table' and decoded['accountId'] == ARGV[1] and decoded['token'] == ARGV[2])
   or (not ok and current == ARGV[1] and ARGV[2] == 'legacy') then
  redis.call('PSETEX', KEYS[1], tonumber(ARGV[4]), ARGV[3])
  return ARGV[3]
end
return current
"#;

const RENEW_BINDING_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if not current then return 0 end
local ok, decoded = pcall(cjson.decode, current)
if (ok and type(decoded) == 'table' and decoded['accountId'] == ARGV[1] and decoded['token'] == ARGV[2])
   or (not ok and current == ARGV[1] and ARGV[2] == 'legacy') then
  return redis.call('PEXPIRE', KEYS[1], ARGV[3])
end
return 0
"#;

const BIND_ALIAS_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if not current then
  redis.call('PSETEX', KEYS[1], tonumber(ARGV[3]), ARGV[2])
  return 1
end
local ok, stored = pcall(cjson.decode, current)
local candidate_ok, candidate = pcall(cjson.decode, ARGV[2])
if ok and candidate_ok and type(stored) == 'table' and type(candidate) == 'table'
   and stored['sessionKey'] == candidate['sessionKey']
   and (stored['rootSessionKey'] or cjson.null) == (candidate['rootSessionKey'] or cjson.null) then
  redis.call('PEXPIRE', KEYS[1], tonumber(ARGV[3]))
  return 1
end
return 0
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredBinding {
    #[serde(rename = "accountId")]
    account_id: String,
    token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAlias {
    #[serde(rename = "sessionKey")]
    session_key: String,
    #[serde(rename = "followOnly")]
    follow_only: bool,
    #[serde(
        default,
        rename = "rootSessionKey",
        skip_serializing_if = "Option::is_none"
    )]
    root_session_key: Option<String>,
}

#[derive(Clone)]
pub struct RedisProviderSessionAffinityRepository {
    connection: ConnectionManager,
    namespace: String,
}

impl RedisProviderSessionAffinityRepository {
    pub fn new(connection: ConnectionManager, key_namespace: &str) -> StoreResult<Self> {
        Ok(Self {
            connection,
            namespace: namespace(key_namespace)?,
        })
    }

    fn cursor_key(
        &self,
        provider: &ProviderKind,
        client_key: &ClientApiKeyId,
    ) -> Result<String, ProviderStoreError> {
        super::scheduling_cursor_key(&self.namespace, client_key, provider, "session-cursor")
            .map_err(|_| provider_invalid("encode provider round robin cursor key"))
    }

    fn key(
        &self,
        provider_kind: &ProviderKind,
        affinity_key: &ProviderSessionAffinityKey,
    ) -> Result<String, ProviderStoreError> {
        let scope = format!(
            "{}\0{}",
            provider_kind.as_str(),
            affinity_key.expose_to_store()
        );
        let fingerprint = resource_fingerprint("provider session affinity", &scope)
            .map_err(|_| provider_invalid("encode provider session affinity key"))?;
        Ok(format!(
            "{}:scheduler:affinity:{{{fingerprint}}}",
            self.namespace
        ))
    }

    fn alias_key(
        &self,
        provider_kind: &ProviderKind,
        alias: &ProviderSessionAffinityKey,
    ) -> Result<String, ProviderStoreError> {
        let scope = format!("{}\0{}", provider_kind.as_str(), alias.expose_to_store());
        let fingerprint = resource_fingerprint("provider session alias", &scope)
            .map_err(|_| provider_invalid("encode provider session alias key"))?;
        Ok(format!(
            "{}:scheduler:session-alias:{{{fingerprint}}}",
            self.namespace
        ))
    }
}

impl ProviderSessionAffinityPort for RedisProviderSessionAffinityRepository {
    fn resources(&self) -> &dyn ProviderResourceStore {
        self
    }

    fn admit_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: Option<&'a ProviderSessionAffinityBinding>,
        account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<ProviderSessionAffinityBinding>, ProviderStoreError>,
    > {
        Box::pin(async move {
            // 同账号命中仅续期；初次认领及换号生成新版本
            let binding = match expected.filter(|binding| {
                binding.account_id() == account_id && binding.token().expose_to_store() != "legacy"
            }) {
                Some(binding) => binding.clone(),
                None => ProviderSessionAffinityBinding::new(
                    account_id.clone(),
                    BindingToken::generate(),
                ),
            };
            let applied = self
                .admit_account(
                    provider_kind,
                    ProviderAccountAdmission::Session(ProviderSessionClaim {
                        key,
                        expected,
                        binding: &binding,
                        ttl,
                    }),
                )
                .await?;
            Ok(applied.then_some(binding))
        })
    }

    fn round_robin_cursor<'a>(
        &'a self,
        provider: &'a ProviderKind,
        client_key: &'a ClientApiKeyId,
    ) -> futures::future::BoxFuture<'a, Result<u64, ProviderStoreError>> {
        Box::pin(async move {
            let key = self.cursor_key(provider, client_key)?;
            redis::cmd("GET")
                .arg(key)
                .query_async::<Option<u64>>(&mut self.connection.clone())
                .await
                .map(Option::unwrap_or_default)
                .map_err(|source| {
                    provider_unavailable("read round robin cursor").with_source(source)
                })
        })
    }

    fn admit_account<'a>(
        &'a self,
        provider: &'a ProviderKind,
        admission: ProviderAccountAdmission<'a>,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let script = redis::Script::new(ADMIT_ACCOUNT_SCRIPT);
            let mut invocation = script.prepare_invoke();
            if let Some(claim) = admission.session() {
                invocation
                    .key(self.key(provider, claim.key)?)
                    .arg(
                        claim
                            .expected
                            .map(encode_binding)
                            .transpose()?
                            .unwrap_or_default(),
                    )
                    .arg(encode_binding(claim.binding)?)
                    .arg(session_affinity_ttl_millis(claim.ttl)?);
            } else {
                invocation.arg("").arg("").arg(0);
            }
            if let ProviderAccountAdmission::RoundRobin {
                client_key, cursor, ..
            } = admission
            {
                invocation
                    .key(self.cursor_key(provider, client_key)?)
                    .arg(cursor)
                    .arg(cursor.wrapping_add(1))
                    .arg(CURSOR_TTL_MILLIS);
            } else {
                invocation.arg("").arg("").arg(0);
            }
            invocation.arg(
                admission
                    .session()
                    .and_then(|claim| claim.expected)
                    .filter(|binding| binding.token().expose_to_store() == "legacy")
                    .map_or("", |binding| binding.account_id().as_str()),
            );
            invocation
                .invoke_async(&mut self.connection.clone())
                .await
                .map_err(|source| {
                    provider_unavailable("admit provider account").with_source(source)
                })
        })
    }

    fn load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> futures::future::BoxFuture<'a, Result<Option<ProviderAccountId>, ProviderStoreError>> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let value = redis::cmd("GET")
                .arg(self.key(provider_kind, key)?)
                .query_async::<Option<String>>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("load provider session affinity").with_source(error)
                })?;
            value
                .map(decode_binding)
                .transpose()
                .map(|binding| binding.map(|binding| binding.account_id().clone()))
        })
    }

    fn bind<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let mut connection = self.connection.clone();
            let value =
                encode_binding(&ProviderSessionAffinityBinding::legacy(account_id.clone()))?;
            redis::cmd("PSETEX")
                .arg(self.key(provider_kind, key)?)
                .arg(ttl_millis)
                .arg(value)
                .query_async::<()>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("bind provider session affinity").with_source(error)
                })
        })
    }

    fn claim_or_load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        candidate_account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<ProviderAccountId, ProviderStoreError>> {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let mut connection = self.connection.clone();
            let candidate = ProviderSessionAffinityBinding::legacy(candidate_account_id.clone());
            let candidate_value = encode_binding(&candidate)?;
            let effective_binding = redis::Script::new(CLAIM_OR_LOAD_SCRIPT)
                .key(self.key(provider_kind, key)?)
                .arg(candidate_value)
                .arg(ttl_millis)
                .invoke_async::<String>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("claim provider session affinity").with_source(error)
                })?;
            decode_binding(effective_binding).map(|binding| binding.account_id().clone())
        })
    }

    fn compare_and_bind<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected_account_id: &'a ProviderAccountId,
        replacement_account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<ProviderAccountId, ProviderStoreError>> {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let mut connection = self.connection.clone();
            let expected = ProviderSessionAffinityBinding::legacy(expected_account_id.clone());
            let replacement =
                ProviderSessionAffinityBinding::legacy(replacement_account_id.clone());
            let effective_binding = redis::Script::new(COMPARE_AND_BIND_SCRIPT)
                .key(self.key(provider_kind, key)?)
                .arg(expected_account_id.as_str())
                .arg(expected.token().expose_to_store())
                .arg(encode_binding(&replacement)?)
                .arg(ttl_millis)
                .invoke_async::<String>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("compare provider session affinity").with_source(error)
                })?;
            decode_binding(effective_binding).map(|binding| binding.account_id().clone())
        })
    }

    fn load_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<ProviderSessionAffinityBinding>, ProviderStoreError>,
    > {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let value = redis::cmd("GET")
                .arg(self.key(provider_kind, key)?)
                .query_async::<Option<String>>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("load provider session affinity binding")
                        .with_source(error)
                })?;
            value.map(decode_binding).transpose()
        })
    }

    fn load_alias<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        alias: &'a ProviderSessionAffinityKey,
    ) -> futures::future::BoxFuture<'a, Result<Option<ProviderSessionAlias>, ProviderStoreError>>
    {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let value = redis::cmd("GET")
                .arg(self.alias_key(provider_kind, alias)?)
                .query_async::<Option<String>>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("load provider session alias").with_source(error)
                })?;
            value.map(decode_alias).transpose()
        })
    }

    fn bind_alias<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        alias: &'a ProviderSessionAffinityKey,
        session: &'a ProviderSessionAlias,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let value = encode_alias(session)?;
            let mut connection = self.connection.clone();
            redis::Script::new(BIND_ALIAS_SCRIPT)
                .key(self.alias_key(provider_kind, alias)?)
                .arg(value.clone())
                .arg(value)
                .arg(ttl_millis)
                .invoke_async::<i32>(&mut connection)
                .await
                .map(|result| result == 1)
                .map_err(|error| {
                    provider_unavailable("bind provider session alias").with_source(error)
                })
        })
    }

    fn bind_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        binding: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let value = encode_binding(binding)?;
            let mut connection = self.connection.clone();
            redis::cmd("PSETEX")
                .arg(self.key(provider_kind, key)?)
                .arg(ttl_millis)
                .arg(value)
                .query_async::<()>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("bind provider session affinity binding")
                        .with_source(error)
                })
        })
    }

    fn claim_or_load_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        candidate: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<ProviderSessionAffinityBinding, ProviderStoreError>>
    {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let candidate_value = encode_binding(candidate)?;
            let mut connection = self.connection.clone();
            let effective = redis::Script::new(CLAIM_OR_LOAD_SCRIPT)
                .key(self.key(provider_kind, key)?)
                .arg(candidate_value)
                .arg(ttl_millis)
                .invoke_async::<String>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("claim provider session affinity binding")
                        .with_source(error)
                })?;
            decode_binding(effective)
        })
    }

    fn renew_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            redis::Script::new(RENEW_BINDING_SCRIPT)
                .key(self.key(provider_kind, key)?)
                .arg(expected.account_id().as_str())
                .arg(expected.token().expose_to_store())
                .arg(session_affinity_ttl_millis(ttl)?)
                .invoke_async::<bool>(&mut self.connection.clone())
                .await
                .map_err(|error| {
                    provider_unavailable("renew provider session affinity binding")
                        .with_source(error)
                })
        })
    }

    fn compare_and_bind_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: &'a ProviderSessionAffinityBinding,
        replacement: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> futures::future::BoxFuture<'a, Result<ProviderSessionAffinityBinding, ProviderStoreError>>
    {
        Box::pin(async move {
            let ttl_millis = session_affinity_ttl_millis(ttl)?;
            let mut connection = self.connection.clone();
            let effective = redis::Script::new(COMPARE_AND_BIND_SCRIPT)
                .key(self.key(provider_kind, key)?)
                .arg(expected.account_id().as_str())
                .arg(expected.token().expose_to_store())
                .arg(encode_binding(replacement)?)
                .arg(ttl_millis)
                .invoke_async::<String>(&mut connection)
                .await
                .map_err(|error| {
                    provider_unavailable("compare provider session affinity binding")
                        .with_source(error)
                })?;
            decode_binding(effective)
        })
    }

    fn clear<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            redis::cmd("DEL")
                .arg(self.key(provider_kind, key)?)
                .query_async::<u64>(&mut connection)
                .await
                .map(|removed| removed > 0)
                .map_err(|error| {
                    provider_unavailable("clear provider session affinity").with_source(error)
                })
        })
    }
}

fn session_affinity_ttl_millis(ttl: Duration) -> Result<i64, ProviderStoreError> {
    let millis = i64::try_from(ttl.as_millis())
        .map_err(|_| provider_invalid("validate provider session affinity TTL"))?;
    if millis == 0 {
        return Err(provider_invalid("validate provider session affinity TTL"));
    }
    Ok(millis)
}

fn encode_binding(binding: &ProviderSessionAffinityBinding) -> Result<String, ProviderStoreError> {
    serde_json::to_string(&StoredBinding {
        account_id: binding.account_id().as_str().to_owned(),
        token: binding.token().expose_to_store().to_owned(),
    })
    .map_err(|_| provider_invalid("encode provider session affinity binding"))
}

fn decode_binding(value: String) -> Result<ProviderSessionAffinityBinding, ProviderStoreError> {
    if let Ok(stored) = serde_json::from_str::<StoredBinding>(&value) {
        let account_id = ProviderAccountId::new(stored.account_id)
            .map_err(|_| provider_invalid("decode provider session affinity account"))?;
        let token = BindingToken::new(stored.token)?;
        return Ok(ProviderSessionAffinityBinding::new(account_id, token));
    }
    ProviderAccountId::new(value)
        .map(ProviderSessionAffinityBinding::legacy)
        .map_err(|_| provider_invalid("decode provider session affinity"))
}

fn encode_alias(alias: &ProviderSessionAlias) -> Result<String, ProviderStoreError> {
    serde_json::to_string(&StoredAlias {
        session_key: alias.session_key().expose_to_store().to_owned(),
        follow_only: alias.follow_only(),
        root_session_key: alias
            .root_session_key()
            .map(|key| key.expose_to_store().to_owned()),
    })
    .map_err(|_| provider_invalid("encode provider session alias"))
}

fn decode_alias(value: String) -> Result<ProviderSessionAlias, ProviderStoreError> {
    let stored = serde_json::from_str::<StoredAlias>(&value)
        .map_err(|_| provider_invalid("decode provider session alias"))?;
    let session_key = ProviderSessionAffinityKey::try_new(stored.session_key)?;
    Ok(
        ProviderSessionAlias::new(session_key, stored.follow_only).with_root_session_key(
            stored
                .root_session_key
                .map(ProviderSessionAffinityKey::try_new)
                .transpose()?,
        ),
    )
}

fn provider_unavailable(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::Unavailable, operation)
}

fn provider_invalid(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::InvalidData, operation)
}

// 归属与短租约使用同一 Redis 哈希标签，以便在同一脚本内原子更新
// 比较完整版本快照，避免旧请求改写重建后的归属
const UPDATE_RESOURCE: &str = r#"
local op, expected, value, ttl, lease = unpack(ARGV)
local current = redis.call('GET', KEYS[1])
if op == 'create' then
    if current then return 0 end
    redis.call('PSETEX', KEYS[1], ttl, value)
    redis.call('DEL', KEYS[2])
    return 1
end
if not current or current ~= expected then return 0 end
if op == 'remove' then
    redis.call('DEL', KEYS[1], KEYS[2])
    return 1
elseif op == 'replace' then
    redis.call('SET', KEYS[1], value, 'KEEPTTL')
    return 1
elseif op == 'replace_with_ttl' then
    redis.call('PSETEX', KEYS[1], ttl, value)
    return 1
elseif op == 'claim' then
    if not redis.call('SET', KEYS[2], value, 'NX', 'PX', lease) then return 0 end
elseif op == 'renew' or op == 'release' then
    if redis.call('GET', KEYS[2]) ~= value then return 0 end
    if op == 'renew' then redis.call('PEXPIRE', KEYS[2], lease)
    else redis.call('DEL', KEYS[2]) end
end
return redis.call('PEXPIRE', KEYS[1], ttl)
"#;

impl ProviderResourceStore for RedisProviderSessionAffinityRepository {
    fn load_resource<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> futures::future::BoxFuture<'a, Result<Option<Vec<u8>>, ProviderStoreError>> {
        Box::pin(async move {
            redis::cmd("GET")
                .arg(format!("{}:resource", self.key(provider, key)?))
                .query_async(&mut self.connection.clone())
                .await
                .map_err(|e| provider_unavailable("load provider resource").with_source(e))
        })
    }

    fn update_resource<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        update: ResourceUpdate<'a>,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let key = format!("{}:resource", self.key(provider, key)?);
            let empty: &[u8] = &[];
            let (op, expected, value, ttl, lease) = match update {
                ResourceUpdate::Create { value, ttl } => ("create", empty, value, Some(ttl), None),
                ResourceUpdate::Touch { expected, ttl } => {
                    ("touch", expected, empty, Some(ttl), None)
                }
                ResourceUpdate::Replace { expected, value } => {
                    ("replace", expected, value, None, None)
                }
                ResourceUpdate::ReplaceWithTtl {
                    expected,
                    value,
                    ttl,
                } => ("replace_with_ttl", expected, value, Some(ttl), None),
                ResourceUpdate::Remove { expected } => ("remove", expected, empty, None, None),
                ResourceUpdate::Claim {
                    expected,
                    token,
                    lease,
                    ttl,
                } => ("claim", expected, token.as_bytes(), Some(ttl), Some(lease)),
                ResourceUpdate::Renew {
                    expected,
                    token,
                    lease,
                    ttl,
                } => ("renew", expected, token.as_bytes(), Some(ttl), Some(lease)),
                ResourceUpdate::Release {
                    expected,
                    token,
                    ttl,
                } => ("release", expected, token.as_bytes(), Some(ttl), None),
            };
            redis::Script::new(UPDATE_RESOURCE)
                .key(&key)
                .key(format!("{key}:lease"))
                .arg(op)
                .arg(expected)
                .arg(value)
                .arg(
                    ttl.map(session_affinity_ttl_millis)
                        .transpose()?
                        .unwrap_or_default(),
                )
                .arg(
                    lease
                        .map(session_affinity_ttl_millis)
                        .transpose()?
                        .unwrap_or_default(),
                )
                .invoke_async(&mut self.connection.clone())
                .await
                .map_err(|e| provider_unavailable("update provider resource").with_source(e))
        })
    }
}
