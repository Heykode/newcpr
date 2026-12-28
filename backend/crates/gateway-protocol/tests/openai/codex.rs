use gateway_protocol::openai::codex::{
    client_request_ids, codex_responses_request_semantics_with_continuation,
    reasoning_effort_override,
};
use gateway_protocol::openai::{
    WEBSOCKET_FRAME_CONTEXT_KEY, codex_responses_request_semantics, codex_session_id,
    codex_thread_id,
};
use serde_json::{Map, Value, json};

#[test]
fn codex_session_should_prefer_the_connection_identity_over_body_metadata() {
    let body = object(
        json!({"session_id":"body-session", "client_metadata":{"session_id":"metadata-session"}}),
    );
    let context = object(
        json!({"session_id":" root-session ", "turn_metadata":"{\"session_id\":\"turn-session\"}"}),
    );
    assert_eq!(
        codex_session_id(&body, &context).as_deref(),
        Some("root-session")
    );
}

#[test]
fn codex_session_should_accept_explicit_metadata_and_ignore_unrelated_ids() {
    for (body, context) in [
        (json!({"session_id":"root"}), json!({})),
        (json!({"client_metadata":{"session_id":"root"}}), json!({})),
        (
            json!({"client_metadata":{"x-codex-turn-metadata":"{\"session_id\":\"root\"}"}}),
            json!({}),
        ),
        (
            json!({}),
            json!({"turn_metadata":"{\"session_id\":\"root\"}"}),
        ),
        (json!({"context":{"session_id":"root"}}), json!({})),
    ] {
        assert_eq!(
            codex_session_id(&object(body), &object(context)).as_deref(),
            Some("root")
        );
    }
    for body in [
        json!({"session_id":" ", "thread_id":"child", "turn_id":"turn", "id":"request"}),
        json!({"client_metadata":{"x-codex-turn-metadata":"invalid JSON"}}),
    ] {
        assert!(codex_session_id(&object(body), &Map::new()).is_none());
    }
}

#[test]
fn codex_thread_should_use_explicit_identity_and_never_guess_from_other_ids() {
    for (body, context, expected) in [
        (
            json!({"thread_id":"body", "client_metadata":{"thread_id":"metadata"}}),
            json!({"thread_id":" child "}),
            Some("child"),
        ),
        (
            json!({"thread_id":"body", "client_metadata":{"thread_id":"metadata"}}),
            json!({}),
            Some("body"),
        ),
        (
            json!({"client_metadata":{"thread_id":"metadata"}}),
            json!({}),
            Some("metadata"),
        ),
        (
            json!({"client_metadata":{"x-codex-turn-metadata":"{\"thread_id\":\"metadata-thread\"}"}}),
            json!({}),
            Some("metadata-thread"),
        ),
        (
            json!({"turnMetadata":"{\"thread_id\":\"body-turn\"}"}),
            json!({"turn_metadata":"{\"thread_id\":\"header-turn\"}"}),
            Some("header-turn"),
        ),
        (
            json!({"context":{"thread_id":"context-thread"}}),
            json!({}),
            Some("context-thread"),
        ),
        (
            json!({"thread_id":" ", "session_id":"root", "turn_id":"turn", "agent_name":"agent"}),
            json!({}),
            None,
        ),
        (
            json!({"client_metadata":{"x-codex-turn-metadata":"invalid JSON"}}),
            json!({}),
            None,
        ),
    ] {
        assert_eq!(
            codex_thread_id(&object(body), &object(context)).as_deref(),
            expected
        );
    }
}

