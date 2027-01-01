use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use gateway_core::account::{AccountSelectionPolicy, ProviderAccountId, RotationStrategy};
use gateway_core::operation::{
    CapabilityRequirements, Feature, GenerateRequest, ImageRequest, ImageRequestKind, Operation,
    OperationKind, ProtocolPayload, RawJsonPayload,
};
use gateway_core::policy::{ClientApiKeyId, ClientPolicy, PlaintextClientApiKey, RateLimits};
use gateway_core::routing::{
    AccountGroupId, AccountRoutingScopeKind, ClientRoutingScope, ConfigRevision,
    FrozenAccountScope, ModelCapabilities, ProviderKind, ProviderModel, PublicModelId,
    RoutingContext, RoutingGroupSnapshot, RuntimeAccount, RuntimeAccountDirectory, RuntimeSnapshot,
    UpstreamModelId,
};

mod snapshot;

fn scheduling() -> AccountSelectionPolicy {
    AccountSelectionPolicy::new(
        RotationStrategy::Smart,
        NonZeroU32::new(3).expect("positive"),
        Duration::from_millis(50),
    )
}

fn capabilities() -> ModelCapabilities {
    ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(16_000))
}

fn model(provider: &str, name: &str, capabilities: ModelCapabilities) -> ProviderModel {
    ProviderModel::new(
        ProviderKind::new(provider).expect("valid provider"),
        UpstreamModelId::new(name).expect("valid model"),
        capabilities,
    )
}

fn operation() -> Operation {
    let body = serde_json::json!({
        "model": "gpt-5.5",
        "input": [{"type": "message", "role": "user", "content": "hello"}],
    });
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().expect("request object").clone())
            .expect("OpenAI payload"),
    ))
}

fn image_operation() -> Operation {
    let body = serde_json::json!({
        "model": "gpt-image-2",
        "prompt": "draw",
    });
    Operation::GenerateImage(ImageRequest::from_raw_json(
        ImageRequestKind::Generation,
        RawJsonPayload::new(
            "openai",
            Bytes::from(serde_json::to_vec(&body).expect("image JSON")),
        )
        .expect("OpenAI payload"),
    ))
}

fn account_directory() -> Arc<RuntimeAccountDirectory> {
    Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
        (
            ProviderAccountId::new("acct_openai").expect("account"),
            RuntimeAccount::new(
                ProviderKind::new("openai").expect("provider"),
                BTreeSet::new(),
            ),
        ),
        (
            ProviderAccountId::new("acct_xai").expect("account"),
            RuntimeAccount::new(ProviderKind::new("xai").expect("provider"), BTreeSet::new()),
        ),
    ])))
}

fn account_scope() -> Arc<FrozenAccountScope> {
    Arc::new(FrozenAccountScope::new(
        account_directory(),
        ClientRoutingScope::all_accounts(),
    ))
}

fn client_policy(id: &str, plaintext: &str, enabled: bool) -> ClientPolicy {
    ClientPolicy::new(
        ClientApiKeyId::new(id).expect("client key ID"),
        PlaintextClientApiKey::new(plaintext).expect("plaintext client key"),
        account_scope(),
        enabled,
        RateLimits::unlimited(),
    )
}

fn snapshot() -> RuntimeSnapshot {
    RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![
            ProviderKind::new("openai").expect("provider"),
            ProviderKind::new("xai").expect("provider"),
        ],
        vec![
            model("openai", "gpt-5.5", capabilities()),
            model("xai", "grok-4.5", capabilities()),
        ],
        Vec::new(),
    )
    .expect("snapshot")
    .with_account_directory(account_directory())
    .with_model_mappings(BTreeMap::from([
        ("gpt-5.4".to_owned(), "gpt-5.5".to_owned()),
        ("grok-latest".to_owned(), "grok-4.5".to_owned()),
    ]))
}

#[test]
#[ignore = "explicit native benchmark only"]
fn bench_native_routing() {
    let samples: usize = std::env::var("CPR_BENCH_SAMPLES").unwrap().parse().unwrap();
    let snapshot = snapshot();
    let public = PublicModelId::new("gpt-5.4").unwrap();
    let operation = operation();
    let scope = account_scope();
    let context = RoutingContext::default();
    let route = || {
        let plan = snapshot
            .plan(&public, &operation, scope.clone(), &context)
            .unwrap();
        assert_eq!(plan.candidates().len(), 1);
        std::hint::black_box(plan);
    };
    route();
    let allocations = allocation_counter::measure(route);
    println!(
        "CPR_ALLOCS {} {}",
        allocations.count_total, allocations.bytes_total
    );
    for _ in 0..samples {
        let start = std::time::Instant::now();
        route();
        println!("CPR_SAMPLE core {} 0", start.elapsed().as_nanos());
    }
}

