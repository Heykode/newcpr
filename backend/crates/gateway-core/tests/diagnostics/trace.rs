use std::{
    fmt::Write as _,
    sync::{Arc, Mutex},
};

use gateway_core::diagnostics::{TraceContext, body_fingerprint};

#[test]
fn encoded_snapshot_limit_includes_envelope_and_preserves_evidence() {
    let trace = TraceContext::new("req_encoded_limit");
    let stage: &'static str = Box::leak("synthetic_stage_".repeat(220).into_boxed_str());
    for _ in 0..30 {
        trace.record(stage, serde_json::json!({"synthetic": "x".repeat(1800)}));
    }
    for _ in 0..3 {
        trace.record_evidence(
            "attempt.failed",
            serde_json::json!({"synthetic": "x".repeat(12000)}),
        );
    }
    let snapshot = trace.snapshot().expect("bounded snapshot");
    assert!(
        serde_json::to_vec(&snapshot).unwrap().len()
            <= gateway_core::diagnostics::MAX_TRACE_SNAPSHOT_BYTES
    );
    assert!(snapshot["droppedEvents"].as_u64().unwrap() > 0);
    assert_eq!(snapshot["droppedEvidenceEvents"], 0);
    assert_eq!(snapshot["stageCounts"][stage], 30);
    assert_eq!(
        snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["stage"] == "attempt.failed")
            .count(),
        3
    );
}

#[test]
fn terminal_cache_counts_survive_metadata_truncation_and_keep_unknown_distinct() {
    for cached in [Some(0), Some(123), None] {
        let trace = TraceContext::new("req_cache_counts");
        let mut value = serde_json::json!({
            "type": "response.completed",
            "response": {
                "usage": {"input_tokens_details": {"cache_write_tokens": 7}},
                "metadata": (0..100).map(|i| (format!("field{i}"), serde_json::json!("synthetic"))).collect::<serde_json::Map<_,_>>(),
            },
        });
        if let Some(cached) = cached {
            value["response"]["usage"]["input_tokens_details"]["cached_tokens"] =
                serde_json::json!(cached);
        }
        trace.capture_event("upstream.event", &serde_json::to_vec(&value).unwrap());
        let snapshot = trace.snapshot().unwrap();
        let data = &snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "upstream.event")
            .unwrap()["data"];
        assert_eq!(data["truncated"], true, "exercise the event-size fallback");
        assert_eq!(
            data["cacheUsage"]["cachedTokens"],
            serde_json::json!(cached)
        );
        assert_eq!(data["cacheUsage"]["cacheWriteTokens"], 7);
    }
}
use serde_json::json;
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

#[test]
fn terminal_business_outcomes_do_not_infer_success_from_http_or_event_name() {
    for (event, outcome) in [
        (json!({"type":"response.failed"}), "failed"),
        (json!({"type":"response.incomplete"}), "incomplete"),
        (
            json!({"type":"response.completed","response":{"status":"failed"}}),
            "failed",
        ),
        (
            json!({"type":"response.completed","response":{"status":"completed"}}),
            "completed",
        ),
        (json!({"type":"response.completed"}), "unverified"),
    ] {
        let trace = TraceContext::new("req_business_result");
        trace.record(
            "excel.transport",
            json!({"phase":"response_headers","status":200}),
        );
        trace.capture_event("upstream.event", &serde_json::to_vec(&event).unwrap());
        let snapshot = trace.snapshot().unwrap();
        let result = snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "upstream.business_result")
            .unwrap();
        assert_eq!(result["data"]["outcome"], outcome);
    }
}