#[test]
fn codex_semantics_should_use_protocol_context_before_body_metadata() {
    let body = json!({
        "model": "grok-4.5",
        "reasoning": {"effort": " xhigh "},
        "client_metadata": {
            "x-codex-turn-metadata": "{\"request_kind\":\"review\"}"
        },
        "input": [
            {"type": "message", "role": "user", "content": "history"},
            {"type": "compaction_trigger"}
        ]
    });
    let body = object(body);
    let context = Map::from_iter([(
        "turn_metadata".to_owned(),
        json!(
            "{\"request_kind\":\"compaction\",\"subagent_kind\":\"compact\",\"reasoning_effort\":\"ultra\"}"
        ),
    )]);

    let semantics = codex_responses_request_semantics(&body, &context);

    assert_eq!(semantics.reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(semantics.request_kind.as_deref(), Some("compaction"));
    assert_eq!(semantics.subagent_kind.as_deref(), Some("compact"));
    assert_eq!(semantics.reasoning_preset, None);
    assert!(semantics.compact);
}

#[test]
fn client_turn_follows_frame_metadata_and_accepts_replayed_compaction_items() {
    let body = object(json!({
        "client_metadata":{"x-codex-turn-metadata":json!({
            "request_kind":" turn ", "session_id":"session", "thread_id":"thread", "turn_id":"turn"
        }).to_string()},
        "input":[
            {"type":"compaction","encrypted_content":"history"},
            {"type":"configuration_update","reasoning":{"effort":"low"}},
            {"type":"message","role":"user","content":"compaction_trigger"}
        ]
    }));
    for (frame, expected_kind, expected_turn) in [
        (false, "compaction", None),
        (true, "turn", Some(("thread".to_owned(), "turn".to_owned()))),
    ] {
        let context = object(json!({
            (WEBSOCKET_FRAME_CONTEXT_KEY):frame,
            "turn_metadata":r#"{"session_id":"opening","request_kind":"compaction"}"#
        }));
        let semantics = codex_responses_request_semantics(&body, &context);
        assert_eq!(semantics.request_kind.as_deref(), Some(expected_kind));
        assert_eq!(semantics.compact, !frame);
        assert_eq!(semantics.reasoning_effort.as_deref(), Some("low"));
        assert_eq!(
            client_request_ids(&body, &context),
            (Some("session".into()), expected_turn)
        );
    }
}

#[test]
fn websocket_preset_follows_each_frame_independently_of_the_request_effort() {
    let context = object(json!({
        (WEBSOCKET_FRAME_CONTEXT_KEY): true,
        "turn_metadata": r#"{"reasoning_effort":"xhigh"}"#
    }));
    for (selected, update, expected_effort, expected_preset) in [
        ("ultra", None, "xhigh", Some("ultra")),
        (
            "persistent",
            Some("disabled"),
            "disabled",
            Some("persistent"),
        ),
        ("xhigh", Some("xhigh"), "xhigh", None),
        ("ultra", Some("max"), "max", Some("ultra")),
        ("future", None, "xhigh", None),
    ] {
        let input = update
            .map(|effort| json!({"type":"configuration_update","reasoning":{"effort":effort}}));
        let body = object(json!({
            "previous_response_id": "resp_previous",
            "reasoning": {"effort": "xhigh"},
            "input": input.as_slice(),
            "client_metadata": {
                "x-codex-turn-metadata": json!({"reasoning_effort":selected}).to_string()
            }
        }));
        let semantics = codex_responses_request_semantics(&body, &context);
        assert_eq!(semantics.reasoning_effort.as_deref(), Some(expected_effort));
        assert_eq!(semantics.reasoning_preset, expected_preset, "{selected}");
    }
}

#[test]
fn request_effort_and_message_history_do_not_imply_a_preset() {
    for effort in ["disabled", "xhigh", "max"] {
        let body = object(json!({
            "reasoning": {"effort": effort},
            "input": [{
                "role": "developer",
                "content": [{
                    "type": "input_text",
                    "text": "<multi_agent_mode>Proactive multi-agent delegation is active.</multi_agent_mode>"
                }]
            }]
        }));
        let semantics = codex_responses_request_semantics(&body, &Map::new());
        assert_eq!(semantics.reasoning_effort.as_deref(), Some(effort));
        assert_eq!(semantics.reasoning_preset, None);
    }
}

#[test]
fn codex_semantics_observes_numeric_effort_without_mutating_the_request() {
    for (effort, expected) in [
        (json!(0), Some("0")),
        (json!(32768), Some("32768")),
        (json!(" high "), Some("high")),
        (json!(-1), None),
        (json!(1.5), None),
        (json!(null), None),
        (json!({"budget": 32768}), None),
    ] {
        let body = object(json!({"reasoning": {"effort": effort}}));
        let original = body.clone();
        let semantics = codex_responses_request_semantics(&body, &Map::new());
        assert_eq!(semantics.reasoning_effort.as_deref(), expected);
        assert_eq!(body, original);
    }
}

#[test]
fn null_metadata_allows_aliases_but_explicit_empty_strings_suppress_the_turn() {
    for (header, primary, expected_kind) in [
        (json!(null), json!(null), Some("turn")),
        (json!(null), json!(""), None),
        (json!(" "), json!(null), None),
    ] {
        let context = object(json!({"turn_metadata":header}));
        let body = object(json!({
            "turnMetadata":primary,
            "turn_metadata":r#"{"request_kind":"turn","thread_id":"thread","turn_id":"turn"}"#
        }));
        let semantics = codex_responses_request_semantics(&body, &context);
        assert_eq!(semantics.request_kind.as_deref(), expected_kind);
        assert_eq!(
            client_request_ids(&body, &context).1.is_some(),
            expected_kind.is_some()
        );
    }
}

fn object(value: Value) -> Map<String, Value> {
    let Value::Object(object) = value else {
        panic!("test value must be an object");
    };
    object
}

#[test]
fn shared_semantics_keep_numeric_overrides_distinct_from_observation_text() {
    let previous = json!(7);
    for (items, expected) in [
        (json!([]), Some(json!(7))),
        (
            json!([{"type":"configuration_update","reasoning":{"effort":5}}]),
            Some(json!(5)),
        ),
        (json!([{"type":"configuration_update"}]), None),
    ] {
        let body = object(json!({
            "previous_response_id":"resp_previous",
            "input":items
        }));
        let (facts, value) =
            gateway_protocol::openai::codex::semantics_and_override(&body, None, Some(&previous));
        assert_eq!(value, expected.as_ref());
        assert_eq!(
            facts.reasoning_effort,
            expected.map(|number| number.to_string())
        );
    }
}

#[test]
fn empty_update_clears_history_and_inheritance_without_hiding_compaction() {
    for (first, last) in [
        (" compaction_trigger ", "configuration_update"),
        ("configuration_update", "compaction_trigger"),
    ] {
        let body = object(json!({
            "client_metadata": {
                "session_id":"session","thread_id":"thread","turn_id":"turn",
                "x-codex-turn-metadata": r#"{"request_kind":"turn"}"#
            },
            "reasoning":{"effort":"medium"},
            "previous_response_id":"resp_previous",
            "input":[
                {"type":"configuration_update","reasoning":{"effort":"low"}},
                {"type":first},
                {"type":last}
            ]
        }));
        let semantics =
            codex_responses_request_semantics_with_continuation(&body, None, Some("high"));
        assert!(semantics.compact);
        assert_eq!(reasoning_effort_override(&body, Some(&json!("high"))), None);
        assert_eq!(semantics.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(
            client_request_ids(&body, &Map::new()),
            (Some("session".into()), None)
        );
    }
}

#[test]
fn reasoning_effort_should_follow_the_latest_configuration_update() {
    for (input, previous_id, inherited, expected) in [
        (json!([]), None, None, "medium"),
        (json!([]), Some("resp_previous"), Some("high"), "high"),
        (json!([]), None, Some("high"), "medium"),
        (
            json!([{"type":"configuration_update","reasoning":{"effort":64}},{"type":"configuration_update"}]),
            Some("resp_previous"),
            Some("high"),
            "medium",
        ),
        (
            json!([
                {"type":"configuration_update","reasoning":{"effort":"high"}},
                {"type":"message","role":"user","content":"first turn"},
                {"type":"configuration_update","reasoning":{"effort":"low"}},
                {"type":"message","role":"user","content":"next turn"}
            ]),
            Some("resp_previous"),
            Some("max"),
            "low",
        ),
        (
            json!([{"type":"configuration_update","reasoning":{"effort":64}}]),
            None,
            None,
            "64",
        ),
        (
            json!([{"type":"configuration_update","reasoning":{"effort":" future-value "}}]),
            None,
            None,
            "future-value",
        ),
        (
            json!([{"type":"message","role":"user","reasoning":{"effort":"high"},
                "content":"configuration_update: high"}]),
            None,
            None,
            "medium",
        ),
    ] {
        let body = object(json!({
            "reasoning":{"effort":"medium"},
            "input":input,
            "previous_response_id":previous_id,
        }));
        let original = body.clone();
        let semantics =
            gateway_protocol::openai::codex::codex_responses_request_semantics_with_continuation(
                &body, None, inherited,
            );
        assert_eq!(semantics.reasoning_effort.as_deref(), Some(expected));
        assert_eq!(body, original);
    }
}

#[test]
fn account_session_metadata_wins_over_cache_routing_without_changing_transport_identity() {
    use gateway_protocol::openai::{
        codex_account_session_id, codex_account_thread_id, codex_turn_id,
    };
    let context = object(
        json!({"session_id":"cache-route","thread_id":"connection-thread", "turn_metadata":"{\"session_id\":\"connection-session\",\"thread_id\":\"connection-child\"}"}),
    );
    for (body, session, thread) in [
        (
            json!({"client_metadata":{"session_id":"frame-session","thread_id":"frame-child","turn_id":"frame-turn"}, "turn_metadata":"{\"session_id\":\"metadata-session\"}"}),
            "frame-session",
            "frame-child",
        ),
        (
            json!({"turn_metadata":"{\"session_id\":\"metadata-session\",\"thread_id\":\"metadata-child\"}"}),
            "metadata-session",
            "metadata-child",
        ),
        (
            json!({"session_id":"body-session"}),
            "connection-session",
            "connection-child",
        ),
    ] {
        let body = object(body);
        assert_eq!(
            codex_account_session_id(&body, &context).as_deref(),
            Some(session)
        );
        assert_eq!(
            codex_account_thread_id(&body, &context).as_deref(),
            Some(thread)
        );
        assert_eq!(
            codex_session_id(&body, &context).as_deref(),
            Some("cache-route")
        );
        if body.contains_key("client_metadata") {
            assert_eq!(
                codex_turn_id(&body, &context).as_deref(),
                Some("frame-turn")
            );
        }
    }
    assert!(
        codex_account_session_id(
            &object(json!({"prompt_cache_key":"hint","thread_id":"child","turn_id":"turn"})),
            &Map::new()
        )
        .is_none()
    );
}

#[test]
fn reasoning_effort_should_observe_unsigned_numbers_without_changing_the_body() {
    for (effort, expected) in [
        (json!(0), Some("0")),
        (json!(64), Some("64")),
        (json!(u64::MAX), Some("18446744073709551615")),
        (json!(" high "), Some("high")),
        (json!(-1), None),
        (json!(1.5), None),
        (json!(true), None),
        (json!(null), None),
    ] {
        let body = object(json!({"reasoning":{"effort":effort}}));
        let semantics = codex_responses_request_semantics(&body, &Map::new());
        assert_eq!(semantics.reasoning_effort.as_deref(), expected);
        assert_eq!(body["reasoning"]["effort"], effort);
    }
}

#[test]
fn empty_authoritative_turn_metadata_does_not_fall_back_to_body_aliases() {
    for (context, body) in [
        (
            json!({"turn_metadata":""}),
            json!({"turnMetadata":"{\"request_kind\":\"review\"}"}),
        ),
        (
            json!({"turn_metadata":" "}),
            json!({"turnMetadata":"{\"request_kind\":\"review\"}"}),
        ),
        (
            json!({}),
            json!({"turnMetadata":"","turn_metadata":"{\"request_kind\":\"review\"}"}),
        ),
    ] {
        let semantics = codex_responses_request_semantics(&object(body), &object(context));
        assert_eq!(semantics.request_kind, None);
    }
}

#[test]
fn request_observation_classifies_prewarm_from_generate() {
    for (generate, request_kind, expected_kind) in [
        (Some(json!(false)), None, Some("prewarm")),
        (Some(json!(false)), Some("prewarm"), Some("prewarm")),
        (Some(json!(false)), Some("review"), Some("prewarm")),
        (Some(json!(false)), Some("turn"), Some("prewarm")),
        (Some(json!(false)), Some("compaction"), Some("prewarm")),
        (Some(json!(null)), Some("turn"), Some("turn")),
        (Some(json!("false")), Some("turn"), Some("turn")),
        (Some(json!(true)), Some("prewarm"), None),
        (None, Some("prewarm"), None),
        (Some(json!(null)), Some("prewarm"), None),
        (Some(json!("false")), Some("prewarm"), None),
        (None, Some("review"), Some("review")),
        (None, None, None),
    ] {
        let mut body = object(json!({
            "model":"gpt-test",
            "input":"hello",
            "store":false,
            "client_metadata":{"session_id":"session","thread_id":"thread","turn_id":"turn"}
        }));
        if let Some(generate) = generate {
            body.insert("generate".to_owned(), generate);
        }
        let context = Map::from_iter([(
            "turn_metadata".to_owned(),
            Value::String(
                json!({"request_kind": request_kind, "subagent_kind": "worker"}).to_string(),
            ),
        )]);
        let observation = codex_responses_request_semantics(&body, &context);

        assert_eq!(
            observation.request_kind.as_deref(),
            expected_kind,
            "generate={:?}, request_kind={request_kind:?}",
            body.get("generate"),
        );
        assert_eq!(observation.subagent_kind.as_deref(), Some("worker"));
        assert_eq!(observation.compact, request_kind == Some("compaction"));
        let (session, turn) = client_request_ids(&body, &context);
        assert_eq!(session.is_some(), expected_kind != Some("prewarm"));
        assert_eq!(turn.is_some(), expected_kind == Some("turn"));
    }
}

#[test]
fn only_collaboration_children_match_subagent_policy() {
    use gateway_protocol::openai::codex::collaboration_subagent_requested;

    let context = object(json!({}));
    for (kind, expected) in [
        ("thread_spawn", true),
        ("collab_spawn", true),
        ("review", false),
        ("compact", false),
        ("guardian", false),
        ("future", false),
    ] {
        let body = object(json!({"input": [{"type":"function_call", "name":"spawn_agent"}]}));
        assert!(!collaboration_subagent_requested(&body, &context, |_| None));
        let metadata = json!({"subagent_kind": kind}).to_string();
        assert_eq!(
            collaboration_subagent_requested(&body, &context, |name| (name
                == "x-codex-turn-metadata")
                .then_some(metadata.as_str())),
            expected
        );
        assert_eq!(
            collaboration_subagent_requested(&body, &context, |name| (name == "x-openai-subagent")
                .then_some(kind)),
            expected
        );
        let body = object(json!({"client_metadata": {"x-openai-subagent": kind}}));
        assert_eq!(
            collaboration_subagent_requested(&body, &context, |_| None),
            expected
        );
    }
}

#[test]
fn guardian_identity_requires_complete_unambiguous_original_source() {
    use gateway_protocol::openai::{
        CodexGuardianRole, WEBSOCKET_FRAME_CONTEXT_KEY, capture_codex_guardian_identity,
        codex_guardian_role,
    };
    let review = json!({"thread_source":"guardian_review"}).to_string();
    let classifier = json!({"thread_source":"guardian_classifier"}).to_string();
    for (turn, expected) in [
        (review.clone(), Some(CodexGuardianRole::Reviewer)),
        (classifier.clone(), Some(CodexGuardianRole::Classifier)),
        (
            json!({"turn_trigger":"guardian_housekeeper"}).to_string(),
            Some(CodexGuardianRole::Housekeeper),
        ),
        (
            "{\"thread_source\":\"guardian_review\",\"thread_source\":\"guardian_classifier\"}"
                .into(),
            None,
        ),
        (
            json!({"thread_source":"guardian_review","turn_trigger":"guardian_classifier"})
                .to_string(),
            None,
        ),
    ] {
        let body = object(
            json!({"client_metadata":{"x-openai-subagent":"guardian","x-codex-turn-metadata":turn}}),
        );
        let mut context = Map::new();
        capture_codex_guardian_identity(&body, &mut context, None, false);
        assert_eq!(codex_guardian_role(&body, &context), expected);
    }
    let body = object(
        json!({"client_metadata":{"x-openai-subagent":"guardian","x-codex-turn-metadata":review}}),
    );
    for (websocket, ambiguous, expected) in [
        (false, false, None),
        (false, true, None),
        (true, false, Some(CodexGuardianRole::Reviewer)),
    ] {
        let mut context = object(json!({"subagent":"guardian","turn_metadata":classifier}));
        context.insert(WEBSOCKET_FRAME_CONTEXT_KEY.into(), json!(websocket));
        capture_codex_guardian_identity(&body, &mut context, Some("classifier"), ambiguous);
        assert_eq!(codex_guardian_role(&body, &context), expected);
    }
    let body = object(json!({"client_metadata":{"x-openai-subagent":"guardian"}}));
    let mut context = object(json!({"turn_metadata":review}));
    capture_codex_guardian_identity(&body, &mut context, None, false);
    assert!(
        codex_guardian_role(&body, &context).is_none(),
        "do not combine two incomplete sources"
    );
}