#[test]
fn config_revision_should_reject_zero() {
    assert!(ConfigRevision::new(0).is_err());
}

#[test]
fn account_group_id_should_match_the_database_contract_exactly() {
    let valid = "grp_0123456789abcdef0123456789abcdef";
    assert_eq!(
        AccountGroupId::new(valid).expect("valid group ID").as_str(),
        valid
    );
    for invalid in [
        "0123456789abcdef0123456789abcdef",
        "grp_0123456789abcdef0123456789abcde",
        "grp_0123456789abcdef0123456789abcdef0",
        "grp_0123456789abcdef0123456789abcdeF",
        "grp_0123456789abcdef0123456789abcdeg",
    ] {
        assert!(
            AccountGroupId::new(invalid).is_err(),
            "invalid group ID was accepted: {invalid}"
        );
    }
}

#[test]
fn restricted_scope_should_use_enabled_group_union_and_preserve_all_bindings_for_history() {
    let enabled =
        AccountGroupId::new("grp_11111111111111111111111111111111").expect("enabled group");
    let disabled =
        AccountGroupId::new("grp_22222222222222222222222222222222").expect("disabled group");
    let provider = ProviderKind::new("openai").expect("provider");
    let allowed_account = ProviderAccountId::new("acct_allowed").expect("account");
    let disabled_only_account = ProviderAccountId::new("acct_disabled").expect("account");
    let directory = Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
        (
            allowed_account.clone(),
            RuntimeAccount::new(provider.clone(), BTreeSet::from([enabled.clone()])),
        ),
        (
            disabled_only_account.clone(),
            RuntimeAccount::new(provider.clone(), BTreeSet::from([disabled.clone()])),
        ),
    ])));
    let scope = FrozenAccountScope::new(
        directory,
        ClientRoutingScope::restricted(
            vec![
                RoutingGroupSnapshot::new(enabled.clone(), "Enabled".to_owned()),
                RoutingGroupSnapshot::new(disabled, "Disabled".to_owned()),
            ],
            BTreeSet::from([enabled]),
            BTreeSet::from([provider]),
        )
        .expect("restricted scope"),
    );

    assert!(scope.allows(&allowed_account));
    assert!(!scope.allows(&disabled_only_account));
    let history = scope.routing_snapshot();
    assert_eq!(history.kind(), AccountRoutingScopeKind::Groups);
    assert_eq!(history.groups_snapshot().len(), 2);
    assert_eq!(history.groups_snapshot()[1].name(), "Disabled");
}

#[test]
fn restricted_scope_with_no_enabled_group_should_fail_closed() {
    let group = AccountGroupId::new("grp_33333333333333333333333333333333").expect("group");
    let account = ProviderAccountId::new("acct_group_member").expect("account");
    let directory = Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
        account.clone(),
        RuntimeAccount::new(
            ProviderKind::new("openai").expect("provider"),
            BTreeSet::from([group.clone()]),
        ),
    )])));
    let scope = FrozenAccountScope::new(
        directory,
        ClientRoutingScope::restricted(
            vec![RoutingGroupSnapshot::new(group, "Disabled".to_owned())],
            BTreeSet::new(),
            BTreeSet::new(),
        )
        .expect("restricted scope"),
    );

    assert!(scope.provider_kinds().is_empty());
    assert!(!scope.allows(&account));
}

#[test]
fn snapshot_should_publish_only_enabled_plaintext_client_policies() {
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![ProviderKind::new("openai").expect("provider")],
        Vec::new(),
        vec![
            client_policy("key_enabled", "sk_enabled", true),
            client_policy("key_disabled", "sk_disabled", false),
        ],
    )
    .expect("snapshot");

    let policies = snapshot.client_policies().collect::<Vec<_>>();
    assert_eq!(policies.len(), 1);
    assert_eq!(policies[0].key_id().as_str(), "key_enabled");
    assert!(
        policies[0]
            .account_scope()
            .provider_kinds()
            .contains(&ProviderKind::new("openai").expect("provider"))
    );
}

#[test]
fn snapshot_should_reject_model_for_missing_provider() {
    let result = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        Vec::new(),
        vec![model("missing", "gpt-5.5", capabilities())],
        Vec::new(),
    );

    assert!(result.is_err());
}

