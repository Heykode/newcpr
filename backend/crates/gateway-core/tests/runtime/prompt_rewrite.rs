//! 相同规则复用编译快照，更新不改变已在途计划。
use super::*;

fn configured(version: u64, replacement: &str) -> SnapshotFacts {
    let rules = serde_json::from_value(serde_json::json!([{"name":"Frozen","matchMode":"regex","pattern":"Old","replacement":replacement}])).unwrap();
    SnapshotFacts::new(
        revision(version),
        revision(version),
        SnapshotSettingsFacts::new(3, 0, "smart", BTreeMap::new(), None, None)
            .with_prompt_rewrite_rules(rules),
        vec![],
        vec![],
        vec![SnapshotProviderAccountFacts::new(
            ProviderAccountId::new("acct_fixture").unwrap(),
            "audit",
        )],
        vec![],
    )
}
fn selected(
    snapshot: &RuntimeSnapshot,
) -> Arc<gateway_core::settings::prompt_rewrite::ProviderPromptRules> {
    use gateway_core::operation::{GenerateRequest, Operation, ProtocolPayload};
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            serde_json::json!({"input":"user"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap(),
    ));
    snapshot
        .plan_provider_endpoint(
            &ProviderKind::new("audit").unwrap(),
            None,
            &operation,
            snapshot.all_account_scope(),
            &Default::default(),
        )
        .unwrap()
        .prompt_rewrite_rules(&ProviderKind::new("audit").unwrap())
        .unwrap()
}
#[test]
fn prompt_rules_reuse_compiled_snapshot_and_freeze_inflight_plans() {
    block_on(async {
        let store = Arc::new(TestSnapshotStore::new(Ok(configured(1, "First"))));
        let compiler = Arc::new(compiler(store.clone()));
        let handle = RuntimeSnapshotHandle::new(compiler.compile().await.unwrap());
        let original = selected(&handle.acquire().unwrap());
        let publisher = RuntimeSnapshotPublisher::new(
            compiler,
            handle.clone(),
            Arc::new(TestSnapshotSubscriptions::default()),
        );
        for (version, value) in [(2, "First"), (3, "Second")] {
            *store.facts.lock().unwrap() = Ok(configured(version, value));
            *store.current_revision.lock().unwrap() = Ok(revision(version));
            publisher.publish_committed(revision(version)).await;
            let current = selected(&handle.acquire().unwrap());
            assert_eq!(Arc::ptr_eq(&original, &current), value == "First");
            assert_eq!(
                current.replace_prefix("Old instruction"),
                Some(format!("{value} instruction"))
            );
        }
        assert_eq!(
            original.replace_prefix("Old instruction").as_deref(),
            Some("First instruction")
        );
    });
}