#[test]
fn evidence_has_an_independent_bounded_budget_and_stage_counts() {
    let trace = TraceContext::new("req_evidence_budget");
    trace.record_evidence("provider.request.input", json!({"hash": "synthetic"}));
    for index in 0..1000 {
        trace.record(
            "test.event",
            json!({"index": index, "detail": "x".repeat(2000)}),
        );
    }
    let snapshot = trace.snapshot().unwrap();
    assert!(
        snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["stage"] == "provider.request.input")
    );
    assert_eq!(snapshot["stageCounts"]["test.event"], 1000);
    for index in 0..100 {
        trace.record_evidence("provider.response.usage", json!({"index": index}));
    }
    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    assert!(events.len() as u64 <= snapshot["maxEvents"].as_u64().unwrap());
    assert_eq!(snapshot["droppedEvidenceEvents"], 69);
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0]["sequence"].as_u64() < pair[1]["sequence"].as_u64())
    );
    let kept: u64 = events
        .iter()
        .map(|event| event["count"].as_u64().unwrap())
        .sum();
    assert_eq!(
        kept + snapshot["droppedEvents"].as_u64().unwrap(),
        snapshot["totalEvents"]
    );
    assert!(snapshot.to_string().len() < snapshot["maxBufferBytes"].as_u64().unwrap() as usize);
}

#[test]
fn bounded_history_preserves_start_failure_and_final_result() {
    let trace = TraceContext::new("req_trace");
    trace.record("request.started", json!({}));
    for index in 0..400 {
        trace.record(
            "test.event",
            json!({"index": index, "detail": "x".repeat(2000)}),
        );
    }
    trace
        .attempt(1)
        .record("attempt.failed", json!({"code": "websocket_close_1000"}));
    trace
        .attempt(2)
        .record("request.finished", json!({"outcome": "succeeded"}));
    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    assert_eq!(events[0]["stage"], "request.started");
    assert_eq!(events[events.len() - 2]["attemptIndex"], 1);
    assert_eq!(events.last().unwrap()["attemptIndex"], 2);
    assert!(snapshot["droppedEvents"].as_u64().unwrap() > 0);
    assert!(events.len() <= 128);
    assert!(snapshot.to_string().len() < 64 * 1024);
    let kept: u64 = events
        .iter()
        .map(|event| event["count"].as_u64().unwrap())
        .sum();
    assert_eq!(
        kept + snapshot["droppedEvents"].as_u64().unwrap(),
        snapshot["totalEvents"]
    );
}

#[test]
fn shared_attempts_and_exchanges_coalesce_delta_without_losing_metadata() {
    let trace = TraceContext::new("req_trace");
    let ws = trace.attempt(1).exchange("websocket");
    ws.capture(
        "upstream.event",
        br#"{"type":"codex.response.metadata","headers":{"x-request-id":"up-1"}}"#,
    );
    trace
        .attempt(1)
        .wire_event("openai", Some("codex.response.metadata"));
    for index in 0..1000 {
        let parsed = json!({"type":"response.output_text.delta","delta":format!("secret-{index}")});
        ws.capture_parsed(
            "upstream.event",
            &serde_json::to_vec(&parsed).unwrap(),
            Some(&parsed),
        );
        trace
            .attempt(1)
            .wire_event("openai", Some("response.output_text.delta"));
    }
    let http = trace.attempt(1).exchange("http_sse");
    http.capture("upstream.event", br#"{"type":"response.completed"}"#);
    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    assert_eq!(snapshot["droppedEvents"], 0);
    let first = events
        .iter()
        .find(|e| e["data"]["eventType"] == "response.output_text.delta")
        .unwrap();
    assert_eq!(first["count"], 1000);
    assert_eq!(
        first["data"]["body"],
        body_fingerprint(br#"{"type":"response.output_text.delta","delta":"secret-0"}"#)
    );
    assert_eq!(
        first["lastSequence"],
        first["sequence"].as_u64().unwrap() + 2 * 999
    );
    assert_eq!(snapshot["stageCounts"]["upstream.event"], 1002);
    assert_eq!(snapshot["stageCounts"]["provider.event"], 1001);
    assert_eq!(events.last().unwrap()["exchangeId"], 2);
    assert!(
        events
            .iter()
            .any(|e| e["data"]["metadata"]["headers"]["x-request-id"] == "up-1")
    );
    assert!(!snapshot.to_string().contains("secret"));
    assert!(
        events
            .iter()
            .filter(|event| event["stage"] == "provider.event")
            .all(|event| event["data"].get("metadata").is_none())
    );
}

#[test]
fn header_capture_keeps_duplicates_but_excludes_credentials_from_timeline() {
    let trace = TraceContext::new("req_headers");
    trace.headers(
        "upstream.response.headers",
        json!({"status": 101}),
        [
            ("authorization", b"Bearer SECRET".as_slice()),
            ("x-request-id", b"upstream-one".as_slice()),
            ("x-request-id", b"upstream-two".as_slice()),
            ("set-cookie", b"PRIVATE_COOKIE".as_slice()),
        ],
    );
    let snapshot = trace.snapshot().unwrap();
    assert_eq!(
        snapshot["events"][0]["data"]["headers"]["x-request-id"],
        json!(["upstream-one", "upstream-two"])
    );
    assert!(!snapshot.to_string().contains("SECRET"));
    assert!(!snapshot.to_string().contains("PRIVATE_COOKIE"));
}

#[test]
fn disabled_context_does_not_allocate_a_history() {
    let trace = TraceContext::default().attempt(2).exchange("http");
    trace.capture("upstream.event", b"not json");
    assert!(trace.snapshot().is_none());
}

#[test]
fn a_long_successful_retry_keeps_the_earlier_failure_ahead_of_routine_events() {
    let trace = TraceContext::new("req_retry");
    for _ in 0..12 {
        trace.record("setup", json!({}));
    }
    trace
        .attempt(1)
        .record("attempt.failed", json!({"kind": "unavailable"}));
    trace
        .attempt(1)
        .record("retry.decided", json!({"retryable": true}));
    for index in 0..500 {
        trace
            .attempt(2)
            .record("upstream.event", json!({"index": index}));
    }
    trace.record("request.finished", json!({"outcome": "succeeded"}));
    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["stage"] == "attempt.failed" && event["attemptIndex"] == 1)
    );
    assert!(events.iter().any(|event| event["stage"] == "retry.decided"));
    assert_eq!(events.last().unwrap()["stage"], "request.finished");
    assert_eq!(snapshot["maxEvents"], 160);
    assert!(events.len() <= 160);
}