#[test]
fn snapshot_should_reject_duplicate_provider_model() {
    let result = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![ProviderKind::new("openai").expect("provider")],
        vec![
            model("openai", "gpt-5.5", capabilities()),
            model("openai", "gpt-5.5", capabilities()),
        ],
        Vec::new(),
    );

    assert!(result.is_err());
}

#[test]
fn selected_provider_should_use_global_model_mapping() {
    let snapshot = snapshot();
    let plan = snapshot
        .plan(
            &PublicModelId::new("gpt-5.4").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                required_provider: Some(ProviderKind::new("openai").expect("provider")),
                ..RoutingContext::default()
            },
        )
        .expect("plan");

    assert_eq!(plan.candidates().len(), 1);
    assert_eq!(plan.candidates()[0].provider().as_str(), "openai");
    assert_eq!(
        plan.candidates()[0]
            .upstream_model()
            .expect("model route candidate")
            .as_str(),
        "gpt-5.5"
    );
}

#[test]
fn model_mapping_should_follow_a_bounded_alias_chain() {
    let snapshot = snapshot().with_model_mappings(BTreeMap::from([
        ("public-model".to_owned(), "compat-model".to_owned()),
        ("compat-model".to_owned(), "gpt-5.5".to_owned()),
    ]));

    assert_eq!(snapshot.mapped_model("public-model"), "gpt-5.5");
}

#[test]
fn cyclic_model_mapping_should_fall_back_to_the_original_name() {
    let snapshot = snapshot().with_model_mappings(BTreeMap::from([
        ("first".to_owned(), "second".to_owned()),
        ("second".to_owned(), "first".to_owned()),
    ]));

    assert_eq!(snapshot.mapped_model("first"), "first");
}

#[test]
fn known_provider_catalog_missing_mapped_model_should_be_filtered() {
    let snapshot = snapshot();
    let error = snapshot
        .plan(
            &PublicModelId::new("gpt-5.4").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                required_provider: Some(ProviderKind::new("xai").expect("provider")),
                ..RoutingContext::default()
            },
        )
        .expect_err("known xAI catalog does not contain the mapped OpenAI model");

    assert_eq!(
        error,
        gateway_core::error::RoutingError::ModelNotFound {
            model: "gpt-5.4".to_owned(),
            mapped_model: "gpt-5.5".to_owned(),
        }
    );
}

#[test]
fn missing_model_should_be_reported_when_all_scoped_catalogs_are_known() {
    let snapshot = snapshot();
    let error = snapshot
        .plan(
            &PublicModelId::new("missing-model").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext::default(),
        )
        .expect_err("neither provider publishes the requested model");

    assert_eq!(
        error,
        gateway_core::error::RoutingError::ModelNotFound {
            model: "missing-model".to_owned(),
            mapped_model: "missing-model".to_owned(),
        }
    );
}

#[test]
fn missing_model_in_one_provider_should_still_route_to_another() {
    let snapshot = snapshot();
    let plan = snapshot
        .plan(
            &PublicModelId::new("grok-4.5").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext::default(),
        )
        .expect("xAI publishes the model missing from OpenAI");

    assert_eq!(plan.candidates()[0].provider().as_str(), "xai");
}

#[test]
fn blocked_model_provider_should_not_be_misreported_as_model_not_found() {
    let snapshot = snapshot();
    let error = snapshot
        .plan(
            &PublicModelId::new("gpt-5.5").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                blocked_providers: BTreeSet::from([ProviderKind::new("openai").expect("provider")]),
                ..RoutingContext::default()
            },
        )
        .expect_err("OpenAI is blocked and xAI does not publish this model");

    assert!(matches!(
        error,
        gateway_core::error::RoutingError::NoCapableProvider { .. }
    ));
}

#[test]
fn blocked_unknown_catalog_should_not_prove_model_absence() {
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![
            ProviderKind::new("openai").expect("provider"),
            ProviderKind::new("xai").expect("provider"),
        ],
        vec![model("xai", "grok-4.5", capabilities())],
        Vec::new(),
    )
    .expect("snapshot")
    .with_account_directory(account_directory());
    let error = snapshot
        .plan(
            &PublicModelId::new("missing-model").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                blocked_providers: BTreeSet::from([ProviderKind::new("openai").expect("provider")]),
                ..RoutingContext::default()
            },
        )
        .expect_err("the blocked provider's catalog cannot establish model absence");

    assert!(matches!(
        error,
        gateway_core::error::RoutingError::NoCapableProvider { .. }
    ));
}

