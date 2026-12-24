use super::reference_correlation;
use provider_openai::transport::{
    CodexRequestContext,
    protocol::responses::CodexResponsesRequest,
    qx_application::{apply_response_headers, project_response_request},
};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::json;

const INSTALLATION: &str = "f20f428a-d175-4e39-a53d-a2a18828053b";

fn request() -> CodexResponsesRequest {
    CodexResponsesRequest::from_body(
        json!({
            "model": "gpt-test",
            "input": "hello",
            "prompt_cache_key": "explicit-cache-key",
            "previous_response_id": "resp-original",
            "client_metadata": {
                "installation_id": INSTALLATION,
                "x-codex-installation-id": INSTALLATION,
                "x-codex-turn-state": "opaque-state",
                "x-codex-turn-metadata": "{\"turn_id\":\"original-turn\"}",
                "x-openai-subagent": "review",
                "ws_request_header_x-openai-internal-codex-responses-lite": "true",
                "unknown": {"preserve": true}
            }
        })
        .as_object()
        .unwrap()
        .clone(),
    )
}

fn context() -> CodexRequestContext<'static> {
    CodexRequestContext::auxiliary(
        "Bearer synthetic-token",
        Some("account-test"),
        "proxy-request",
        Some(INSTALLATION),
    )
}

fn assert_header(headers: &HeaderMap, name: &str, expected: &str) {
    let mapped;
    let expected = if matches!(
        name,
        "session-id"
            | "session_id"
            | "conversation_id"
            | "thread-id"
            | "x-client-request-id"
            | "x-codex-window-id"
            | "x-codex-parent-thread-id"
    ) {
        mapped = reference_correlation(None, INSTALLATION, expected);
        mapped.as_str()
    } else {
        expected
    };
    assert_eq!(headers[name], expected, "{name}");
    assert_eq!(headers.get_all(name).iter().count(), 1, "{name}");
}

