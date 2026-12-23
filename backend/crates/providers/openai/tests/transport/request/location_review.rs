//! Location overrides preserve historical dates and unrelated client context.

use provider_openai::transport::{
    CodexRequestContext,
    profile::CodexRequestLocation,
    protocol::responses::CodexResponsesRequest,
    qx_application::{apply_response_headers, project_response_request},
};

use super::*;

fn west_coast() -> CodexRequestLocation {
    serde_json::from_value(json!({
        "country": "US", "region": "California", "city": "Los Angeles",
        "timezone": "America/Los_Angeles"
    }))
    .unwrap()
}

fn encode(body: Value, location: &CodexRequestLocation) -> CodexResponsesRequest {
    let generate = request(body.as_object().unwrap().clone());
    let mut encoded = encode_generate_request(&generate, "gpt-test", location).unwrap();
    assert_eq!(
        generate.protocol_payload().body(),
        body.as_object().unwrap()
    );
    encoded.client_api_key_id = Some("key-location-review".to_owned());
    encoded
}

fn context(request_id: &str) -> CodexRequestContext<'_> {
    use gateway_core::account::ProviderAccountId;
    static ACCOUNT: std::sync::LazyLock<ProviderAccountId> =
        std::sync::LazyLock::new(|| ProviderAccountId::new("acct_location_review").unwrap());
    let mut selected = CodexRequestContext::auxiliary(
        "Bearer synthetic-token",
        Some("account-location-review"),
        request_id,
        Some("installation-location-review"),
    );
    selected.provider_account_id = Some(&ACCOUNT);
    selected
}

fn scoped_thread(request: &CodexResponsesRequest, request_id: &str) -> String {
    let mut headers = reqwest::header::HeaderMap::new();
    apply_response_headers(&mut headers, request, context(request_id)).unwrap();
    headers["thread-id"].to_str().unwrap().to_owned()
}

fn environment(text: &str) -> Value {
    json!({
        "role": "user",
        "content": [{"type": "input_text", "text": text}],
        "internal_chat_message_metadata_passthrough": {
            "content_item_kinds": ["environments.environment_context"]
        }
    })
}