#[test]
fn empty_account_scope_should_not_be_misreported_as_model_not_found() {
    let snapshot = snapshot();
    let empty_scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::default()),
        ClientRoutingScope::all_accounts(),
    ));
    let error = snapshot
        .plan(
            &PublicModelId::new("missing-model").expect("model"),
            &operation(),
            empty_scope,
            &RoutingContext::default(),
        )
        .expect_err("the API key has no accounts");

    assert_eq!(error, gateway_core::error::RoutingError::EmptyAccountScope);
}

#[test]
fn provider_endpoint_plan_should_not_consult_or_publish_the_text_model_catalog() {
    let snapshot = snapshot();
    let provider = ProviderKind::new("openai").expect("provider");
    let public_model = PublicModelId::new("gpt-image-2").expect("model");

    assert!(!snapshot.contains_public_model_for_provider(&public_model, &provider));
    let plan = snapshot
        .plan_provider_endpoint(
            &provider,
            None,
            &image_operation(),
            snapshot.all_account_scope(),
            &RoutingContext::default(),
        )
        .expect("provider-owned endpoint remains routable");

    assert_eq!(plan.operation(), OperationKind::GenerateImage);
    assert_eq!(plan.candidates().len(), 1);
    assert_eq!(plan.candidates()[0].provider(), &provider);
    assert_eq!(plan.candidates()[0].upstream_model(), None);
    assert!(!snapshot.contains_public_model_for_provider(&public_model, &provider));
}

#[test]
fn provider_endpoint_plan_should_still_respect_circuit_filtering() {
    let snapshot = snapshot();
    let provider = ProviderKind::new("openai").expect("provider");
    let error = snapshot
        .plan_provider_endpoint(
            &provider,
            None,
            &image_operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                blocked_providers: BTreeSet::from([provider.clone()]),
                ..RoutingContext::default()
            },
        )
        .expect_err("blocked provider has no endpoint candidate");

    assert!(matches!(
        error,
        gateway_core::error::RoutingError::NoCapableProviderEndpoint { .. }
    ));
}

#[test]
fn live_endpoint_carries_its_voice_model_without_using_the_text_catalog() {
    use gateway_core::operation::{ProviderHttpMethod, ProviderHttpRequest, RawHttpPayload};
    // OpenAI publishes a non-exhaustive catalog; an unknown voice model remains routable.
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        scheduling(),
        vec![ProviderKind::new("openai").unwrap()],
        Vec::new(),
        Vec::new(),
    )
    .unwrap()
    .with_account_directory(account_directory());
    let provider = ProviderKind::new("openai").unwrap();
    let voice_model = UpstreamModelId::new("voice-model").unwrap();
    let operation = Operation::ProviderHttp(
        ProviderHttpRequest::new(
            "live",
            ProviderHttpMethod::Post,
            None,
            vec![],
            RawHttpPayload::new("openai", bytes::Bytes::from_static(b"v=0\r\n")).unwrap(),
        )
        .unwrap(),
    );
    let plan = snapshot
        .plan_provider_endpoint(
            &provider,
            Some(&voice_model),
            &operation,
            snapshot.all_account_scope(),
            &RoutingContext::default(),
        )
        .unwrap();
    assert_eq!(plan.operation(), OperationKind::ProviderHttp);
    assert_eq!(plan.candidates()[0].upstream_model(), Some(&voice_model));
    assert!(plan.candidates()[0].model_presentation().is_none());
    assert!(snapshot.public_models_for_provider(&provider).is_empty());
}

#[test]
fn unmapped_model_should_pass_through_unchanged() {
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![ProviderKind::new("openai").expect("provider")],
        Vec::new(),
        Vec::new(),
    )
    .expect("snapshot")
    .with_account_directory(account_directory());
    for requested in [
        "future-openai-model".to_owned(),
        format!("future-{}", "x".repeat(512)),
        "future\0model".to_owned(),
        "  future-openai-model  ".to_owned(),
    ] {
        let plan = snapshot
            .plan(
                &PublicModelId::from_client_wire(requested.clone()).expect("client model"),
                &operation(),
                snapshot.all_account_scope(),
                &RoutingContext {
                    required_provider: Some(ProviderKind::new("openai").expect("provider")),
                    ..RoutingContext::default()
                },
            )
            .expect("unknown model remains transparent");

        assert_eq!(
            plan.candidates()[0]
                .upstream_model()
                .expect("model route candidate")
                .as_str(),
            requested
        );
    }
}

