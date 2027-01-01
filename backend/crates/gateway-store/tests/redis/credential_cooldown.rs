use std::time::{Duration as StdDuration, SystemTime};

use chrono::{DateTime, Duration, Utc};
use gateway_core::{
    account::{CredentialRevision, ProviderAccountId},
    provider_ports::{ProviderCooldownPort, ProviderCooldownScope, ProviderScopedCooldown},
};
use gateway_store::{
    Revision,
    redis::{CredentialCooldown, CredentialCooldownRepository, RedisCredentialCooldownRepository},
};
use redis::aio::ConnectionManager;
use uuid::Uuid;

#[test]
fn credential_cooldown_is_revision_fenced() {
    let cooldown = CredentialCooldown {
        provider_account_id: "account-1".to_owned(),
        credential_revision: Revision::new(2).expect("positive revision"),
        cooldown_until: Utc::now() + Duration::seconds(30),
    };
    assert_eq!(cooldown.credential_revision.get(), 2);
}

#[tokio::test]
async fn excel_quota_recovery_cannot_clear_newer_cooldown_or_model_scope() {
    let Some((repository, _, _)) = repository().await else {
        return;
    };
    let id = ProviderAccountId::new("acct_excel_recovery").unwrap();
    let current = cooldown(id.as_str(), 2, 30);
    repository
        .cache_credential_cooldown(&current)
        .await
        .unwrap();
    let observed = ProviderCooldownPort::read(&repository, &id)
        .await
        .unwrap()
        .unwrap();
    let newer = cooldown(id.as_str(), 2, 60);
    repository.cache_credential_cooldown(&newer).await.unwrap();
    assert!(!repository.clear_if_observed(&observed).await.unwrap());
    let updated = ProviderCooldownPort::read(&repository, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(DateTime::<Utc>::from(updated.until()), newer.cooldown_until);
    let scope = ProviderCooldownScope::UpstreamModel(
        gateway_core::routing::UpstreamModelId::new("fixture-model").unwrap(),
    );
    repository
        .put_scoped_if_later(ProviderScopedCooldown::new(
            id.clone(),
            CredentialRevision::new(2).unwrap(),
            scope.clone(),
            SystemTime::now() + StdDuration::from_secs(60),
        ))
        .await
        .unwrap();
    assert!(repository.clear_if_observed(&updated).await.unwrap());
    assert!(
        ProviderCooldownPort::read(&repository, &id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(repository.read_scoped(&id, &scope).await.unwrap().is_some());
}

#[tokio::test]
async fn excel_quota_recovery_fences_equal_shorter_and_recreated_cooldowns() {
    let Some((repository, _, _)) = repository().await else {
        return;
    };
    let id = ProviderAccountId::new("acct_excel_recovery_generation").unwrap();
    let initial = cooldown(id.as_str(), 2, 120);
    repository
        .cache_credential_cooldown(&initial)
        .await
        .unwrap();
    for seconds in [0, -30] {
        let observed = ProviderCooldownPort::read(&repository, &id)
            .await
            .unwrap()
            .unwrap();
        let repeated = CredentialCooldown {
            cooldown_until: initial.cooldown_until + Duration::seconds(seconds),
            ..initial.clone()
        };
        assert!(
            !repository
                .cache_credential_cooldown(&repeated)
                .await
                .unwrap()
        );
        assert!(!repository.clear_if_observed(&observed).await.unwrap());
        let updated = ProviderCooldownPort::read(&repository, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.until(), observed.until());
        assert_ne!(updated.observation_token(), observed.observation_token());
    }

    let observed = ProviderCooldownPort::read(&repository, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(repository.clear_if_observed(&observed).await.unwrap());
    repository
        .cache_credential_cooldown(&initial)
        .await
        .unwrap();
    assert!(!repository.clear_if_observed(&observed).await.unwrap());
    let recreated = ProviderCooldownPort::read(&repository, &id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(recreated.observation_token(), observed.observation_token());

    let stale = cooldown(id.as_str(), 1, 240);
    assert!(!repository.cache_credential_cooldown(&stale).await.unwrap());
    let expired = cooldown(id.as_str(), 2, -1);
    assert!(
        !repository
            .cache_credential_cooldown(&expired)
            .await
            .unwrap()
    );
    assert!(repository.clear_if_observed(&recreated).await.unwrap());
}

#[tokio::test]
async fn excel_quota_recovery_does_not_clear_legacy_cooldown_without_generation() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let id = ProviderAccountId::new("acct_excel_recovery_legacy").unwrap();
    repository
        .cache_credential_cooldown(&cooldown(id.as_str(), 2, 120))
        .await
        .unwrap();
    let key = namespace_keys(&mut connection, &namespace)
        .await
        .into_iter()
        .find(|key| key.ends_with(":cooldown"))
        .unwrap();
    redis::cmd("HDEL")
        .arg(key)
        .arg("observation_token")
        .query_async::<i64>(&mut connection)
        .await
        .unwrap();
    let observed = ProviderCooldownPort::read(&repository, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(observed.observation_token().is_none());
    assert!(!repository.clear_if_observed(&observed).await.unwrap());
    assert!(
        ProviderCooldownPort::read(&repository, &id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn credential_cooldown_round_trips_and_indexes_active_account_without_raw_id_in_keys() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let cooldown = cooldown("acct_cooldown_round_trip", 1, 30);

    assert!(
        repository
            .cache_credential_cooldown(&cooldown)
            .await
            .expect("cache cooldown")
    );
    assert_eq!(
        repository
            .read_credential_cooldown(&cooldown.provider_account_id)
            .await
            .expect("read cooldown"),
        Some(cooldown.clone())
    );
    let mut keys = namespace_keys(&mut connection, &namespace).await;
    keys.sort();
    assert_eq!(keys.len(), 2);
    assert!(
        keys.iter()
            .all(|key| !key.contains(&cooldown.provider_account_id))
    );

    let index_key = keys
        .iter()
        .find(|key| key.ends_with(":account:active-cooldowns"))
        .expect("active cooldown index key");
    let indexed_accounts: Vec<String> = redis::cmd("ZRANGE")
        .arg(index_key)
        .arg(0)
        .arg(-1)
        .query_async(&mut connection)
        .await
        .expect("read active cooldown index");
    assert_eq!(indexed_accounts, [cooldown.provider_account_id]);
}

#[tokio::test]
async fn credential_cooldown_rejects_older_revision_and_fences_invalidation() {
    let Some((repository, _connection, _namespace)) = repository().await else {
        return;
    };
    let current = cooldown("acct_cooldown_revision", 2, 30);
    let stale = cooldown("acct_cooldown_revision", 1, 60);
    repository
        .cache_credential_cooldown(&current)
        .await
        .expect("cache current cooldown");

    assert!(
        !repository
            .cache_credential_cooldown(&stale)
            .await
            .expect("reject stale cooldown")
    );
    assert!(
        !repository
            .invalidate_credential_cooldown(
                &current.provider_account_id,
                Revision::new(1).expect("positive revision"),
            )
            .await
            .expect("fence stale invalidation")
    );
    assert!(
        repository
            .invalidate_credential_cooldown(
                &current.provider_account_id,
                current.credential_revision,
            )
            .await
            .expect("invalidate current cooldown")
    );
    assert_eq!(
        repository
            .read_credential_cooldown(&current.provider_account_id)
            .await
            .expect("read invalidated cooldown"),
        None
    );
}

#[tokio::test]
async fn credential_cooldown_same_revision_only_extends_deadline() {
    let Some((repository, _connection, _namespace)) = repository().await else {
        return;
    };
    let initial = cooldown("acct_cooldown_extend", 3, 30);
    let shorter = CredentialCooldown {
        cooldown_until: initial.cooldown_until - Duration::seconds(5),
        ..initial.clone()
    };
    let longer = CredentialCooldown {
        cooldown_until: initial.cooldown_until + Duration::seconds(5),
        ..initial.clone()
    };
    repository
        .cache_credential_cooldown(&initial)
        .await
        .expect("cache initial cooldown");

    assert!(
        !repository
            .cache_credential_cooldown(&shorter)
            .await
            .expect("reject shorter cooldown")
    );
    assert!(
        repository
            .cache_credential_cooldown(&longer)
            .await
            .expect("extend cooldown")
    );
    assert_eq!(
        repository
            .read_credential_cooldown(&initial.provider_account_id)
            .await
            .expect("read extended cooldown"),
        Some(longer)
    );
}

#[tokio::test]
async fn credential_cooldown_read_removes_expired_grace_key() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let (seconds, microseconds): (i64, i64) = redis::cmd("TIME")
        .query_async(&mut connection)
        .await
        .expect("read Redis time");
    let now_ms = seconds * 1_000 + microseconds / 1_000;
    let cooldown = CredentialCooldown {
        provider_account_id: "acct_cooldown_expiry".to_owned(),
        credential_revision: Revision::new(1).expect("positive revision"),
        cooldown_until: DateTime::from_timestamp_millis(now_ms + 30_000).unwrap(),
    };
    assert!(
        repository
            .cache_credential_cooldown(&cooldown)
            .await
            .expect("cache cooldown")
    );
    let keys = namespace_keys(&mut connection, &namespace).await;
    let cooldown_key = keys
        .iter()
        .find(|key| key.ends_with(":cooldown"))
        .expect("cooldown grace key");
    let index_key = keys
        .iter()
        .find(|key| key.ends_with(":account:active-cooldowns"))
        .expect("active cooldown index");
    // 把逻辑期限设为已过期并保留实体 TTL，确保由读取路径清理 grace key
    let (new_fields, new_members, ttl): (i64, i64, i64) = redis::pipe()
        .atomic()
        .cmd("HSET")
        .arg(cooldown_key)
        .arg("until_ms")
        .arg(now_ms - 1)
        .cmd("ZADD")
        .arg(index_key)
        .arg(now_ms - 1)
        .arg(&cooldown.provider_account_id)
        .cmd("PTTL")
        .arg(cooldown_key)
        .query_async(&mut connection)
        .await
        .expect("expire existing cooldown within its grace TTL");
    assert_eq!(new_fields, 0, "expiry field already exists");
    assert_eq!(new_members, 0, "account is already indexed");
    assert!(ttl > 0, "expired cooldown still has a grace key");

    assert_eq!(
        repository
            .read_credential_cooldown(&cooldown.provider_account_id)
            .await
            .expect("read expired cooldown"),
        None
    );
    assert!(namespace_keys(&mut connection, &namespace).await.is_empty());
}

#[tokio::test]
async fn scoped_cooldown_isolated_by_model_and_revision_fenced() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let account_id = ProviderAccountId::new("acct_scoped_cooldown").expect("valid account ID");
    let revision = CredentialRevision::new(2).expect("positive revision");
    let model_a = ProviderCooldownScope::upstream_model(
        gateway_core::routing::UpstreamModelId::new("grok-4.5").expect("model"),
    );
    let model_b = ProviderCooldownScope::upstream_model(
        gateway_core::routing::UpstreamModelId::new("grok-4.6").expect("model"),
    );
    let until_a: SystemTime = millisecond_precision(Utc::now() + Duration::seconds(30)).into();
    let until_b: SystemTime = millisecond_precision(Utc::now() + Duration::seconds(60)).into();

    assert!(
        repository
            .put_scoped_if_later(ProviderScopedCooldown::new(
                account_id.clone(),
                revision,
                model_a.clone(),
                until_a,
            ))
            .await
            .expect("cache model A cooldown")
    );
    assert!(
        !repository
            .put_scoped_if_later(ProviderScopedCooldown::new(
                account_id.clone(),
                CredentialRevision::new(1).expect("stale revision"),
                model_a.clone(),
                until_b,
            ))
            .await
            .expect("reject stale model A cooldown")
    );
    assert!(
        repository
            .put_scoped_if_later(ProviderScopedCooldown::new(
                account_id.clone(),
                revision,
                model_b.clone(),
                until_b,
            ))
            .await
            .expect("cache model B cooldown")
    );
    assert_eq!(
        repository
            .read_scoped(&account_id, &model_a)
            .await
            .expect("read model A cooldown")
            .expect("model A cooldown")
            .until(),
        until_a
    );
    assert_eq!(
        repository
            .read_scoped(&account_id, &model_b)
            .await
            .expect("read model B cooldown")
            .expect("model B cooldown")
            .until(),
        until_b
    );
    assert!(
        !repository
            .clear_scoped(
                &account_id,
                &model_a,
                CredentialRevision::new(1).expect("stale revision"),
            )
            .await
            .expect("fence stale model A invalidation")
    );
    assert!(
        repository
            .clear_scoped(&account_id, &model_a, revision)
            .await
            .expect("clear model A cooldown")
    );
    assert!(
        repository
            .read_scoped(&account_id, &model_a)
            .await
            .expect("read cleared model A cooldown")
            .is_none()
    );
    assert!(
        repository
            .read_scoped(&account_id, &model_b)
            .await
            .expect("read retained model B cooldown")
            .is_some()
    );
    let keys = namespace_keys(&mut connection, &namespace).await;
    assert_eq!(
        keys.iter()
            .filter(|key| key.contains(":cooldown:model:"))
            .count(),
        1
    );
    assert!(!keys[0].contains(account_id.as_str()));
    assert!(!keys[0].contains(model_b.value()));
}

fn cooldown(account_id: &str, revision: u64, seconds: i64) -> CredentialCooldown {
    CredentialCooldown {
        provider_account_id: account_id.to_owned(),
        credential_revision: Revision::new(revision).expect("positive revision"),
        cooldown_until: millisecond_precision(Utc::now() + Duration::seconds(seconds)),
    }
}

#[tokio::test]
async fn cooldown_batch_preserves_order_partial_errors_and_observation_tokens() {
    let Some((repository, mut connection, namespace, mut proxy)) = batch_repository().await else {
        return;
    };
    let mut accounts = (0..131)
        .map(|index| ProviderAccountId::new(format!("acct_batch_{index}")).unwrap())
        .collect::<Vec<_>>();
    accounts.push(accounts[130].clone());
    repository
        .cache_credential_cooldown(&cooldown(accounts[1].as_str(), 1, 60))
        .await
        .unwrap();
    let bad_type_key = namespace_keys(&mut connection, &namespace)
        .await
        .into_iter()
        .find(|key| key.ends_with(":cooldown"))
        .unwrap();
    redis::cmd("SET")
        .arg(&bad_type_key)
        .arg("invalid")
        .query_async::<()>(&mut connection)
        .await
        .unwrap();
    repository
        .cache_credential_cooldown(&cooldown(accounts[2].as_str(), 2, 60))
        .await
        .unwrap();
    let bad_value_key = namespace_keys(&mut connection, &namespace)
        .await
        .into_iter()
        .find(|key| key.ends_with(":cooldown") && key != &bad_type_key)
        .unwrap();
    redis::cmd("HSET")
        .arg(bad_value_key)
        .arg("revision")
        .arg("unknown")
        .query_async::<i64>(&mut connection)
        .await
        .unwrap();
    repository
        .cache_credential_cooldown(&cooldown(accounts[3].as_str(), 3, 60))
        .await
        .unwrap();
    repository
        .cache_credential_cooldown(&cooldown(accounts[130].as_str(), 4, 60))
        .await
        .unwrap();

    proxy.inject_script_miss();
    assert!(repository.read_many(&[]).await.is_empty());
    let results = repository.read_many(&accounts).await;
    assert_eq!(results.len(), accounts.len());
    assert!(
        results[3]
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .observation_token()
            .is_some()
    );
    assert!(results[130].as_ref().unwrap().is_some());
    for (index, (account, result)) in accounts.iter().zip(results).enumerate() {
        if matches!(index, 1 | 2) {
            assert!(result.is_err(), "{index}");
        } else {
            assert_eq!(
                result.unwrap(),
                repository.read(account).await.unwrap(),
                "{index}"
            );
        }
    }
    proxy.verify_script_miss().await;
    proxy.finish().await;
}

#[tokio::test]
async fn cooldown_batches_keep_valid_freezes_when_another_batch_cannot_repair_its_index() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let mut accounts = (0..512)
        .map(|i| ProviderAccountId::new(format!("acct_group_{i}")).unwrap())
        .collect::<Vec<_>>();
    accounts.push(accounts[128].clone());
    let account = accounts[128].as_str();
    let policy = protection_policy();
    repository
        .publish_protection_policy(
            &policy,
            gateway_core::routing::ConfigRevision::new(5).unwrap(),
        )
        .await
        .unwrap();
    let guard = protection_guard(&repository, &accounts[128], 2, &policy, 5).await;
    for triggered in [false, true] {
        assert_eq!(
            repository
                .record_protection_failure(&guard, &policy, &protection_matches())
                .await
                .unwrap(),
            triggered
        );
    }
    // NewCPR keeps the freeze and quota cooldown in independent records.
    repository
        .cache_credential_cooldown(&cooldown(account, 2, 60))
        .await
        .unwrap();
    let expected = repository.read(&accounts[128]).await.unwrap().unwrap();
    redis::cmd("SET")
        .arg(format!("{namespace}:account:active-cooldowns"))
        .arg("invalid")
        .query_async::<()>(&mut connection)
        .await
        .unwrap();
    let results = repository.read_many(&accounts).await;
    assert_eq!(results.len(), accounts.len());
    let revision = CredentialRevision::new(2).unwrap();
    let protected = repository
        .read_protection_many(&[(accounts[128].clone(), revision)])
        .await;
    assert!(
        protected[0]
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .requires_probe
    );
    for (index, result) in results.into_iter().enumerate() {
        if matches!(index, 128 | 512) {
            assert_eq!(result.unwrap().as_ref(), Some(&expected));
        } else {
            assert!(result.is_err(), "{index}");
        }
    }
}

#[tokio::test]
async fn scoped_cooldown_batch_preserves_model_revision_and_partial_errors() {
    let Some((repository, mut connection, namespace, mut proxy)) = batch_repository().await else {
        return;
    };
    let mut accounts = (0..130)
        .map(|index| ProviderAccountId::new(format!("acct_scoped_batch_{index}")).unwrap())
        .collect::<Vec<_>>();
    accounts.push(accounts[129].clone());
    let scope = ProviderCooldownScope::upstream_model(
        gateway_core::routing::UpstreamModelId::new("gpt-test").unwrap(),
    );
    let other_scope = ProviderCooldownScope::upstream_model(
        gateway_core::routing::UpstreamModelId::new("gpt-other").unwrap(),
    );
    let revision = CredentialRevision::new(3).unwrap();
    let until = millisecond_precision(Utc::now() + Duration::seconds(60)).into();
    repository
        .put_scoped_if_later(ProviderScopedCooldown::new(
            accounts[1].clone(),
            revision,
            scope.clone(),
            until,
        ))
        .await
        .unwrap();
    let bad_key = namespace_keys(&mut connection, &namespace)
        .await
        .pop()
        .unwrap();
    redis::cmd("SET")
        .arg(bad_key)
        .arg("invalid")
        .query_async::<()>(&mut connection)
        .await
        .unwrap();
    for (account, model) in [(&accounts[2], &other_scope), (&accounts[129], &scope)] {
        repository
            .put_scoped_if_later(ProviderScopedCooldown::new(
                account.clone(),
                revision,
                model.clone(),
                until,
            ))
            .await
            .unwrap();
    }

    proxy.inject_script_miss();
    assert!(repository.read_scoped_many(&[], &scope).await.is_empty());
    let results = repository.read_scoped_many(&accounts, &scope).await;
    assert_eq!(results.len(), accounts.len());
    assert!(results[2].as_ref().unwrap().is_none());
    assert_eq!(
        results[129]
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .credential_revision(),
        revision
    );
    for (index, (account, result)) in accounts.iter().zip(results).enumerate() {
        if index == 1 {
            assert!(result.is_err());
        } else {
            assert_eq!(
                result.unwrap(),
                repository.read_scoped(account, &scope).await.unwrap(),
                "{index}"
            );
        }
    }
    proxy.verify_script_miss().await;
    proxy.finish().await;
}

fn millisecond_precision(value: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(value.timestamp_millis()).expect("valid timestamp")
}

async fn repository() -> Option<(RedisCredentialCooldownRepository, ConnectionManager, String)> {
    let redis_url = crate::support::test_env("CPR_TEST_REDIS_URL")?;
    let client = redis::Client::open(redis_url).expect("valid CPR_TEST_REDIS_URL");
    let connection = client
        .get_connection_manager()
        .await
        .expect("connect test Redis");
    let namespace = format!("gateway-store-cooldown-test-{}", Uuid::new_v4());
    let repository = RedisCredentialCooldownRepository::new(connection.clone(), &namespace)
        .expect("valid cooldown namespace");
    Some((repository, connection, namespace))
}

// A connection-local NOSCRIPT exercises recovery without flushing scripts used
// by parallel tests (including the separate named-user ACL pass).
async fn batch_repository() -> Option<(
    RedisCredentialCooldownRepository,
    ConnectionManager,
    String,
    super::capacity_wait::FaultProxy,
)> {
    use super::capacity_wait::{Fault, FaultProxy, ScriptTarget};
    crate::support::test_env("CPR_TEST_REDIS_URL")?;
    let proxy = FaultProxy::start(Fault::NoScript, ScriptTarget::Any).await;
    let connection = proxy.connection().await;
    let namespace = format!("gateway-store-cooldown-test-{}", Uuid::new_v4());
    let repository = RedisCredentialCooldownRepository::new(connection.clone(), &namespace)
        .expect("valid cooldown namespace");
    Some((repository, connection, namespace, proxy))
}

async fn namespace_keys(connection: &mut ConnectionManager, namespace: &str) -> Vec<String> {
    redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async(connection)
        .await
        .expect("list isolated cooldown keys")
}

fn protection_policy() -> gateway_core::account::AccountErrorProtection {
    use gateway_core::account::*;
    AccountErrorProtection {
        enabled: true,
        threshold: 2,
        duration_seconds: 300,
        rules: vec![AccountErrorRule {
            id: "busy".into(),
            name: "Busy upstream".into(),
            conditions: vec![AccountErrorCondition {
                field: AccountErrorField::Code,
                operator: AccountErrorOperator::Equals,
                values: vec![Some("busy".into())],
                ignore_case: false,
            }],
        }],
        ..Default::default()
    }
}

async fn protection_guard(
    repository: &RedisCredentialCooldownRepository,
    account: &ProviderAccountId,
    revision: u64,
    policy: &gateway_core::account::AccountErrorProtection,
    config: u64,
) -> gateway_core::provider_ports::AccountProtectionGuard {
    repository
        .begin_protection(
            account,
            CredentialRevision::new(revision).unwrap(),
            &policy.fingerprint(),
            gateway_core::routing::ConfigRevision::new(config).unwrap(),
        )
        .await
        .unwrap()
        .unwrap()
}

fn protection_runtime(
    repository: RedisCredentialCooldownRepository,
    connection: ConnectionManager,
    namespace: &str,
) -> gateway_store::redis::RedisAdminAccountRuntimeStore {
    use gateway_store::redis::*;
    RedisAdminAccountRuntimeStore::new(
        repository,
        RedisCredentialLeaseRepository::new(connection.clone(), namespace).unwrap(),
        RedisClientAdmissionRepository::new(connection, namespace).unwrap(),
    )
}

fn protection_matches() -> Vec<gateway_core::account::AccountProtectionMatch> {
    vec![gateway_core::account::AccountProtectionMatch {
        id: "busy".into(),
        name: "Busy upstream".into(),
    }]
}

#[tokio::test]
async fn local_count_between_failures_preserves_the_protection_threshold() {
    use futures::{StreamExt, stream};
    use gateway_core::{
        engine::provider::{ProviderCallMetadata, ProviderStream},
        event::{GatewayEvent, ProviderEvent, ResponseMeta},
        routing::{ConfigRevision, ProviderKind, UpstreamModelId},
        upstream::UpstreamTransport,
    };
    use std::sync::Arc;

    let Some((repository, _, _)) = repository().await else {
        return;
    };
    let repository = Arc::new(repository);
    let policy = protection_policy();
    repository
        .publish_protection_policy(&policy, ConfigRevision::new(5).unwrap())
        .await
        .unwrap();
    for (transport, local) in [("http_sse", false), ("local_tokenizer", true)] {
        let account = ProviderAccountId::new(format!("acct_{transport}")).unwrap();
        let guard = protection_guard(&repository, &account, 1, &policy, 5).await;
        assert!(
            !repository
                .record_protection_failure(&guard, &policy, &protection_matches())
                .await
                .unwrap()
        );
        let metadata = ProviderCallMetadata::new(
            ProviderKind::new("openai").unwrap(),
            UpstreamModelId::new("fixture").unwrap(),
            account.clone(),
            UpstreamTransport::new(transport).unwrap(),
        )
        .with_credential_revision(CredentialRevision::new(1).unwrap());
        let meta = ResponseMeta::new("test", "fixture");
        let events = stream::iter([
            Ok(ProviderEvent::canonical(GatewayEvent::Started(
                meta.clone(),
            ))),
            Ok(ProviderEvent::canonical(GatewayEvent::Completed(meta))),
        ]);
        let stream = if local {
            ProviderStream::local(metadata, events, ())
        } else {
            ProviderStream::new(metadata, events, ())
        };
        let mut stream = stream
            .with_account_error_protection(repository.clone(), Arc::new(policy.compile()), 5)
            .await;
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        let guard = protection_guard(&repository, &account, 1, &policy, 5).await;
        let frozen = repository
            .record_protection_failure(&guard, &policy, &protection_matches())
            .await
            .unwrap();
        assert_eq!(frozen, local, "{transport}");
    }
}

#[tokio::test]
async fn protection_survives_unrelated_policy_publish_and_recovery_preserves_quota_cooldown() {
    use gateway_admin::ports::store::AccountRuntimeStore;
    let Some((repository, connection, namespace)) = repository().await else {
        return;
    };
    let runtime = protection_runtime(repository.clone(), connection, &namespace);
    let account = ProviderAccountId::new("acct_protected_account").unwrap();
    let revision = CredentialRevision::new(1).unwrap();
    let policy = protection_policy();
    let config = gateway_core::routing::ConfigRevision::new(5).unwrap();
    repository
        .publish_protection_policy(&policy, config)
        .await
        .unwrap();
    let guard = protection_guard(&repository, &account, 1, &policy, 5).await;
    assert!(
        !repository
            .record_protection_failure(&guard, &policy, &protection_matches())
            .await
            .unwrap()
    );
    repository
        .publish_protection_policy(
            &policy,
            gateway_core::routing::ConfigRevision::new(6).unwrap(),
        )
        .await
        .unwrap();
    let next = protection_guard(&repository, &account, 1, &policy, 5).await;
    assert_eq!(guard.policy_generation, next.policy_generation);
    assert!(
        repository
            .record_protection_failure(&next, &policy, &protection_matches())
            .await
            .unwrap()
    );
    let frozen = repository
        .read_protection(&account, revision)
        .await
        .unwrap()
        .unwrap();
    assert!(frozen.requires_probe);
    assert!(!repository.record_protection_success(&guard).await.unwrap());
    repository
        .cache_credential_cooldown(&cooldown(account.as_str(), 1, 3600))
        .await
        .unwrap();
    assert!(runtime.finish_protection(&frozen, None).await.unwrap());
    assert!(
        repository
            .read_protection(&account, revision)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        ProviderCooldownPort::read(&repository, &account)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !repository
            .record_protection_failure(&guard, &policy, &protection_matches())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn protection_credential_change_and_manual_clear_reject_late_feedback() {
    use gateway_admin::ports::store::AccountRuntimeStore;
    let Some((repository, connection, namespace)) = repository().await else {
        return;
    };
    let runtime = protection_runtime(repository.clone(), connection, &namespace);
    let policy = protection_policy();
    let account = ProviderAccountId::new("acct_protected_relogin").unwrap();
    repository
        .publish_protection_policy(
            &policy,
            gateway_core::routing::ConfigRevision::new(1).unwrap(),
        )
        .await
        .unwrap();
    let old = protection_guard(&repository, &account, 1, &policy, 1).await;
    assert!(
        repository
            .advance_protection_revision(&account, CredentialRevision::new(2).unwrap())
            .await
            .unwrap()
    );
    assert!(
        !repository
            .record_protection_failure(&old, &policy, &protection_matches())
            .await
            .unwrap()
    );
    assert!(
        repository
            .begin_protection(
                &account,
                CredentialRevision::new(1).unwrap(),
                &policy.fingerprint(),
                gateway_core::routing::ConfigRevision::new(1).unwrap()
            )
            .await
            .unwrap()
            .is_none()
    );
    let current = protection_guard(&repository, &account, 2, &policy, 1).await;
    runtime
        .clear_protection(
            account.as_str(),
            gateway_admin::model::Revision::new(2).unwrap(),
        )
        .await
        .unwrap();
    assert!(
        !repository
            .record_protection_failure(&current, &policy, &protection_matches())
            .await
            .unwrap()
    );
    assert!(
        repository
            .read_protection(&account, CredentialRevision::new(2).unwrap())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn protection_due_probe_remains_blocked_and_old_recovery_cannot_clear_postponed_generation() {
    use gateway_admin::ports::store::AccountRuntimeStore;
    let Some((repository, connection, namespace)) = repository().await else {
        return;
    };
    let runtime = protection_runtime(repository.clone(), connection.clone(), &namespace);
    let account = ProviderAccountId::new("acct_protected_probe").unwrap();
    let policy = protection_policy();
    repository
        .publish_protection_policy(
            &policy,
            gateway_core::routing::ConfigRevision::new(1).unwrap(),
        )
        .await
        .unwrap();
    let guard = protection_guard(&repository, &account, 1, &policy, 1).await;
    for _ in 0..2 {
        repository
            .record_protection_failure(&guard, &policy, &protection_matches())
            .await
            .unwrap();
    }
    let mut conn = connection;
    let key = namespace_keys(&mut conn, &namespace)
        .await
        .into_iter()
        .find(|key| key.ends_with(":error-protection"))
        .unwrap();
    let _: () = redis::cmd("HSET")
        .arg(&key)
        .arg("until_ms")
        .arg(Utc::now().timestamp_millis() - 1000)
        .query_async(&mut conn)
        .await
        .unwrap();
    let _: () = redis::cmd("ZADD")
        .arg(format!("{namespace}:account:active-protections"))
        .arg(0)
        .arg(account.as_str())
        .query_async(&mut conn)
        .await
        .unwrap();
    let state = repository
        .read_protection(&account, CredentialRevision::new(1).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(state.scheduling_until(SystemTime::now()) > SystemTime::now());
    let _: () = redis::cmd("ZADD")
        .arg(format!("{namespace}:account:active-protections"))
        .arg(-1)
        .arg("acct_removed")
        .query_async(&mut conn)
        .await
        .unwrap();
    assert_eq!(runtime.due_protections().await.unwrap().len(), 1);
    assert!(runtime.due_protections().await.unwrap().is_empty());
    assert!(
        runtime
            .finish_protection(&state, Some(Utc::now() + Duration::minutes(5)))
            .await
            .unwrap()
    );
    assert!(!runtime.finish_protection(&state, None).await.unwrap());
    assert!(
        repository
            .read_protection(&account, CredentialRevision::new(1).unwrap())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn protection_stale_disabled_publish_cannot_disable_a_newer_policy() {
    let Some((repository, _, _)) = repository().await else {
        return;
    };
    let policy = protection_policy();
    let account = ProviderAccountId::new("acct_protected_policy").unwrap();
    repository
        .publish_protection_policy(
            &policy,
            gateway_core::routing::ConfigRevision::new(3).unwrap(),
        )
        .await
        .unwrap();
    repository
        .publish_protection_policy(
            &Default::default(),
            gateway_core::routing::ConfigRevision::new(2).unwrap(),
        )
        .await
        .unwrap();
    let guard = protection_guard(&repository, &account, 1, &policy, 3).await;
    for _ in 0..2 {
        repository
            .record_protection_failure(&guard, &policy, &protection_matches())
            .await
            .unwrap();
    }
    assert!(
        repository
            .read_protection(&account, CredentialRevision::new(1).unwrap())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn protection_batch_preserves_revisions_probe_state_order_and_partial_errors() {
    let Some((repository, mut connection, namespace, mut proxy)) = batch_repository().await else {
        return;
    };
    let policy = protection_policy();
    repository
        .publish_protection_policy(
            &policy,
            gateway_core::routing::ConfigRevision::new(5).unwrap(),
        )
        .await
        .unwrap();
    let revision = CredentialRevision::new(2).unwrap();
    let mut accounts = (0..130)
        .map(|index| {
            (
                ProviderAccountId::new(format!("acct_protection_batch_{index}")).unwrap(),
                revision,
            )
        })
        .collect::<Vec<_>>();
    let mut corrupt_key = None;
    for index in [1, 2, 129] {
        let guard = protection_guard(&repository, &accounts[index].0, 2, &policy, 5).await;
        assert!(
            !repository
                .record_protection_failure(&guard, &policy, &protection_matches())
                .await
                .unwrap()
        );
        assert!(
            repository
                .record_protection_failure(&guard, &policy, &protection_matches())
                .await
                .unwrap()
        );
        if index == 1 {
            for key in namespace_keys(&mut connection, &namespace).await {
                let kind: String = redis::cmd("TYPE")
                    .arg(&key)
                    .query_async(&mut connection)
                    .await
                    .unwrap();
                if kind == "hash" {
                    let frozen: bool = redis::cmd("HEXISTS")
                        .arg(&key)
                        .arg("until_ms")
                        .query_async(&mut connection)
                        .await
                        .unwrap();
                    if frozen {
                        corrupt_key = Some(key);
                    }
                }
            }
        }
    }
    redis::cmd("SET")
        .arg(corrupt_key.expect("protection state key"))
        .arg("invalid")
        .query_async::<()>(&mut connection)
        .await
        .unwrap();
    accounts.push((accounts[2].0.clone(), CredentialRevision::new(3).unwrap()));
    accounts.push(accounts[129].clone());
    proxy.inject_script_miss();
    assert!(repository.read_protection_many(&[]).await.is_empty());
    let results = repository.read_protection_many(&accounts).await;
    assert_eq!(results.len(), accounts.len());
    assert!(results[1].is_err());
    assert!(results[130].as_ref().unwrap().is_none());
    let protected = results[129].as_ref().unwrap().as_ref().unwrap();
    assert!(protected.requires_probe);
    assert_eq!(protected.credential_revision, revision);
    assert_eq!(protected.rules, protection_matches());
    for (index, ((account, revision), result)) in accounts.iter().zip(results).enumerate() {
        if index == 1 {
            continue;
        }
        // Index 130 advances account 2's credential revision, invalidating its older state.
        if index == 2 {
            assert!(result.unwrap().is_some());
            continue;
        }
        assert_eq!(
            result.unwrap(),
            repository
                .read_protection(account, *revision)
                .await
                .unwrap(),
            "{index}"
        );
    }
    proxy.verify_script_miss().await;
    proxy.finish().await;
}

#[tokio::test]
async fn legacy_probe_migration_survives_reads_writes_and_manual_clear_races() {
    use gateway_admin::ports::store::AccountRuntimeStore;
    for read_first in [true, false] {
        let Some((repository, mut connection, namespace)) = repository().await else {
            return;
        };
        let account = ProviderAccountId::new("acct_legacy_probe").unwrap();
        let revision = CredentialRevision::new(1).unwrap();
        let policy = protection_policy();
        repository
            .publish_protection_policy(
                &policy,
                gateway_core::routing::ConfigRevision::new(1).unwrap(),
            )
            .await
            .unwrap();
        repository
            .cache_credential_cooldown(&cooldown(account.as_str(), 1, 60))
            .await
            .unwrap();
        let key = namespace_keys(&mut connection, &namespace)
            .await
            .into_iter()
            .find(|key| key.ends_with(":cooldown"))
            .unwrap();
        redis::cmd("HSET")
            .arg(&key)
            .arg("kind")
            .arg("capacity_freeze_probe")
            .arg("until_ms")
            .arg(Utc::now().timestamp_millis() - 1000)
            .arg("generation")
            .arg("legacy-generation")
            .arg("duration")
            .arg(300)
            .arg("model")
            .arg("fixture-model")
            .arg("rules")
            .arg("[]")
            .query_async::<i64>(&mut connection)
            .await
            .unwrap();
        // A read must move an expired probe, not delete it as expired quota cooldown.
        if read_first {
            assert!(
                ProviderCooldownPort::read(&repository, &account)
                    .await
                    .unwrap()
                    .is_none()
            );
            let frozen = repository
                .read_protection(&account, revision)
                .await
                .unwrap()
                .unwrap();
            assert!(frozen.requires_probe);
            assert_eq!(frozen.generation, "legacy-generation");
        }
        let newer = cooldown(account.as_str(), 1, 120);
        let (read, write) = tokio::join!(
            repository.read_protection(&account, revision),
            repository.cache_credential_cooldown(&newer)
        );
        assert_eq!(read.unwrap().unwrap().generation, "legacy-generation");
        write.unwrap();
        let runtime = protection_runtime(repository.clone(), connection.clone(), &namespace);
        let (cleared, repeated) = tokio::join!(
            runtime.clear_protection(
                account.as_str(),
                gateway_admin::model::Revision::new(1).unwrap()
            ),
            repository.cache_credential_cooldown(&newer)
        );
        assert!(cleared.unwrap());
        repeated.unwrap();
        assert!(
            repository
                .read_protection(&account, revision)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            ProviderCooldownPort::read(&repository, &account)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            repository
                .read_protection(&account, revision)
                .await
                .unwrap()
                .is_none()
        );
        let keys = namespace_keys(&mut connection, &namespace).await;
        redis::cmd("DEL")
            .arg(keys)
            .query_async::<i64>(&mut connection)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn model_cooldowns_are_visible_in_runtime_without_blocking_the_entire_account() {
    use gateway_admin::ports::store::AccountRuntimeStore as _;
    let Some((repository, connection, namespace)) = repository().await else {
        return;
    };
    let runtime = protection_runtime(repository.clone(), connection, &namespace);
    let id = ProviderAccountId::new("acct_model_limit").unwrap();
    let revision = CredentialRevision::new(1).unwrap();
    let models = ["gpt-5.4", "gpt-5.5"].map(|model| {
        ProviderCooldownScope::upstream_model(
            gateway_core::routing::UpstreamModelId::new(model).unwrap(),
        )
    });
    let until: SystemTime = millisecond_precision(Utc::now() + Duration::seconds(60)).into();
    // 不支持的模型仍影响选号，但不能让目录误报限流；两种期限可重叠
    let unsupported_until = until + std::time::Duration::from_secs(1800);
    repository
        .put_scoped_if_later(ProviderScopedCooldown::new(
            id.clone(),
            revision,
            models[0].clone(),
            unsupported_until,
        ))
        .await
        .unwrap();
    assert!(
        runtime
            .active_rate_limits()
            .await
            .unwrap()
            .model_cooldowns
            .is_empty()
    );
    for scope in &models {
        repository
            .put_scoped_if_later(
                ProviderScopedCooldown::new(id.clone(), revision, scope.clone(), until)
                    .with_rate_limited_until(Some(until)),
            )
            .await
            .unwrap();
    }
    repository.clear(&id, revision).await.unwrap();
    let snapshot = runtime.active_rate_limits().await.unwrap();
    assert!(snapshot.rate_limited_until.is_empty());
    assert_eq!(snapshot.model_cooldowns[id.as_str()].len(), 2);
    assert!(
        snapshot.model_cooldowns[id.as_str()]
            .iter()
            .all(|model| model.until() == until)
    );
    assert_eq!(
        repository
            .read_scoped(&id, &models[0])
            .await
            .unwrap()
            .unwrap()
            .until(),
        unsupported_until
    );
    let scoped = runtime.account_runtime(&[id.to_string()]).await.unwrap();
    assert_eq!(scoped.model_cooldowns, snapshot.model_cooldowns);
    repository
        .clear_scoped(&id, &models[0], revision)
        .await
        .unwrap();
    let snapshot = runtime.active_rate_limits().await.unwrap();
    assert_eq!(snapshot.model_cooldowns[id.as_str()].len(), 1);
    assert_eq!(snapshot.model_cooldowns[id.as_str()][0].scope(), &models[1]);
    repository
        .delete_account_cooldowns(id.as_str())
        .await
        .unwrap();
    assert!(
        runtime
            .active_rate_limits()
            .await
            .unwrap()
            .model_cooldowns
            .is_empty()
    );
}

#[tokio::test]
async fn expired_model_cooldown_disappears_from_the_directory_even_during_redis_grace() {
    use gateway_admin::ports::store::AccountRuntimeStore as _;
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let runtime = protection_runtime(repository.clone(), connection.clone(), &namespace);
    let id = ProviderAccountId::new("acct_model_expired").unwrap();
    let until = (Utc::now() + Duration::minutes(1)).into();
    repository
        .put_scoped_if_later(
            ProviderScopedCooldown::new(
                id.clone(),
                CredentialRevision::new(1).unwrap(),
                ProviderCooldownScope::upstream_model(
                    gateway_core::routing::UpstreamModelId::new("gpt-5.4").unwrap(),
                ),
                until,
            )
            .with_rate_limited_until(Some(until)),
        )
        .await
        .unwrap();
    let key = namespace_keys(&mut connection, &namespace)
        .await
        .into_iter()
        .find(|key| key.contains(":cooldown:model:"))
        .unwrap();
    redis::cmd("HSET")
        .arg(key)
        .arg("until_ms")
        .arg(Utc::now().timestamp_millis() - 1000)
        .query_async::<i64>(&mut connection)
        .await
        .unwrap();
    assert!(
        runtime
            .active_rate_limits()
            .await
            .unwrap()
            .model_cooldowns
            .is_empty()
    );
    repository
        .delete_account_cooldowns(id.as_str())
        .await
        .unwrap();
}