#[test]
fn desktop_time_context_respects_role_and_content_kind() {
    let time = "<codex_apps_client_time_context><current_date>2000-01-01</current_date><timezone>UTC</timezone><epoch>946684800</epoch></codex_apps_client_time_context>";
    let desktop = json!({
        "role": "developer",
        "content": [{"type": "input_text", "text": time}],
        "internal_chat_message_metadata_passthrough": {
            "content_item_kinds": ["additional_content.codex_apps_client_time_context"]
        }
    });
    let mut wrong_kind = desktop.clone();
    wrong_kind["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
        json!(["user.text"]);
    let mut wrong_role = desktop.clone();
    wrong_role["role"] = json!("user");
    let body = json!({"input": [desktop, wrong_kind, wrong_role]});
    let encoded = encode(body.clone(), &west_coast());
    let rewritten = encoded.body()["input"][0]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(rewritten.contains("<timezone>America/Los_Angeles</timezone>"));
    assert!(rewritten.contains("<epoch>946684800</epoch>"));
    assert!(rewritten.contains("<current_date>2000-01-01</current_date>"));
    assert_eq!(encoded.body()["input"][1], body["input"][1]);
    assert_eq!(encoded.body()["input"][2], body["input"][2]);
}

#[test]
fn disabled_location_preserves_environment_and_explicit_search_location() {
    use provider_openai::transport::request::encode_generate_request_with_location;
    let body = json!({
        "input": [environment("<environment_context><current_date>2000-01-01</current_date><timezone>UTC</timezone></environment_context>")],
        "tools": [
            {"type": "web_search", "user_location": {"city": "London", "future_field": 1}},
            {"type": "web_search_preview"}
        ]
    });
    let generate = request(body.as_object().unwrap().clone());
    let disabled = encode_generate_request_with_location(&generate, "gpt-test", None).unwrap();
    assert_eq!(disabled.body()["input"], body["input"]);
    assert_eq!(disabled.body()["tools"], body["tools"]);
    assert_eq!(
        generate.protocol_payload().body(),
        body.as_object().unwrap()
    );
    let enabled = encode_generate_request(&generate, "gpt-test", &west_coast()).unwrap();
    assert_eq!(
        enabled.body()["tools"][0]["user_location"]["city"],
        "Los Angeles"
    );
    let disabled_again =
        encode_generate_request_with_location(&generate, "gpt-test", None).unwrap();
    assert_eq!(disabled.body(), disabled_again.body());
    assert!(!gateway_core::routing::RequestTuning::default().openai_location_override_enabled);
}

#[test]
fn current_search_policy_replaces_explicit_locations_and_fills_missing_ones() {
    for kind in [
        "web_search",
        "web_search_preview",
        "web_search_preview_2025_03_11",
    ] {
        for supplied in [
            None,
            Some(Value::Null),
            Some(json!({
                "type": "approximate", "country": "GB", "city": "London",
                "timezone": "Europe/London", "future_location_field": "preserve?"
            })),
        ] {
            let mut tool = json!({"type": kind, "search_context_size": "low"});
            if let Some(location) = supplied {
                tool["user_location"] = location;
            }
            let encoded = encode(json!({"input": "hello", "tools": [tool]}), &west_coast());
            assert_eq!(
                encoded.body()["tools"][0],
                json!({
                    "type": kind,
                    "search_context_size": "low",
                    "user_location": {
                        "type": "approximate", "country": "US", "region": "California",
                        "city": "Los Angeles", "timezone": "America/Los_Angeles"
                    }
                })
            );
        }
    }
}

#[test]
fn location_does_not_invent_search_tools_or_rewrite_quoted_user_content() {
    let text = "Explain this: <environment_context><current_date>2000-01-01</current_date><timezone>UTC</timezone></environment_context>";
    let bodies = [
        json!({"input": text}),
        json!({"input": [{"role": "user", "content": [{"type": "input_text", "text": text}]}]}),
        json!({"input": "hello", "tools": [
            {"type": "function", "name": "web_search", "user_location": {"city": "London"}},
            {"type": "image_generation", "user_location": {"city": "Paris"}}
        ]}),
    ];
    for body in bodies {
        let encoded = encode(body.clone(), &west_coast());
        let expected_input = if let Some(text) = body["input"].as_str() {
            json!([{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}])
        } else {
            body["input"].clone()
        };
        assert_eq!(encoded.body()["input"], expected_input);
        assert_eq!(encoded.body().get("tools"), body.get("tools"));
    }
}

#[test]
fn unclassified_environment_is_aligned_but_explicit_kinds_remain_positional() {
    let text = "<environment_context><timezone>UTC</timezone><nested><timezone>UTC</timezone></nested></environment_context>";
    for metadata in [
        None,
        Some(json!({"create_time": 123})),
        Some(json!({"content_item_kinds": null})),
    ] {
        let mut item = json!({"role": "user", "content": [{"type": "input_text", "text": text}]});
        if let Some(metadata) = metadata {
            item["internal_chat_message_metadata_passthrough"] = metadata;
        }
        let encoded = encode(json!({"input": [item]}), &west_coast());
        assert_eq!(
            encoded.body()["input"][0]["content"][0]["text"],
            text.replacen(
                "<timezone>UTC</timezone>",
                "<timezone>America/Los_Angeles</timezone>",
                1
            )
        );
    }
    for kinds in [
        json!([]),
        json!(["user.text"]),
        json!([null, "environments.environment_context", "user.text"]),
    ] {
        let parts = vec![json!({"type": "input_text", "text": text}); 3];
        let body = json!({"input": [{"role": "user", "content": parts,
            "internal_chat_message_metadata_passthrough": {"content_item_kinds": kinds}}]});
        let encoded = encode(body.clone(), &west_coast());
        for index in 0..3 {
            let actual = &encoded.body()["input"][0]["content"][index]["text"];
            if kinds.get(index).and_then(Value::as_str) == Some("environments.environment_context")
            {
                assert_ne!(actual, text);
            } else {
                assert_eq!(actual, text);
            }
        }
        assert_eq!(
            encoded.body()["input"][0]["internal_chat_message_metadata_passthrough"],
            body["input"][0]["internal_chat_message_metadata_passthrough"]
        );
    }
}

#[test]
fn marked_environment_rewrites_timezone_and_preserves_date_in_valid_user_xml() {
    let text = "<environment_context><current_date>2000-01-01</current_date><timezone>UTC</timezone><cwd>/synthetic/work</cwd><epoch>946684800</epoch></environment_context>";
    let mut assistant = environment(text);
    assistant["role"] = json!("assistant");
    let invalid = environment("<environment_context><timezone>UTC</environment_context>");
    let body = json!({"input": [environment(text), assistant, invalid], "epoch": 946684800});
    let location = west_coast();
    let encoded = encode(body.clone(), &location);
    let text = encoded.body()["input"][0]["content"][0]["text"]
        .as_str()
        .unwrap();
    let document = roxmltree::Document::parse(text).unwrap();
    let field = |name: &str| {
        document
            .root_element()
            .children()
            .find(|node| node.has_tag_name(name))
            .unwrap()
            .text()
            .unwrap()
    };
    assert_eq!(field("current_date"), "2000-01-01");
    assert_eq!(field("timezone"), "America/Los_Angeles");
    assert_eq!(field("cwd"), "/synthetic/work");
    assert_eq!(field("epoch"), "946684800");
    assert_eq!(encoded.body()["epoch"], 946684800);
    assert_eq!(encoded.body()["input"][1], body["input"][1]);
    assert_eq!(encoded.body()["input"][2], body["input"][2]);
}

#[test]
fn unmarked_plain_chat_keeps_its_thread_across_location_configuration_changes() {
    let body = json!({"input": "hello", "instructions": "be concise"});
    let east = encode(body.clone(), &Default::default());
    let west = encode(body, &west_coast());
    assert_eq!(east.body(), west.body());
    assert_eq!(
        scoped_thread(&east, "request-a"),
        scoped_thread(&west, "request-b")
    );
}

#[test]
fn unmarked_search_thread_is_repeatable_but_changes_with_configured_location() {
    let body = json!({"input": "hello", "tools": [{"type": "web_search"}]});
    let east = encode(body.clone(), &Default::default());
    let west = encode(body, &west_coast());
    assert_eq!(
        scoped_thread(&east, "request-a"),
        scoped_thread(&east, "request-b")
    );
    assert_ne!(
        scoped_thread(&east, "request-a"),
        scoped_thread(&west, "request-a")
    );
}

#[test]
fn explicit_identity_keeps_thread_stable_when_search_location_changes() {
    for marker in [
        "conversation_id",
        "session_id",
        "thread_id",
        "prompt_cache_key",
    ] {
        let mut body = json!({"input": "hello", "tools": [{"type": "web_search"}]});
        body[marker] = json!("stable-client-marker");
        let east = encode(body.clone(), &Default::default());
        let west = encode(body, &west_coast());
        assert_ne!(east.body()["tools"], west.body()["tools"]);
        assert_eq!(
            scoped_thread(&east, "request-a"),
            scoped_thread(&west, "request-b"),
            "{marker}"
        );
    }
}

#[test]
fn current_overwrite_policy_collapses_location_only_differences_within_one_owner() {
    let make = |city| {
        encode(
            json!({
                "input": "hello",
                "tools": [{"type": "web_search", "user_location": {"city": city}}]
            }),
            &west_coast(),
        )
    };
    let london = make("London");
    let mut tokyo = make("Tokyo");
    assert_eq!(london.body(), tokyo.body());
    assert_eq!(
        scoped_thread(&london, "request-a"),
        scoped_thread(&tokyo, "request-b")
    );
    tokyo.client_api_key_id = Some("different-key".to_owned());
    assert_ne!(
        scoped_thread(&london, "request-a"),
        scoped_thread(&tokyo, "request-b")
    );
}

#[test]
fn current_unmarked_thread_changes_when_an_encoded_environment_crosses_a_date_boundary() {
    // Fixed post-encoding dates exercise the real hash without changing the process clock
    // or adding a clock override to production code.
    let make = |date| {
        let encoded = encode(
            json!({"input": [environment(
                "<environment_context><current_date>2000-01-01</current_date><timezone>UTC</timezone></environment_context>"
            )]}),
            &west_coast(),
        );
        let mut body = encoded.body().clone();
        body["input"][0]["content"][0]["text"] = json!(format!(
            "<environment_context><current_date>{date}</current_date><timezone>America/Los_Angeles</timezone></environment_context>"
        ));
        let mut fixture = CodexResponsesRequest::from_body(body);
        fixture.client_api_key_id = encoded.client_api_key_id;
        fixture
    };
    let today = make("2026-09-15");
    let tomorrow = make("2026-09-16");
    assert_ne!(
        scoped_thread(&today, "request-a"),
        scoped_thread(&tomorrow, "request-b")
    );

    let retry = project_response_request(&today, context("request-a"));
    assert_eq!(
        scoped_thread(&today, "request-a"),
        scoped_thread(&retry, "retry")
    );
    let mut other_account = context("retry");
    other_account.account_id = Some("another-account");
    let mut headers = reqwest::header::HeaderMap::new();
    apply_response_headers(&mut headers, &retry, other_account).unwrap();
    assert_eq!(
        scoped_thread(&retry, "retry"),
        headers["thread-id"].to_str().unwrap()
    );
    let another = gateway_core::account::ProviderAccountId::new("acct_other").unwrap();
    other_account.provider_account_id = Some(&another);
    apply_response_headers(&mut headers, &retry, other_account).unwrap();
    assert_ne!(
        scoped_thread(&retry, "retry"),
        headers["thread-id"].to_str().unwrap()
    );
    assert!(retry.prompt_cache_key().is_none());
}

#[test]
fn current_first_user_fallback_cannot_distinguish_prompts_after_the_same_environment() {
    let make = |prompt| {
        encode(
            json!({"input": [
                environment("<environment_context><timezone>UTC</timezone></environment_context>"),
                {"role": "user", "content": prompt}
            ]}),
            &west_coast(),
        )
    };
    let first = make("first independent question");
    let second = make("different independent question");
    assert_ne!(first.body()["input"], second.body()["input"]);
    assert_eq!(
        scoped_thread(&first, "request-a"),
        scoped_thread(&second, "request-b")
    );
}