#[test]
fn model_mapping_should_use_exact_client_keys() {
    let snapshot = snapshot().with_model_mappings(BTreeMap::from([(
        "  exact-alias  ".to_owned(),
        "gpt-5.5".to_owned(),
    )]));

    assert_eq!(snapshot.mapped_model("  exact-alias  "), "gpt-5.5");
    assert_eq!(snapshot.mapped_model("exact-alias"), "exact-alias");
}

#[test]
fn blocked_provider_should_be_filtered() {
    let snapshot = snapshot();
    let error = snapshot
        .plan(
            &PublicModelId::new("gpt-5.5").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                required_provider: Some(ProviderKind::new("openai").expect("provider")),
                blocked_providers: BTreeSet::from([ProviderKind::new("openai").expect("provider")]),
            },
        )
        .expect_err("blocked platform has no candidate");

    assert!(matches!(
        error,
        gateway_core::error::RoutingError::NoCapableProvider { .. }
    ));
}

#[test]
fn known_unsupported_operation_should_not_be_bypassed() {
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![ProviderKind::new("openai").expect("provider")],
        vec![model(
            "openai",
            "gpt-known-unsupported",
            ModelCapabilities::new(BTreeSet::new(), None),
        )],
        Vec::new(),
    )
    .expect("snapshot");

    let error = snapshot
        .plan(
            &PublicModelId::new("gpt-known-unsupported").expect("model"),
            &operation(),
            snapshot.all_account_scope(),
            &RoutingContext {
                required_provider: Some(ProviderKind::new("openai").expect("provider")),
                ..RoutingContext::default()
            },
        )
        .expect_err("the model exists but cannot perform this operation");

    assert!(matches!(
        error,
        gateway_core::error::RoutingError::NoCapableProvider { .. }
    ));
}

#[test]
fn upstream_feature_validation_should_preserve_operation_and_limit_gates() {
    let capabilities =
        ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(16_000))
            .with_feature(
                Feature::Tools,
                gateway_core::routing::SupportLevel::Unsupported,
            )
            .with_upstream_feature_validation();
    let wire_features = CapabilityRequirements::new(OperationKind::Generate)
        .require(Feature::Tools)
        .require(Feature::JsonSchema);
    let oversized_output = CapabilityRequirements::new(OperationKind::Generate)
        .with_requested_output_tokens(Some(16_001));
    let unsupported_operation = CapabilityRequirements::new(OperationKind::GenerateImage);

    assert_eq!(
        (
            capabilities.match_requirements(&wire_features),
            capabilities.match_requirements(&oversized_output),
            capabilities.match_requirements(&unsupported_operation),
        ),
        (Some(BTreeSet::new()), None, None)
    );
}

#[test]
fn public_catalog_should_include_discovered_models_and_aliases() {
    let models =
        snapshot().public_models_for_provider(&ProviderKind::new("openai").expect("provider"));
    let names = models
        .iter()
        .map(PublicModelId::as_str)
        .collect::<BTreeSet<_>>();

    assert_eq!(names, BTreeSet::from(["gpt-5.4", "gpt-5.5", "grok-latest"]));
}

#[test]
fn unknown_model_should_be_hidden_when_provider_catalog_is_available() {
    assert!(!snapshot().contains_public_model_for_provider(
        &PublicModelId::new("future-model").expect("model"),
        &ProviderKind::new("openai").expect("provider"),
    ));
}

#[test]
fn alias_should_only_be_available_from_a_provider_with_its_mapped_model() {
    let snapshot = snapshot();
    let alias = PublicModelId::new("grok-latest").expect("model");

    assert!(!snapshot.contains_public_model_for_provider(
        &alias,
        &ProviderKind::new("openai").expect("provider"),
    ));
    assert!(
        snapshot.contains_public_model_for_provider(
            &alias,
            &ProviderKind::new("xai").expect("provider"),
        )
    );
}