#[test]
fn resolved_ids_override_passthrough_without_mutating_body_or_continuation() {
    let mut request = request();
    request.explicit_prompt_cache_key = true;
    request.client_session_id = Some("request-session".to_owned());
    request.client_thread_id = Some("request-thread".to_owned());
    request.client_conversation_id = Some("client-conversation".to_owned());
    request.local_conversation_id = Some("lc_local_only".to_owned());
    request.client_turn_id = Some("original-turn".to_owned());
    request.turn_state = Some("opaque-state".to_owned());
    request.responses_lite = Some("true".to_owned());
    request.memgen_request = Some("memory".to_owned());
    let body_before = request.body().clone();
    let mut context = context();
    context.session_id = Some("cpr-session");
    context.thread_id = Some("cpr-thread");
    context.client_request_id = Some("old-request");
    context.codex_window_id = Some("foreign:prefix:00042");
    let mut headers = HeaderMap::new();
    for name in [
        "session-id",
        "session_id",
        "thread-id",
        "x-client-request-id",
        "conversation_id",
        "x-codex-window-id",
    ] {
        headers.append(name, HeaderValue::from_static("passthrough-a"));
        headers.append(name, HeaderValue::from_static("passthrough-b"));
    }
    headers.insert(
        "x-codex-installation-id",
        HeaderValue::from_static(INSTALLATION),
    );
    for (name, value) in [
        ("x-codex-turn-state", "opaque-state"),
        ("x-codex-turn-metadata", "{\"turn_id\":\"original-turn\"}"),
        ("x-openai-subagent", "review"),
        ("x-openai-internal-codex-responses-lite", "true"),
        ("x-openai-memgen-request", "memory"),
        ("x-codex-parent-thread-id", "parent"),
        ("x-codex-turn-id", "original-turn"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    let original_headers = headers.clone();
    apply_response_headers(&mut headers, &request, context).unwrap();
    assert_header(&headers, "x-codex-installation-id", INSTALLATION);
    for (name, expected) in [
        ("session-id", "cpr-session"),
        ("session_id", "cpr-session"),
        ("thread-id", "cpr-thread"),
        ("x-client-request-id", "cpr-thread"),
        ("conversation_id", "cpr-thread"),
        ("x-codex-window-id", "foreign:prefix:00042"),
        ("x-codex-turn-state", "opaque-state"),
        ("x-codex-turn-metadata", "{\"turn_id\":\"original-turn\"}"),
        ("x-openai-subagent", "review"),
        ("x-openai-internal-codex-responses-lite", "true"),
        ("x-openai-memgen-request", "memory"),
        ("x-codex-parent-thread-id", "parent"),
        ("x-codex-turn-id", "original-turn"),
    ] {
        assert_header(&headers, name, expected);
    }
    let once = headers.clone();
    // Real transports rebuild from original request headers for each send.
    headers = original_headers;
    apply_response_headers(&mut headers, &request, context).unwrap();
    assert_eq!(headers, once);
    assert_eq!(request.body(), &body_before);
    assert!(request.explicit_prompt_cache_key);
    assert_eq!(request.prompt_cache_key(), Some("explicit-cache-key"));
    assert_eq!(
        request.local_conversation_id.as_deref(),
        Some("lc_local_only")
    );
    assert_eq!(request.client_turn_id.as_deref(), Some("original-turn"));
    assert_eq!(request.turn_state.as_deref(), Some("opaque-state"));
    assert_eq!(request.responses_lite.as_deref(), Some("true"));
    assert_eq!(request.memgen_request.as_deref(), Some("memory"));
}

#[test]
fn request_resolved_ids_and_conversation_are_ordered_fallbacks() {
    for (session, thread, conversation, expected_session, expected_thread) in [
        (Some("s"), Some("t"), Some("c"), Some("s"), Some("t")),
        (None, None, Some("c"), Some("c"), Some("c")),
        (Some("s"), None, None, Some("s"), Some("s")),
        (None, Some("t"), None, None, Some("t")),
    ] {
        let mut request = request();
        request.client_session_id = session.map(str::to_owned);
        request.client_thread_id = thread.map(str::to_owned);
        request.client_conversation_id = conversation.map(str::to_owned);
        let mut headers = HeaderMap::new();
        apply_response_headers(&mut headers, &request, context()).unwrap();
        for name in ["session-id", "session_id"] {
            assert_eq!(
                headers.get(name).map(|value| value.to_str().unwrap()),
                expected_session
                    .map(|v| reference_correlation(None, INSTALLATION, v))
                    .as_deref()
            );
        }
        assert_eq!(
            headers
                .get("thread-id")
                .map(|value| value.to_str().unwrap()),
            expected_thread
                .map(|v| reference_correlation(None, INSTALLATION, v))
                .as_deref()
        );
        assert_eq!(
            headers
                .get("conversation_id")
                .map(|value| value.to_str().unwrap()),
            conversation
                .and(expected_thread)
                .map(|v| reference_correlation(None, INSTALLATION, v))
                .as_deref()
        );
    }
}

#[test]
fn absent_authority_removes_passthrough_ids_without_exporting_local_anchor() {
    let mut request = request();
    request.local_conversation_id = Some("lc_not_a_wire_id".to_owned());
    let mut context = context();
    context.installation_id = None;
    let mut headers = HeaderMap::new();
    let managed = [
        "session-id",
        "session_id",
        "thread-id",
        "conversation_id",
        "x-codex-window-id",
    ];
    for name in managed {
        headers.insert(name, HeaderValue::from_static("unresolved-passthrough"));
    }
    apply_response_headers(&mut headers, &request, context).unwrap();
    for name in managed {
        assert!(!headers.contains_key(name), "{name}");
    }
    assert_eq!(headers["x-client-request-id"], "proxy-request");
    assert_eq!(request.prompt_cache_key(), Some("explicit-cache-key"));
}

#[test]
fn invalid_protocol_ids_fall_back_without_rejecting_the_body() {
    let mut request = request();
    request.client_session_id = Some("resolved-session".to_owned());
    request.client_thread_id = Some("resolved-thread".to_owned());
    let mut context = context();
    context.session_id = Some("bad\r\nsession");
    context.thread_id = Some("   ");
    let mut headers = HeaderMap::new();
    apply_response_headers(&mut headers, &request, context).unwrap();
    assert_header(&headers, "session-id", "resolved-session");
    assert_header(&headers, "thread-id", "resolved-thread");
    assert!(!headers.contains_key("conversation_id"));
}

#[test]
fn unscoped_windows_preserve_original_values_without_inventing_thread_references() {
    for (context_window, request_window, expected) in [
        (Some("other:0009"), Some("other:7"), Some("other:0009")),
        (Some("bad"), Some("old:0007"), Some("bad")),
        (Some("old:-1"), None, Some("old:-1")),
        (
            Some("old:18446744073709551616"),
            None,
            Some("old:18446744073709551616"),
        ),
        (
            Some("old:18446744073709551615"),
            None,
            Some("old:18446744073709551615"),
        ),
        (Some("old:"), None, Some("old:")),
        (None, None, None),
    ] {
        let mut request = request();
        request.codex_window_id = request_window.map(str::to_owned);
        let mut context = context();
        context.thread_id = Some("thread");
        context.codex_window_id = context_window;
        let mut headers = HeaderMap::new();
        apply_response_headers(&mut headers, &request, context).unwrap();
        assert_eq!(
            headers
                .get("x-codex-window-id")
                .map(|value| value.to_str().unwrap()),
            expected
                .map(|v| reference_correlation(None, INSTALLATION, v))
                .as_deref()
        );
    }
}

#[test]
fn beta_features_preserve_existing_empty_and_multivalue_declarations() {
    let request = request();
    for values in [vec![""], vec!["custom"], vec!["custom", "other"]] {
        let mut headers = HeaderMap::new();
        for value in &values {
            headers.append(
                "x-codex-beta-features",
                HeaderValue::from_str(value).unwrap(),
            );
        }
        apply_response_headers(&mut headers, &request, context()).unwrap();
        assert_eq!(
            headers
                .get_all("x-codex-beta-features")
                .iter()
                .map(|value| value.to_str().unwrap())
                .collect::<Vec<_>>(),
            values
        );
    }
    let mut headers = HeaderMap::new();
    apply_response_headers(&mut headers, &request, context()).unwrap();
    assert!(!headers.contains_key("x-codex-beta-features"));
}

#[test]
fn invalid_installation_identity_cannot_inject_headers() {
    let request = request();
    let mut context = context();
    context.installation_id = Some("invalid\r\ninstallation");
    let mut headers = HeaderMap::new();
    headers.insert("x-custom", HeaderValue::from_static("preserve"));
    // Installation filtering belongs to response_headers; projection must not
    // introduce a malformed installation value from its context.
    let body_before = request.body().clone();
    apply_response_headers(&mut headers, &request, context).unwrap();
    assert!(!headers.contains_key("x-codex-installation-id"));
    assert_eq!(headers["x-custom"], "preserve");
    assert_eq!(request.body(), &body_before);
}

fn scoped_request(key: &str) -> CodexResponsesRequest {
    let mut request = CodexResponsesRequest::from_body(
        json!({
            "model":"gpt-test", "instructions":"rules",
            "input":[{"role":"user","content":"first"}],
            "prompt_cache_key":"client-shared-cache",
            "client_metadata": {
                "session_id":"original-session", "thread_id":"original-thread",
                "prediction_source_thread_id":"original-thread", "prediction_source_turn_id":"original-turn",
                "x-codex-window-id":"original-thread:4", "other":{"keep":true}
            }
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    request.client_api_key_id = Some(key.to_owned());
    request.client_session_id = Some("original-session".to_owned());
    request.client_thread_id = Some("original-thread".to_owned());
    request.codex_window_id = Some("original-thread:4".to_owned());
    request.local_conversation_id = Some("lc_unchanged".to_owned());
    request
}

#[test]
fn correlation_turns_match_headers_history_and_metadata_without_touching_opaque_state() {
    let mut request = scoped_request("key-a");
    let mut body = request.body().clone();
    body.insert("turn_id".into(), json!("turn-root"));
    body.insert("traceparent".into(), json!("client-trace"));
    body.insert("sentry-trace".into(), json!("client-trace"));
    body.insert("baggage".into(), json!("sentry-environment=synthetic"));
    body.insert(
        "turnMetadata".into(),
        json!({"turn_id":"turn-root", "root_turn_id":"turn-root", "traceparent":"trace",
            "sentry-trace":"client-trace", "baggage":"sentry-environment=synthetic"}),
    );
    body.insert("input".into(), json!([
        {"role":"user","content":"turn-root", "internal_chat_message_metadata_passthrough":{"turn_id":"turn-root","other":"turn-root"}},
        {"type":"reasoning", "id":"rs_opaque", "encrypted_content":"encrypted-original"},
        {"type":"function_call_output", "call_id":"call_original", "output":"turn-root"}
    ]));
    body.insert("previous_response_id".into(), json!("resp-original"));
    request = with_scoped_body(&request, body);
    let before = request.body().clone();
    let projected = project_response_request(&request, context());
    let turn = projected.body()["turn_id"].as_str().unwrap();
    assert_eq!(turn, "turn-root");
    assert_eq!(projected.body()["turnMetadata"]["root_turn_id"], turn);
    assert_eq!(
        projected.body()["input"][0]["internal_chat_message_metadata_passthrough"]["turn_id"],
        turn
    );
    assert_eq!(projected.body()["input"][0]["content"], "turn-root");
    assert_eq!(
        projected.body()["input"][0]["internal_chat_message_metadata_passthrough"]["other"],
        "turn-root"
    );
    assert_eq!(projected.body()["input"][1], before["input"][1]);
    assert_eq!(projected.body()["input"][2], before["input"][2]);
    assert_eq!(projected.body()["previous_response_id"], "resp-original");
    for name in ["traceparent", "sentry-trace", "baggage"] {
        assert_eq!(projected.body()[name], before[name]);
        assert_eq!(
            projected.body()["turnMetadata"][name],
            before["turnMetadata"][name]
        );
    }
    let mut headers = HeaderMap::new();
    headers.insert("x-client-turn-id", HeaderValue::from_static("turn-root"));
    headers.insert(
        "x-codex-turn-metadata",
        HeaderValue::from_static("{\"turn_id\":\"turn-root\",\"tracestate\":\"trace\",\"sentry-trace\":\"trace\",\"baggage\":\"synthetic\"}"),
    );
    headers.insert("traceparent", HeaderValue::from_static("client-trace"));
    headers.insert(
        reqwest::header::HeaderName::from_bytes(b"Sentry-Trace").unwrap(),
        HeaderValue::from_static("client-trace"),
    );
    headers.append(
        "baggage",
        HeaderValue::from_static("sentry-environment=synthetic"),
    );
    headers.append(
        "baggage",
        HeaderValue::from_static("sentry-release=synthetic"),
    );
    apply_response_headers(&mut headers, &projected, context()).unwrap();
    assert_eq!(headers["x-client-turn-id"], turn);
    let metadata: serde_json::Value =
        serde_json::from_str(headers["x-codex-turn-metadata"].to_str().unwrap()).unwrap();
    assert_eq!(metadata["turn_id"], turn);
    assert_eq!(metadata["tracestate"], "trace");
    assert_eq!(metadata["sentry-trace"], "trace");
    assert_eq!(metadata["baggage"], "synthetic");
    assert_eq!(headers["traceparent"], "client-trace");
    assert_eq!(headers["sentry-trace"], "client-trace");
    assert_eq!(
        headers
            .get_all("baggage")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["sentry-environment=synthetic", "sentry-release=synthetic"]
    );
    assert_eq!(request.body(), &before);
    assert_eq!(
        project_response_request(&projected, context()).body(),
        projected.body()
    );
    let mut other = context();
    other.account_id = Some("other-account");
    let changed = project_response_request(&request, other);
    assert_eq!(changed.body()["turn_id"], turn);
    assert_eq!(
        project_response_request(&projected, other).body(),
        changed.body()
    );
    request.client_api_key_id = Some("key-b".into());
    assert_eq!(
        project_response_request(&request, context()).body()["turn_id"],
        turn
    );
}

#[test]
fn guardian_cache_reprojection_uses_the_original_anchor_and_frozen_role() {
    use gateway_core::operation::{GenerateRequest, ProtocolPayload};
    use provider_openai::transport::request::encode_generate_request_with_location;

    let thread = "019b1234-5679-7def-8abc-0123456789ab";
    let cache = format!("guardian-v2:{thread}");
    let body = json!({"model":"gpt-test","input":[],"prompt_cache_key":cache,
        "client_metadata":{"x-openai-subagent":"guardian",
            "x-codex-turn-metadata":json!({"thread_source":"guardian_classifier",
                "guardian_classifier_source_thread_id":thread}).to_string()}});
    let payload =
        ProtocolPayload::json_object("openai", body.as_object().unwrap().clone()).unwrap();
    let generate = GenerateRequest::from_protocol_payload(payload);
    let mut request = encode_generate_request_with_location(&generate, "gpt-test", None).unwrap();
    let mut previous = request.clone();
    let account = gateway_core::account::ProviderAccountId::new("acct_guardian").unwrap();
    let mut selected = context();
    selected.provider_account_id = Some(&account);
    for key in [None, Some("key-a"), Some("key-a"), Some("key-b")] {
        request.client_api_key_id = key.map(str::to_owned);
        previous
            .client_api_key_id
            .clone_from(&request.client_api_key_id);
        let projected = project_response_request(&previous, selected);
        let expected = reference_correlation(
            key,
            if key.is_some() {
                account.as_str()
            } else {
                INSTALLATION
            },
            thread,
        );
        assert_eq!(
            projected.body()["prompt_cache_key"],
            format!("guardian-v2:{expected}")
        );
        assert_eq!(
            projected.body(),
            project_response_request(&request, selected).body()
        );
        assert_eq!(request.prompt_cache_key(), Some(cache.as_str()));
        previous = projected;
    }
}

#[test]
fn correlation_parent_thread_and_desktop_git_references_use_existing_thread_domain() {
    let parent = scoped_request("key-a");
    let projected_parent = project_response_request(&parent, context());
    let parent_thread = projected_parent.body()["client_metadata"]["thread_id"]
        .as_str()
        .unwrap();
    let mut child = scoped_request("key-a");
    child.client_thread_id = Some("child-thread".into());
    child.parent_thread_id = Some("original-thread".into());
    let mut body = child.body().clone();
    body.insert("client_metadata".into(), json!({
        "parentThreadId":"original-thread", "forked_from_thread_id":"original-thread", "root_thread_id":"original-thread"
    }));
    let git = "<external_codex_git_state><environment_context><git>{\"sessionId\":\"original-session\",\"threadId\":\"original-thread\",\"clientUserMessageId\":\"turn-root\",\"cwd\":\"/workspace/project\"}</git></environment_context></external_codex_git_state>";
    body.insert(
        "input".into(),
        json!([
            {"role":"user", "content":[{"type":"input_text", "text":git}]},
            {"role":"user", "content":[{"type":"input_text", "text":git}],
             "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user_text"]}},
            {"role":"assistant", "content":[{"type":"input_text", "text":git}]}
        ]),
    );
    child = with_scoped_body(&child, body);
    let projected = project_response_request(&child, context());
    for name in ["parentThreadId", "forked_from_thread_id", "root_thread_id"] {
        assert_eq!(projected.body()["client_metadata"][name], parent_thread);
    }
    let mapped = projected.body()["input"][0]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(mapped.contains(parent_thread));
    assert!(mapped.contains("/workspace/project"));
    assert!(mapped.contains("\"clientUserMessageId\":\"turn-root\""));
    for index in [1, 2] {
        assert_eq!(projected.body()["input"][index]["content"][0]["text"], git);
    }
    let mut headers = HeaderMap::new();
    apply_response_headers(&mut headers, &projected, context()).unwrap();
    assert_eq!(headers["x-codex-parent-thread-id"], parent_thread);
    assert_ne!(headers["thread-id"], parent_thread);
    assert_eq!(
        project_response_request(&projected, context()).body(),
        projected.body()
    );
}

fn with_scoped_body(
    original: &CodexResponsesRequest,
    body: serde_json::Map<String, serde_json::Value>,
) -> CodexResponsesRequest {
    let mut request = CodexResponsesRequest::from_body(body);
    request
        .client_api_key_id
        .clone_from(&original.client_api_key_id);
    request
        .client_session_id
        .clone_from(&original.client_session_id);
    request
        .client_thread_id
        .clone_from(&original.client_thread_id);
    request
        .parent_thread_id
        .clone_from(&original.parent_thread_id);
    request
        .codex_window_id
        .clone_from(&original.codex_window_id);
    request
}

#[test]
fn account_scoped_projection_is_stable_and_does_not_feed_back_into_local_identity() {
    let request = scoped_request("key-a");
    let before = request.body().clone();
    let projected = project_response_request(&request, context());
    let mut headers = HeaderMap::new();
    apply_response_headers(&mut headers, &projected, context()).unwrap();
    let thread = headers["thread-id"].to_str().unwrap();
    let session = headers["session-id"].to_str().unwrap();
    assert_ne!(thread, "original-thread");
    assert_ne!(session, thread);
    assert_eq!(hex::decode(thread).unwrap().len(), 32);
    assert_ne!(projected.prompt_cache_key(), Some(thread));
    assert_eq!(
        hex::decode(projected.prompt_cache_key().unwrap())
            .unwrap()
            .len(),
        32
    );
    assert_eq!(projected.body()["client_metadata"]["thread_id"], thread);
    assert_eq!(projected.body()["client_metadata"]["session_id"], session);
    assert_eq!(headers["x-client-request-id"], thread);
    let window = headers["x-codex-window-id"].to_str().unwrap();
    assert_eq!(hex::decode(window).unwrap().len(), 32);
    assert_eq!(
        projected.body()["client_metadata"]["x-codex-window-id"],
        window
    );
    assert_eq!(projected.body()["input"], before["input"]);
    assert_eq!(
        projected.body()["client_metadata"]["other"],
        before["client_metadata"]["other"]
    );
    assert_eq!(
        projected.local_conversation_id,
        request.local_conversation_id
    );
    assert_eq!(request.body(), &before);
    let twice = project_response_request(&projected, context());
    assert_eq!(twice.body(), projected.body());
}

#[test]
fn client_keys_scope_ids_independently_of_account_installations() {
    let account = gateway_core::account::ProviderAccountId::new("acct_primary").unwrap();
    let alternative = gateway_core::account::ProviderAccountId::new("acct_alternative").unwrap();
    let mut selected = context();
    selected.provider_account_id = Some(&account);
    let request = scoped_request("key-a");
    let original = project_response_request(&request, selected);
    let metadata = &original.body()["client_metadata"];
    assert_eq!(
        metadata["prediction_source_thread_id"],
        metadata["thread_id"]
    );
    assert_eq!(metadata["prediction_source_turn_id"], "original-turn");
    let other_key = project_response_request(&scoped_request("key-b"), selected);
    assert_ne!(
        metadata["prediction_source_thread_id"],
        other_key.body()["client_metadata"]["prediction_source_thread_id"]
    );
    assert_ne!(original.prompt_cache_key(), other_key.prompt_cache_key());
    let mut other_account = selected;
    other_account.account_id = Some("other-workspace");
    assert_eq!(
        original.prompt_cache_key(),
        project_response_request(&request, other_account).prompt_cache_key()
    );
    other_account.provider_account_id = Some(&alternative);
    assert_ne!(
        original.prompt_cache_key(),
        project_response_request(&request, other_account).prompt_cache_key()
    );
    let mut other_installation = selected;
    other_installation.installation_id = Some("844efdf0-bd69-49b1-a13a-cb101c4d0162");
    assert_eq!(
        original.prompt_cache_key(),
        project_response_request(&request, other_installation).prompt_cache_key()
    );
    // Reprojecting an outbound copy for a different account still uses the original seed.
    assert_eq!(
        project_response_request(&original, other_account).body(),
        project_response_request(&request, other_account).body(),
    );
}

#[test]
fn cache_only_clients_already_get_stable_scoped_session_headers() {
    let make = |cache: &str| {
        let mut request = CodexResponsesRequest::from_body(
            json!({"model":"gpt-test","input":"hello","prompt_cache_key":cache})
                .as_object()
                .unwrap()
                .clone(),
        );
        request.client_api_key_id = Some("key-cache-only".to_owned());
        request
    };
    let request = make("shared-cache");
    let mut first_context = context();
    first_context.session_id = None;
    first_context.thread_id = None;
    first_context.client_request_id = None;
    let mut second_context = first_context;
    second_context.request_id = "another-request";
    let mut first = HeaderMap::new();
    let mut second = HeaderMap::new();
    apply_response_headers(&mut first, &request, first_context).unwrap();
    apply_response_headers(&mut second, &request, second_context).unwrap();
    for name in ["session-id", "thread-id", "x-client-request-id"] {
        assert_eq!(first[name], second[name], "{name}");
        assert_ne!(first[name], "shared-cache");
    }
    assert_eq!(
        project_response_request(&request, first_context).prompt_cache_key(),
        Some(first["thread-id"].to_str().unwrap()),
    );
    let mut changed = HeaderMap::new();
    apply_response_headers(&mut changed, &make("other-cache"), second_context).unwrap();
    assert_ne!(first["session-id"], changed["session-id"]);
    second_context.account_id = Some("another-account");
    apply_response_headers(&mut changed, &request, second_context).unwrap();
    assert_eq!(first["session-id"], changed["session-id"]);
    assert_eq!(request.prompt_cache_key(), Some("shared-cache"));
}

#[test]
fn explicit_cache_is_independent_from_thread_and_changing_turns() {
    let first = scoped_request("key-a");
    let mut body = first.body().clone();
    body.insert(
        "input".to_owned(),
        json!([{"role":"user","content":"different"}]),
    );
    body.insert("prompt_cache_key".to_owned(), json!("another-cache"));
    let mut next = CodexResponsesRequest::from_body(body);
    next.client_api_key_id = first.client_api_key_id.clone();
    next.client_session_id = first.client_session_id.clone();
    next.client_thread_id = first.client_thread_id.clone();
    assert_ne!(
        project_response_request(&first, context()).prompt_cache_key(),
        project_response_request(&next, context()).prompt_cache_key(),
    );
    assert_eq!(
        scoped_thread(&first, context()),
        scoped_thread(&next, context())
    );
}

#[test]
fn weak_content_seed_handles_equivalent_input_but_does_not_merge_empty_requests() {
    let make = |input| {
        let mut request = CodexResponsesRequest::from_body(
            json!({"model":"gpt-test","input":input})
                .as_object()
                .unwrap()
                .clone(),
        );
        request.client_api_key_id = Some("key-a".to_owned());
        request
    };
    let string = make(json!("hello"));
    let array = make(json!([{"role":"user","content":[{"type":"input_text","text":"hello"}]}]));
    assert_eq!(
        scoped_thread(&string, context()),
        scoped_thread(&array, context())
    );
    assert_ne!(
        scoped_thread(&string, context()),
        scoped_thread(&make(json!("other")), context())
    );
    let empty = make(json!([]));
    let mut next = context();
    next.request_id = "different-request";
    assert_ne!(
        scoped_thread(&empty, context()),
        scoped_thread(&empty, next)
    );
}

#[test]
fn parent_and_child_use_the_same_account_scoped_thread_namespace() {
    let parent = scoped_request("key-a");
    let mut child = scoped_request("key-a");
    child.client_thread_id = Some("child-thread".to_owned());
    child.parent_thread_id = Some("original-thread".to_owned());
    let mut parent_headers = HeaderMap::new();
    let mut child_headers = HeaderMap::new();
    apply_response_headers(&mut parent_headers, &parent, context()).unwrap();
    apply_response_headers(&mut child_headers, &child, context()).unwrap();
    assert_eq!(
        child_headers["x-codex-parent-thread-id"],
        parent_headers["thread-id"]
    );
    assert_ne!(child_headers["thread-id"], parent_headers["thread-id"]);
    assert_eq!(child_headers["session-id"], parent_headers["session-id"]);
}

#[test]
fn qx_projection_preserves_ascii_turn_metadata_without_losing_unicode() {
    let raw = r#"{"session_id":"original-session","thread_id":"original-thread","workspaces":{"/tmp/\u4e2d\u6587/\ud83d\ude80":{"literal":"\\u4e2d","label":"caf\u00e9"}}}"#;
    let original = scoped_request("key-a");
    let mut body = original.body().clone();
    body.insert("turnMetadata".to_owned(), json!(raw));
    body.get_mut("client_metadata").unwrap()["x-codex-turn-metadata"] = json!(raw);
    let mut request = CodexResponsesRequest::from_body(body);
    request.client_api_key_id = original.client_api_key_id;
    request.client_session_id = original.client_session_id;
    request.client_thread_id = original.client_thread_id;
    let projected = project_response_request(&request, context());
    let mut headers = HeaderMap::new();
    headers.insert("x-codex-turn-metadata", HeaderValue::from_str(raw).unwrap());
    apply_response_headers(&mut headers, &projected, context()).unwrap();
    let mut expected: serde_json::Value = serde_json::from_str(raw).unwrap();
    expected["session_id"] = json!(headers["session-id"].to_str().unwrap());
    expected["thread_id"] = json!(headers["thread-id"].to_str().unwrap());
    for encoded in [
        projected.body()["turnMetadata"]
            .as_str()
            .unwrap()
            .as_bytes(),
        projected.body()["client_metadata"]["x-codex-turn-metadata"]
            .as_str()
            .unwrap()
            .as_bytes(),
        headers["x-codex-turn-metadata"].as_bytes(),
    ] {
        assert!(
            encoded.is_ascii(),
            "metadata must remain header-safe ASCII JSON"
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(encoded).unwrap(),
            expected
        );
    }
    assert_eq!(projected.body()["input"], request.body()["input"]);
}

fn scoped_thread(request: &CodexResponsesRequest, context: CodexRequestContext<'_>) -> String {
    let mut headers = HeaderMap::new();
    apply_response_headers(&mut headers, request, context).unwrap();
    headers["thread-id"].to_str().unwrap().to_owned()
}
