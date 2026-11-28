use std::sync::Arc;

use gateway_core::policy::{
    ClientApiKeyId, ClientPolicy, ClientVersionRejection, CodexClientKind, CodexClientMinVersions,
    CodexClientVersion, PlaintextClientApiKey, RateLimits,
};
use gateway_core::routing::{ClientRoutingScope, FrozenAccountScope, RuntimeAccountDirectory};

fn plaintext(value: &str) -> PlaintextClientApiKey {
    PlaintextClientApiKey::new(value).expect("valid plaintext client key")
}

fn account_scope() -> Arc<FrozenAccountScope> {
    Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::default()),
        ClientRoutingScope::all_accounts(),
    ))
}

#[test]
fn disabled_client_key_should_be_denied() {
    let policy = ClientPolicy::new(
        ClientApiKeyId::new("key_disabled").expect("valid key ID"),
        plaintext("sk_disabled_secret"),
        account_scope(),
        false,
        RateLimits::unlimited(),
    );

    assert!(policy.authorize().is_err());
}

#[test]
fn enabled_client_key_should_be_authorized() {
    let policy = ClientPolicy::new(
        ClientApiKeyId::new("key_enabled").expect("valid key ID"),
        plaintext("sk_enabled_secret"),
        account_scope(),
        true,
        RateLimits::unlimited(),
    );

    assert!(policy.authorize().is_ok());
}

#[test]
fn zero_rate_limits_should_mean_unlimited() {
    assert_eq!(RateLimits::unlimited().requests_per_minute, 0);
}

#[test]
fn plaintext_client_key_debug_should_be_redacted() {
    let key = plaintext("sk_must_not_appear");

    let debug = format!("{key:?}");
    assert!(!debug.contains("must_not_appear"));
    assert_eq!(key.expose_for_auth(), "sk_must_not_appear");
}

#[test]
fn client_version_should_require_strict_semver() {
    assert!(CodexClientVersion::parse("0.152.0").is_ok());
    assert!(CodexClientVersion::parse("v0.152.0").is_err());
    assert!(CodexClientVersion::parse("0.152").is_err());
    assert!(CodexClientVersion::parse(" 0.152.0").is_err());
    assert!(CodexClientVersion::parse("18446744073709551616.0.0").is_err());
}

#[test]
fn min_client_versions_should_reject_missing_and_old_recognized_clients() {
    let min = CodexClientVersion::parse("0.40.0").expect("min version");
    let policy = CodexClientMinVersions::new(None, Some(min.clone()));
    let old = CodexClientVersion::parse("0.39.0").expect("old version");
    let current = CodexClientVersion::parse("0.40.0").expect("current version");

    assert_eq!(
        policy.enforce(CodexClientKind::Cli, None),
        Err(ClientVersionRejection::Unavailable {
            kind: CodexClientKind::Cli,
            min: min.clone(),
        })
    );
    assert_eq!(
        policy.enforce(CodexClientKind::Cli, Some(&old)),
        Err(ClientVersionRejection::TooOld {
            kind: CodexClientKind::Cli,
            current: old,
            min,
        })
    );
    assert_eq!(policy.enforce(CodexClientKind::Cli, Some(&current)), Ok(()));
    assert_eq!(policy.enforce(CodexClientKind::Desktop, None), Ok(()));
}

#[test]
fn min_client_versions_should_follow_semver_precedence() {
    for (minimum, current, allowed) in [
        ("1.0.0", "1.0.0-rc.1", false),
        ("1.0.0", "1.0.0", true),
        ("1.0.0", "1.0.1", true),
        ("1.0.0-rc.2", "1.0.0-rc.1", false),
        ("1.0.0-rc.2", "1.0.0-rc.10", true),
        ("1.0.0+build.2", "1.0.0", true),
        ("1.0.0", "1.0.0+build.2", true),
        ("1.0.0+build.2", "1.0.0+build.1", true),
        ("1.0.0-rc.2+build.2", "1.0.0-rc.2+build.1", true),
        ("1.0.0+build.1", "1.0.0-rc.1+build.9", false),
        ("1.0.1+build.1", "1.0.0+build.9", false),
    ] {
        let minimum_version = CodexClientVersion::parse(minimum).unwrap();
        let current_version = CodexClientVersion::parse(current).unwrap();
        let policy =
            CodexClientMinVersions::new(Some(minimum_version.clone()), Some(minimum_version));
        for kind in [CodexClientKind::Cli, CodexClientKind::Desktop] {
            assert_eq!(
                policy.enforce(kind, Some(&current_version)).is_ok(),
                allowed,
                "{kind:?}: {current} >= {minimum}"
            );
        }
    }
}

#[test]
fn client_key_validity_includes_the_start_and_excludes_the_end() {
    use gateway_core::policy::{ClientKeyValidity, ClientKeyValidityStatus};
    let start = chrono::Utc::now();
    let end = start + chrono::TimeDelta::days(7);
    let range = ClientKeyValidity {
        starts_at: Some(start),
        expires_at: Some(end),
    };
    assert!(range.is_valid());
    assert_eq!(
        range.status_at(start - chrono::TimeDelta::milliseconds(1)),
        ClientKeyValidityStatus::Scheduled
    );
    assert_eq!(range.status_at(start), ClientKeyValidityStatus::Active);
    assert_eq!(range.status_at(end), ClientKeyValidityStatus::Expired);
    assert!(
        !ClientKeyValidity {
            expires_at: Some(start),
            ..range
        }
        .is_valid()
    );
    assert!(
        !ClientKeyValidity {
            starts_at: None,
            ..range
        }
        .is_valid()
    );
    assert!(ClientKeyValidity::default().is_valid());
}

#[test]
fn validity_is_checked_again_on_an_existing_client_policy() {
    use gateway_core::policy::ClientKeyValidity;
    let now = chrono::Utc::now();
    let policy = ClientPolicy::new(
        ClientApiKeyId::new("key_validity").unwrap(),
        plaintext("sk_synthetic"),
        account_scope(),
        true,
        RateLimits::unlimited(),
    );
    for (start, end, allowed) in [(-2, -1, false), (1, 2, false), (-1, 1, true)] {
        let current = policy.clone().with_validity(ClientKeyValidity {
            starts_at: Some(now + chrono::Duration::hours(start)),
            expires_at: Some(now + chrono::Duration::hours(end)),
        });
        assert_eq!(current.authorize().is_ok(), allowed);
    }
}