#[test]
fn account_model_access_filters_catalog_and_aliases_using_the_whole_frozen_pool() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
    let provider = ProviderKind::new("openai").expect("provider");
    let restricted =
        AccountModelAccess::new(AccountModelAccessMode::Denylist, vec!["gpt-5.5".to_owned()])
            .expect("policy");
    let directory = Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
        ProviderAccountId::new("acct_restricted").expect("id"),
        RuntimeAccount::new(provider.clone(), BTreeSet::new())
            .with_model_access(restricted.clone()),
    )])));
    let old_scope = FrozenAccountScope::new(directory, ClientRoutingScope::all_accounts());
    let snapshot = snapshot();
    assert_eq!(
        snapshot
            .public_models_for_scope(&old_scope)
            .iter()
            .map(PublicModelId::as_str)
            .collect::<Vec<_>>(),
        vec!["grok-latest"]
    );
    assert!(!snapshot.contains_public_model_for_scope(
        &PublicModelId::new("gpt-5.4").expect("alias"),
        &old_scope
    ));
    let new_scope = FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
            (
                ProviderAccountId::new("acct_restricted").expect("id"),
                RuntimeAccount::new(provider.clone(), BTreeSet::new())
                    .with_model_access(restricted),
            ),
            (
                ProviderAccountId::new("acct_unrestricted").expect("id"),
                RuntimeAccount::new(provider, BTreeSet::new()),
            ),
        ]))),
        ClientRoutingScope::all_accounts(),
    );
    assert_eq!(
        snapshot
            .public_models_for_scope(&new_scope)
            .iter()
            .map(PublicModelId::as_str)
            .collect::<Vec<_>>(),
        vec!["gpt-5.4", "gpt-5.5", "grok-latest"]
    );
    assert!(
        !snapshot.contains_public_model_for_scope(
            &PublicModelId::new("gpt-5.5").expect("model"),
            &old_scope
        ),
        "a new policy must not alter an existing request scope"
    );
}

use gateway_core::operation::TokenCountRequest;

#[test]
fn generation_routes_only_to_models_that_accept_the_wire_and_the_key() {
    for translated in [false, true] {
        let provider = |name| ProviderKind::new(name).unwrap();
        let snapshot = RuntimeSnapshot::new(
            ConfigRevision::new(1).unwrap(),
            scheduling(),
            vec![provider("openai"), provider("xai")],
            vec![
                model("openai", "shared", capabilities()),
                model(
                    "xai",
                    "shared",
                    capabilities()
                        .with_generation_protocol("native-test")
                        .with_translated_generation_protocols(if translated {
                            vec!["openai"]
                        } else {
                            Vec::new()
                        }),
                ),
            ],
            vec![],
        )
        .unwrap()
        .with_account_directory(account_directory());
        let public = PublicModelId::new("shared").unwrap();
        let native = Operation::Generate(
            GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("native-test", Default::default()).unwrap(),
            )
            .requiring_native_protocol(),
        );
        for (request, expected) in [
            (
                operation(),
                if translated {
                    vec!["openai", "xai"]
                } else {
                    vec!["openai"]
                },
            ),
            (native.clone(), vec!["xai"]),
        ] {
            let plan = snapshot
                .plan(
                    &public,
                    &request,
                    account_scope(),
                    &RoutingContext::default(),
                )
                .unwrap();
            let actual: Vec<_> = plan
                .candidates()
                .iter()
                .map(|c| c.provider().as_str())
                .collect();
            assert_eq!(actual, expected);
        }
        let restricted = Arc::new(
            account_scope()
                .restricted_to_accounts(&[ProviderAccountId::new("acct_openai").unwrap()].into()),
        );
        assert!(
            snapshot
                .plan(&public, &native, restricted, &RoutingContext::default())
                .is_err()
        );
        assert!(
            snapshot
                .plan(
                    &PublicModelId::new("unknown").unwrap(),
                    &native,
                    account_scope(),
                    &RoutingContext::default()
                )
                .is_err()
        );
    }
}

#[test]
fn local_message_count_respects_scope_and_does_not_advertise_native_generation() {
    let caps = ModelCapabilities::new(
        BTreeSet::from([OperationKind::Generate, OperationKind::CountTokens]),
        None,
    )
    .with_generation_protocol("openai")
    .with_local_count_protocol("anthropic");
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        scheduling(),
        vec![
            ProviderKind::new("openai").unwrap(),
            ProviderKind::new("xai").unwrap(),
        ],
        vec![model("openai", "shared", caps)],
        vec![],
    )
    .unwrap()
    .with_account_directory(account_directory());
    let public = PublicModelId::new("shared").unwrap();
    let request = TokenCountRequest::from_raw_json(
        RawJsonPayload::new("anthropic", Bytes::from_static(b"{}")).unwrap(),
    );
    let count = Operation::CountTokens(request.clone());
    let route =
        |op: &Operation, scope| snapshot.plan(&public, op, scope, &RoutingContext::default());
    assert_eq!(
        route(&count, account_scope()).unwrap().candidates().len(),
        1
    );
    let restricted = Arc::new(
        account_scope()
            .restricted_to_accounts(&[ProviderAccountId::new("acct_xai").unwrap()].into()),
    );
    assert!(route(&count, restricted).is_err());
    assert!(
        route(
            &Operation::CountTokens(request.requiring_native_protocol()),
            account_scope()
        )
        .is_err()
    );
    for protocol in ["openai", "token-count"] {
        let wrong = TokenCountRequest::from_raw_json(
            RawJsonPayload::new(protocol, Bytes::from_static(b"{}")).unwrap(),
        );
        assert!(route(&Operation::CountTokens(wrong), account_scope()).is_err());
    }
    let generate = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("anthropic", Default::default()).unwrap(),
    ));
    assert!(route(&generate, account_scope()).is_err());
}