#[test]
fn only_top_level_headers_in_controlled_upstream_frames_keep_correlation_values() {
    for event_type in ["response.metadata", "codex.response.metadata", "error"] {
        let trace = TraceContext::new("req_headers");
        let body = serde_json::to_vec(&json!({
            "type": event_type,
            "status": 429,
            "headers": {
                "x-request-id": "upstream-controlled",
                "x-oai-request-id": ["upstream-one", "upstream-two"],
                "authorization": "PRIVATE_CREDENTIAL",
                "PRIVATE_HEADER_KEY": "PRIVATE_HEADER_VALUE",
                "cf-ray": [{"x-request-id": "PRIVATE_MALFORMED_HEADER"}],
                "request-id": [["PRIVATE_NESTED_ARRAY"]],
            },
            "metadata": {
                "x-request-id": "PRIVATE_METADATA_VALUE",
                "headers": {"x-request-id": "PRIVATE_NESTED_VALUE"},
            },
            "response": {
                "type": "codex.response.metadata",
                "headers": {"x-request-id": "PRIVATE_RESPONSE_HEADER"},
            },
        }))
        .unwrap();
        trace.capture("upstream.event", &body);
        let snapshot = trace.snapshot().unwrap();
        let metadata = &snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "upstream.event")
            .unwrap()["data"]["metadata"];
        assert_eq!(metadata["headers"]["x-request-id"], "upstream-controlled");
        assert_eq!(
            metadata["headers"]["x-oai-request-id"]["sample"],
            json!(["upstream-one", "upstream-two"])
        );
        assert_eq!(metadata["status"], 429);
        assert!(!snapshot.to_string().contains("PRIVATE_"), "{snapshot}");
    }
}

#[test]
fn body_capture_never_infers_controlled_headers_from_client_supplied_type() {
    for stage in ["upstream.response.body", "upstream.error.body"] {
        let trace = TraceContext::new("req_untrusted");
        trace.capture(
            stage,
            br#"{"type":"codex.response.metadata","headers":{"x-request-id":"PRIVATE_HEADER"}}"#,
        );
        assert!(
            !trace.snapshot().unwrap().to_string().contains("PRIVATE_"),
            "{stage}"
        );
    }
    let trace = TraceContext::new("req_malformed");
    trace.capture(
        "upstream.event",
        br#"{"type":"codex.response.metadata","headers":[{"x-request-id":"PRIVATE_HEADER"}]}"#,
    );
    assert!(!trace.snapshot().unwrap().to_string().contains("PRIVATE_"));
}