#[test]
fn native_count_catalog_and_execution_do_not_fall_back_to_another_protocol() {
    let caps = ModelCapabilities::new(
        BTreeSet::from([OperationKind::Generate, OperationKind::CountTokens]),
        None,
    );
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        scheduling(),
        vec![
            ProviderKind::new("openai").unwrap(),
            ProviderKind::new("xai").unwrap(),
        ],
        vec![
            model("openai", "shared", caps.clone()),
            model("xai", "shared", caps.with_generation_protocol("genai")),
        ],
        vec![],
    )
    .unwrap()
    .with_account_directory(account_directory());
    let original = Operation::CountTokens(
        TokenCountRequest::from_raw_json(
            RawJsonPayload::new("genai", Bytes::from_static(b"{}")).unwrap(),
        )
        .requiring_native_protocol(),
    );
    let operation = original
        .replace_protocol_wire(
            Some(Bytes::from_static(b"{\"contents\":[]}")),
            Default::default(),
        )
        .unwrap();
    assert!(matches!(&operation,Operation::CountTokens(count) if count.requires_native_protocol()));
    let public = PublicModelId::new("shared").unwrap();
    let plan = snapshot
        .plan(
            &public,
            &operation,
            account_scope(),
            &RoutingContext::default(),
        )
        .unwrap();
    assert_eq!(plan.candidates().len(), 1);
    assert_eq!(plan.candidates()[0].provider().as_str(), "xai");
    assert_eq!(
        snapshot.public_models_for_operation(&account_scope(), &operation),
        vec![public]
    );
    let restricted = Arc::new(
        account_scope()
            .restricted_to_accounts(&[ProviderAccountId::new("acct_openai").unwrap()].into()),
    );
    assert!(
        snapshot
            .public_models_for_operation(&restricted, &operation)
            .is_empty()
    );
}

#[test]
fn provider_http_endpoint_should_carry_the_model_into_account_permissions() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
    use gateway_core::error::RoutingError;
    use gateway_core::operation::{ProviderHttpMethod, ProviderHttpRequest, RawHttpPayload};

    let provider = ProviderKind::new("openai").expect("provider");
    let operation = Operation::ProviderHttp(
        ProviderHttpRequest::new(
            "models",
            ProviderHttpMethod::Get,
            None,
            Vec::new(),
            RawHttpPayload::new("provider-http", Bytes::new()).expect("HTTP payload"),
        )
        .expect("provider HTTP operation"),
    );
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![provider.clone()],
        Vec::new(),
        Vec::new(),
    )
    .expect("snapshot")
    .with_account_directory(account_directory());
    let model = UpstreamModelId::new("gpt-live-1-codex").expect("model");
    let plan = snapshot
        .plan_provider_endpoint(
            &provider,
            Some(&model),
            &operation,
            snapshot.all_account_scope(),
            &RoutingContext::default(),
        )
        .expect("provider endpoint with a permitted model");
    assert_eq!(plan.candidates()[0].provider(), &provider);
    assert_eq!(plan.candidates()[0].upstream_model(), Some(&model));
    // 账号范围整体禁止该模型时在路由层拒绝，而不是交给未授权账号服务。
    let denied_directory = Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
        ProviderAccountId::new("acct_openai").expect("account"),
        RuntimeAccount::new(provider.clone(), BTreeSet::new()).with_model_access(
            AccountModelAccess::new(
                AccountModelAccessMode::Denylist,
                vec!["gpt-live-1-codex".to_owned()],
            )
            .expect("model access"),
        ),
    )])));
    let denied_scope = Arc::new(FrozenAccountScope::new(
        denied_directory,
        ClientRoutingScope::all_accounts(),
    ));
    assert!(matches!(
        snapshot.plan_provider_endpoint(
            &provider,
            Some(&model),
            &operation,
            denied_scope,
            &RoutingContext::default(),
        ),
        Err(RoutingError::NoCapableProviderEndpoint { .. })
    ));
}