#[test]
fn unknown_event_names_are_fingerprinted_at_all_trace_entry_points() {
    let trace = TraceContext::new("req_names");
    trace.capture("upstream.event", br#"{"type":"PRIVATE_EVENT.delta"}"#);
    trace.capture_named_event("upstream.event", b"{}", Some("PRIVATE_SSE_EVENT"));
    trace.wire_event("openai", Some("PRIVATE_WIRE_EVENT"));
    let snapshot = trace.snapshot().unwrap();
    for (event, name) in snapshot["events"].as_array().unwrap().iter().zip([
        "PRIVATE_EVENT.delta",
        "PRIVATE_SSE_EVENT",
        "PRIVATE_WIRE_EVENT",
    ]) {
        assert_eq!(
            event["data"]["eventType"],
            body_fingerprint(name.as_bytes())
        );
    }
    assert!(!snapshot.to_string().contains("PRIVATE_"));
}

#[test]
fn unknown_deltas_coalesce_by_summary_without_merging_distinct_event_types() {
    let trace = TraceContext::new("req_unknown_delta");
    for name in ["PRIVATE_FIRST.delta", "PRIVATE_SECOND.delta"] {
        let bytes = serde_json::to_vec(&json!({"type": name, "delta": "PRIVATE_TEXT"})).unwrap();
        for _ in 0..100 {
            trace.capture("upstream.event", &bytes);
            trace.wire_event("openai", Some(name));
        }
    }
    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    assert_eq!(events.len(), 4);
    assert!(events.iter().all(|event| event["count"] == 100));
    assert_eq!(snapshot["totalEvents"], 400);
    assert_eq!(snapshot["droppedEvents"], 0);
    assert_ne!(
        events[0]["data"]["eventType"],
        events[2]["data"]["eventType"]
    );
    assert!(!snapshot.to_string().contains("PRIVATE_"));
}

#[test]
fn request_capture_records_only_wire_size_for_json_and_opaque_payloads() {
    let trace = TraceContext::new("req_size");
    let large = "PRIVATE_REQUEST".repeat(150_000);
    let requests = [
        (
            "client.request.body",
            br#"{"input":"PRIVATE_INPUT"}"#.as_slice(),
        ),
        ("upstream.request.body", large.as_bytes()),
        ("upstream.request.body", &[0xff, 0x00, 0xfe]),
    ];
    for (stage, body) in requests {
        trace.capture_request(stage, body);
    }
    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    assert_eq!(events.len(), requests.len());
    for (event, (stage, body)) in events.iter().zip(requests) {
        assert_eq!(event["stage"], stage);
        assert_eq!(event["data"], json!({"body": {"bytes": body.len()}}));
    }
    assert!(!snapshot.to_string().contains("PRIVATE_"));
}

#[test]
fn size_gaps_and_truncated_events_do_not_reintroduce_user_content() {
    let trace = TraceContext::new("req_limits");
    let private = "PRIVATE_OVERSIZE".repeat(10_000);
    trace.capture("upstream.response.body", private.as_bytes());
    let fields: serde_json::Map<_, _> = (0..48)
        .map(|i| (format!("PRIVATE_FIELD_{i}"), json!("PRIVATE_VALUE")))
        .collect();
    let bytes = serde_json::to_vec(&fields).unwrap();
    trace.capture_named_event("upstream.event", &bytes, Some("PRIVATE_EVENT"));
    let snapshot = trace.snapshot().unwrap();
    assert_eq!(snapshot["events"][0]["stage"], "capture.gap");
    assert_eq!(
        snapshot["events"][0]["data"]["body"],
        body_fingerprint(private.as_bytes())
    );
    assert_eq!(snapshot["events"][1]["data"]["truncated"], true);
    assert_eq!(
        snapshot["events"][1]["data"]["eventType"],
        body_fingerprint(b"PRIVATE_EVENT")
    );
    assert!(!snapshot.to_string().contains("PRIVATE_"));
}

#[test]
fn coalesced_known_deltas_do_not_allocate_and_probe_matches_full_value_parsing() {
    let trace = TraceContext::new("req_zero_alloc_delta");
    let exchange = trace.attempt(1).exchange("websocket");
    let delta_frame = br#"{"type":"response.output_text.delta","sequence_number":7,"output_index":0,"content_index":0,"delta":"PRIVATE_CHUNK"}"#;
    let long_delta_frame = format!(
        r#"{{"type":"response.output_text.delta","sequence_number":8,"output_index":0,"content_index":0,"delta":"PRIVATE_{}"}}"#,
        "x".repeat(512)
    );
    let parsed_delta: serde_json::Value = serde_json::from_slice(delta_frame).unwrap();

    exchange.capture_named_event(
        "upstream.event",
        delta_frame,
        Some("response.output_text.delta"),
    );
    trace
        .attempt(1)
        .wire_event("openai", Some("response.output_text.delta"));

    let allocations = allocation_counter::measure(|| {
        for _ in 0..200 {
            exchange.capture("upstream.event", delta_frame);
            exchange.capture("upstream.event", long_delta_frame.as_bytes());
            exchange.capture_named_event(
                "upstream.event",
                delta_frame,
                Some("response.output_text.delta"),
            );
            exchange.capture_parsed("upstream.event", delta_frame, Some(&parsed_delta));
            trace
                .attempt(1)
                .wire_event("openai", Some("response.output_text.delta"));
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");

    let snapshot = trace.snapshot().unwrap();
    let events = snapshot["events"].as_array().unwrap();
    let upstream_delta = events
        .iter()
        .find(|event| {
            event["stage"] == "upstream.event"
                && event["data"]["eventType"] == "response.output_text.delta"
        })
        .unwrap();
    assert_eq!(upstream_delta["count"], 801);
    let wire_delta = events
        .iter()
        .find(|event| {
            event["stage"] == "provider.event"
                && event["data"]["eventType"] == "response.output_text.delta"
        })
        .unwrap();
    assert_eq!(wire_delta["count"], 201);

    let deep_array_invalid = format!(
        "{}\"response.output_text.delta\"{}",
        "[".repeat(140),
        "]".repeat(140)
    );
    let deep_delta_at_limit_ok = format!(
        r#"{{"type":"response.output_text.delta","nested":{}{}}}"#,
        "[".repeat(126),
        "]".repeat(126)
    );
    let deep_delta_over_limit_128 = format!(
        r#"{{"type":"response.output_text.delta","nested":{}{}}}"#,
        "[".repeat(127),
        "]".repeat(127)
    );
    let deep_delta_over_limit_140 = format!(
        r#"{{"type":"response.output_text.delta","nested":{}{}}}"#,
        "[".repeat(140),
        "]".repeat(140)
    );
    let deep_type_field_over_limit =
        format!(r#"{{"type":{}{}}}"#, "[".repeat(127), "]".repeat(127));
    let string_brackets_ok = format!(
        r#"{{"type":"response.output_text.delta","delta":"PRIVATE_\\\"{}"}}"#,
        "[".repeat(200)
    );
    let cases: &[(&[u8], Option<&str>)] = &[
        (
            br#"{"type":"response.output_text.delta","type":"response.completed"}"#,
            Some("response.output_text.delta"),
        ),
        (
            br#"{"type":"response.output_text.delta","type":42}"#,
            Some("response.output_text.delta"),
        ),
        (
            br#"{"type":"response.completed","type":"response.output_text.delta"}"#,
            None,
        ),
        (
            br#"{"type":null,"delta":"PRIVATE_TOKEN","logprobs":[]}"#,
            Some("response.output_text.delta"),
        ),
        (
            r#"{"delta":"PRIVATE_中文\n\"{","logprobs":[{"type":"response.completed"}],"type":"response.output_text.delta"}"#.as_bytes(),
            None,
        ),
        (
            br#"{"type":"response.output_text.delta","logprobs":[{"token":"\ud800"}]}"#,
            None,
        ),
        (
            br#"{"type":"response.output_text.delta","logprobs":[{"token":"\q"}]}"#,
            Some("response.output_text.delta"),
        ),
        (br#"["response.output_text.delta"]"#, None),
        (
            br#"{"\u0074ype":"response.output_text\u002edelta","delta":"PRIVATE_ESCAPED"}"#,
            None,
        ),
        (
            br#"{"\u0074ype":"response.completed","item":{"type":"response.output_text.delta"}}"#,
            Some("response.output_text.delta"),
        ),
        (
            br#"{"n":1e9999,"type":"response.output_text.delta","delta":"PRIVATE_BIG"}"#,
            None,
        ),
        (br#"{"type":"response.output_text.delta","broken":}"#, None),
        (
            br#"{"type":"response.output_text.delta","extension":"\ud800"}"#,
            None,
        ),
        (
            b"{\"type\":\"response.output_text.delta\",\"extension\":\"\xff\"}",
            None,
        ),
        (
            br#"{"$serde_json::private::Number":"1","type":"response.output_text.delta"}"#,
            None,
        ),
        (
            br#"{"type":"response.output_text.delta","broken":}"#,
            Some("response.output_text.delta"),
        ),
        (deep_array_invalid.as_bytes(), None),
        (deep_delta_at_limit_ok.as_bytes(), None),
        (deep_delta_over_limit_128.as_bytes(), None),
        (deep_delta_over_limit_140.as_bytes(), None),
        (
            deep_delta_over_limit_140.as_bytes(),
            Some("response.output_text.delta"),
        ),
        (
            deep_type_field_over_limit.as_bytes(),
            Some("response.output_text.delta"),
        ),
        (string_brackets_ok.as_bytes(), None),
    ];

    for &(raw, sse_name) in cases {
        let single = TraceContext::new("req_single_case");
        single.capture_named_event("upstream.event", raw, sse_name);
        let parsed = serde_json::from_slice::<serde_json::Value>(raw).ok();
        let effective_type = parsed
            .as_ref()
            .and_then(|value| value.get("type"))
            .and_then(serde_json::Value::as_str)
            .or(sse_name);
        let snapshot = single.snapshot().unwrap();
        let event = snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "upstream.event")
            .unwrap();
        assert_eq!(
            event["data"]["jsonValid"],
            json!(parsed.is_some()),
            "jsonValid mismatch for {}",
            String::from_utf8_lossy(raw)
        );
        assert_eq!(
            event["data"]["eventType"],
            json!(effective_type),
            "eventType mismatch for {}",
            String::from_utf8_lossy(raw)
        );
        assert!(!single.snapshot().unwrap().to_string().contains("PRIVATE_"));
    }

    let probed_trace = TraceContext::new("req_probe_parity");
    let baseline_trace = TraceContext::new("req_value_parity");
    probed_trace.capture(
        "upstream.event",
        br#"{"type":"response.output_text.delta","delta":"seed"}"#,
    );
    baseline_trace.capture_parsed(
        "upstream.event",
        br#"{"type":"response.output_text.delta","delta":"seed"}"#,
        Some(&json!({"type":"response.output_text.delta","delta":"seed"})),
    );
    for &(raw, _) in cases.iter().filter(|(_, name)| name.is_none()) {
        probed_trace.capture("upstream.event", raw);
        let parsed = serde_json::from_slice::<serde_json::Value>(raw).ok();
        baseline_trace.capture_parsed("upstream.event", raw, parsed.as_ref());
    }
    let probed_events = probed_trace.snapshot().unwrap()["events"]
        .as_array()
        .unwrap()
        .clone();
    let baseline_events = baseline_trace.snapshot().unwrap()["events"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(probed_events.len(), baseline_events.len());
    for (left, right) in probed_events.iter().zip(&baseline_events) {
        assert_eq!(left["count"], right["count"]);
        assert_eq!(left["data"], right["data"]);
    }
}

#[test]
fn delta_probe_preserves_nested_json_validation_and_event_counts() {
    use serde_json::Value;

    for depth in [1, 8, 126, 127, 128, 140] {
        for (open, close) in [("[", "]"), ("{\"extension\":", "}")] {
            let nested = format!("{}null{}", open.repeat(depth), close.repeat(depth));
            let frame =
                format!("{{\"type\":\"response.output_text.delta\",\"extension\":{nested}}}");
            let parsed = serde_json::from_str::<Value>(&frame).ok();
            let trace = TraceContext::new("req_nested_probe");
            let baseline = TraceContext::new("req_nested_full");
            let first = br#"{"type":"response.output_text.delta","delta":"ok"}"#;
            trace.capture("upstream.event", first);
            baseline.capture("upstream.event", first);
            trace.capture("upstream.event", frame.as_bytes());
            baseline.capture_parsed("upstream.event", frame.as_bytes(), parsed.as_ref());
            let actual = trace.snapshot().unwrap();
            let expected = baseline.snapshot().unwrap();
            let facts = |snapshot: &Value| {
                snapshot["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|event| (event["count"].clone(), event["data"].clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                facts(&actual),
                facts(&expected),
                "depth {depth}, container {open}"
            );
        }
    }
}

#[test]
fn ordinary_trace_logs_and_serialized_snapshots_share_the_sanitized_capture_boundary() {
    // tracing 的 callsite 缓存是进程级的；隔离并行测试的注册，不修改生产日志或全局 subscriber。
    const CHILD: &str = "GATEWAY_CORE_DIAGNOSTICS_LOG_TEST";
    if std::env::var_os(CHILD).is_none() {
        let thread = std::thread::current();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap()])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "isolated log regression failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    // 仅捕获本线程的普通 trace 事件，不打开 request_dump，也不读写真实日志文件。
    let logs = Arc::new(Mutex::new(Vec::new()));
    let snapshot = tracing::subscriber::with_default(TraceLog(Arc::clone(&logs)), || {
        let trace = TraceContext::new("req_feedback");
        let exchange = trace.attempt(2).exchange("websocket");
        exchange.capture_request(
            "client.request.body",
            br#"{"type":"PRIVATE_EVENT","metadata":{"PRIVATE_KEY":"PRIVATE_VALUE","x-request-id":"PRIVATE_HEADER"},"input":[{"role":"user","content":[{"type":"input_text","text":"PRIVATE_PROMPT"}]}]}"#,
        );
        exchange.capture_named_event("upstream.event", b"{}", Some("PRIVATE_SSE_EVENT"));
        exchange.wire_event("openai", Some("PRIVATE_WIRE_EVENT"));
        exchange.headers(
            "upstream.response.headers",
            json!({"status": 429}),
            [
                ("x-request-id", b"upstream-controlled".as_slice()),
                ("authorization", b"PRIVATE_CREDENTIAL".as_slice()),
                ("set-cookie", b"PRIVATE_COOKIE".as_slice()),
            ],
        );
        let snapshot = trace.snapshot().unwrap();
        assert_eq!(snapshot["wireDumpEnabled"], false);
        assert_eq!(snapshot["wireFrames"], 0);
        snapshot
    });
    // API / 反馈导出使用的是这个 Value 的序列化结果，而不只是 Debug 表示。
    let exported = String::from_utf8(serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert!(!exported.contains("PRIVATE_"), "{exported}");
    let logs = logs.lock().unwrap();
    let output = logs.join("\n");
    assert!(!logs.is_empty(), "必须真实捕获 tracing 事件，不能空集通过");
    assert!(!output.contains("PRIVATE_"), "{output}");
    for fact in [
        "req_feedback",
        "upstream-controlled",
        "upstream.response.headers",
    ] {
        assert!(exported.contains(fact), "{exported}");
        assert!(output.contains(fact), "{output}");
    }
    assert!(output.contains("attempt_index=2"));
    assert!(output.contains("exchange_id=1"));
    assert!(output.contains("request.trace.closed"));
}

struct TraceLog(Arc<Mutex<Vec<String>>>);

impl Subscriber for TraceLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == "request_trace"
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut text = String::new();
        event.record(&mut LogFields(&mut text));
        self.0.lock().unwrap().push(text);
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

struct LogFields<'a>(&'a mut String);

impl Visit for LogFields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        write!(self.0, "{}={value:?} ", field.name()).unwrap();
    }
}