#[test]
fn token_count_endpoint_should_require_exact_model_capability_and_scope() {
    use gateway_core::operation::TokenCountRequest;
    let provider = ProviderKind::new("openai").expect("provider");
    let model = UpstreamModelId::new("gpt-5.5").expect("model");
    let operation = Operation::CountTokens(TokenCountRequest::from_raw_json(
        RawJsonPayload::new("token-count", Bytes::from_static(br#"{"input":"hello"}"#))
            .expect("token count payload"),
    ));
    let unsupported = snapshot()
        .plan_provider_endpoint(
            &provider,
            Some(&model),
            &operation,
            account_scope(),
            &RoutingContext::default(),
        )
        .expect_err("generate-only model cannot count tokens");
    assert!(matches!(
        unsupported,
        gateway_core::error::RoutingError::UnsupportedProviderEndpoint { .. }
    ));

    let capabilities = ModelCapabilities::new(
        BTreeSet::from([OperationKind::Generate, OperationKind::CountTokens]),
        Some(16_000),
    );
    let capable = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        scheduling(),
        vec![provider.clone()],
        vec![ProviderModel::new(
            provider.clone(),
            model.clone(),
            capabilities,
        )],
        Vec::new(),
    )
    .expect("snapshot")
    .with_account_directory(account_directory());
    let plan = capable
        .plan_provider_endpoint(
            &provider,
            Some(&model),
            &operation,
            capable.all_account_scope(),
            &RoutingContext::default(),
        )
        .expect("declared token counter");
    assert_eq!(plan.operation(), OperationKind::CountTokens);
    assert_eq!(plan.candidates()[0].upstream_model(), Some(&model));
    assert!(
        capable
            .plan_provider_endpoint(
                &provider,
                None,
                &operation,
                capable.all_account_scope(),
                &RoutingContext::default(),
            )
            .is_err(),
        "token counting cannot drop the model binding"
    );
}

#[test]
fn feature_filter_keeps_the_model_and_fast_policy_in_the_granting_group() {
    use gateway_core::account::{
        AccountModelAccess, AccountModelAccessMode, FastMode, GroupFeature, GroupPermissions,
    };
    let images = AccountGroupId::new("grp_11111111111111111111111111111111").unwrap();
    let chat = AccountGroupId::new("grp_22222222222222222222222222222222").unwrap();
    let provider = ProviderKind::new("openai").unwrap();
    let shared = ProviderAccountId::new("acct_shared").unwrap();
    let other = ProviderAccountId::new("acct_other").unwrap();
    let directory = RuntimeAccountDirectory::new(
        [
            (
                shared.clone(),
                RuntimeAccount::new(provider.clone(), [images.clone(), chat.clone()].into()),
            ),
            (
                other.clone(),
                RuntimeAccount::new(provider.clone(), [chat.clone()].into()),
            ),
        ]
        .into(),
    )
    .with_group_permissions(
        [(
            chat.clone(),
            GroupPermissions {
                image_generation: false,
                ..Default::default()
            },
        )]
        .into(),
    )
    .with_group_model_access(
        [(
            images.clone(),
            AccountModelAccess::new(
                AccountModelAccessMode::Allowlist,
                vec!["image-model".into()],
            )
            .unwrap(),
        )]
        .into(),
    )
    .with_group_fast_modes([(chat.clone(), FastMode::Disabled)].into());
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(directory),
        ClientRoutingScope::restricted(
            vec![
                RoutingGroupSnapshot::new(images.clone(), "Images".into()),
                RoutingGroupSnapshot::new(chat.clone(), "Chat".into()),
            ],
            [images, chat].into(),
            [provider].into(),
        )
        .unwrap(),
    ));
    assert!(scope.allows_model(&shared, "chat-model"));
    assert!(scope.allows(&other));
    let selected = scope.for_feature(GroupFeature::ImageGeneration).unwrap();
    assert!(!selected.allows(&other));
    assert!(!selected.excluded_by_client_groups(&other));
    assert!(selected.allows_model(&shared, "image-model"));
    assert!(!selected.allows_model(&shared, "chat-model"));
    assert!(!selected.allows_unidentified_model(&shared));
    assert!(selected.groups_deny_model(Some("chat-model")));
    assert_eq!(
        selected.fast_mode_for_account(&shared, "image-model"),
        FastMode::Default
    );
    assert_eq!(
        scope.fast_mode_for_account(&shared, "image-model"),
        FastMode::Disabled
    );
    assert_eq!(selected.routing_snapshot(), scope.routing_snapshot());
    assert!(
        !selected
            .restricted_to_accounts(&[other.clone()].into())
            .allows(&other)
    );
}
