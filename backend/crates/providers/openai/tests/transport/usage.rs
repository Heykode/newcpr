use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use provider_openai::transport::profile::{CodexWireProfile, CodexWireProfileState};
use provider_openai::transport::{
    CodexBackendClient, CodexClientError, CodexRequestContext, MAX_CODEX_USAGE_BODY_BYTES,
    OpenAiBillingUsage, build_reqwest_client, openai_billing_breakdown,
};
use reqwest::StatusCode;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const OVERSIZED_BODY_ERROR: &str = "upstream usage response exceeded the body limit";

fn billing_usage(
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
) -> OpenAiBillingUsage {
    OpenAiBillingUsage::new(
        input_tokens,
        output_tokens,
        cached_tokens,
        cache_write_tokens,
    )
}

#[test]
fn astra_billing_should_preserve_components_across_tiers_and_context_boundary() {
    // USD per million tokens, in order: input, cache read, cache write, output.
    for (tier, input, expected, multiplier) in [
        (None, 272_000, ["10", "1", "12.5", "50"], 100),
        (None, 272_001, ["20", "2", "25", "75"], 100),
        (Some("flex"), 272_000, ["5", "0.5", "6.25", "25"], 50),
        (Some("flex"), 272_001, ["10", "1", "12.5", "37.5"], 50),
        (Some("fast"), 272_000, ["20", "2", "25", "100"], 200),
        (Some("fast"), 272_001, ["40", "4", "50", "150"], 200),
        (Some("priority"), 272_001, ["40", "4", "50", "150"], 200),
        (Some("ultrafast"), 272_000, ["60", "6", "75", "300"], 600),
        (Some("ultrafast"), 272_001, ["120", "12", "150", "450"], 600),
    ] {
        let breakdown =
            openai_billing_breakdown("gpt-6-astra", billing_usage(input, 5, 20, 10), tier)
                .expect("published Astra pricing");
        let prices = [
            breakdown.input_price_per_million(),
            breakdown.cache_read_price_per_million(),
            breakdown.cache_write_price_per_million(),
            breakdown.output_price_per_million(),
        ]
        .map(|price| {
            price
                .amount()
                .to_string()
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        });
        assert_eq!(prices, expected, "tier={tier:?}, input={input}");
        assert_eq!(breakdown.multiplier_percent(), multiplier);
    }
    let breakdown = openai_billing_breakdown("gpt-6-astra", billing_usage(100, 5, 20, 10), None)
        .expect("Astra component pricing");
    assert_eq!(
        (
            breakdown.input_amount().amount().scaled(),
            breakdown.output_amount().amount().scaled(),
            breakdown.cache_read_amount().amount().scaled(),
            breakdown.cache_write_amount().amount().scaled(),
            breakdown.total_amount().amount().scaled(),
        ),
        (7_000_000, 2_500_000, 200_000, 1_250_000, 10_950_000),
    );
}

#[test]
fn gpt6_billing_should_preserve_components_tiers_and_context_boundary() {
    // Published USD/1M rates in ten-thousandths: input, cache read, cache write, output.
    for (model, rates) in [
        ("gpt-6.3-astra", [80_000, 4_000, 100_000, 400_000]),
        ("gpt-6.2-astra", [80_000, 4_000, 100_000, 400_000]),
        ("gpt-6.2-sol", [20_000, 1_000, 25_000, 100_000]),
        ("gpt-6.1-sol", [20_000_u128, 1_000, 25_000, 100_000]),
        ("gpt-6.1-terra", [10_000_u128, 500, 12_500, 50_000]),
        ("gpt-6-sol", [20_000_u128, 2_000, 25_000, 100_000]),
        ("gpt-6-luna", [1_000_u128, 100, 1_250, 5_000]),
    ] {
        for input in [100, 272_000, 272_001] {
            let long_context = input > 272_000;
            let standard_rates = if long_context {
                [rates[0] * 2, rates[1] * 2, rates[2] * 2, rates[3] * 3 / 2]
            } else {
                rates
            };
            let quantities = [u128::from(input - 30), 20, 10, 5];
            let standard_total: u128 = standard_rates
                .iter()
                .zip(quantities)
                .map(|(rate, quantity)| rate * quantity)
                .sum();
            for (tier, multiplier) in [
                (None, 100_u32),
                (Some("default"), 100),
                (Some("standard"), 100),
                (Some("flex"), 50),
                (Some("fast"), 200),
                (Some("priority"), 200),
                (Some("ultrafast"), 600),
            ] {
                if tier == Some("flex")
                    && (model.starts_with("gpt-6.2-") || model == "gpt-6.3-astra")
                {
                    assert!(
                        openai_billing_breakdown(model, billing_usage(input, 5, 20, 10), tier)
                            .is_none()
                    );
                    continue;
                }
                if tier == Some("ultrafast")
                    && !matches!(model, "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-sol")
                {
                    continue;
                }
                let breakdown =
                    openai_billing_breakdown(model, billing_usage(input, 5, 20, 10), tier)
                        .expect("published GPT-6 family pricing");
                let expected_rates = standard_rates.map(|rate| rate * u128::from(multiplier) / 100);
                let prices = [
                    breakdown.input_price_per_million(),
                    breakdown.cache_read_price_per_million(),
                    breakdown.cache_write_price_per_million(),
                    breakdown.output_price_per_million(),
                ]
                .map(|price| price.amount().scaled());
                let amounts = [
                    breakdown.input_amount(),
                    breakdown.cache_read_amount(),
                    breakdown.cache_write_amount(),
                    breakdown.output_amount(),
                ]
                .map(|amount| amount.amount().scaled());
                let expected_amounts =
                    std::array::from_fn(|index| expected_rates[index] * quantities[index]);
                assert_eq!(
                    prices,
                    expected_rates.map(|rate| rate * 1_000_000),
                    "{model}, tier={tier:?}, input={input}"
                );
                assert_eq!(amounts, expected_amounts);
                assert_eq!(
                    breakdown.total_amount().amount().scaled(),
                    expected_amounts.iter().sum::<u128>()
                );
                assert_eq!(
                    breakdown.standard_amount().amount().scaled(),
                    standard_total
                );
                assert_eq!(breakdown.multiplier_percent(), multiplier);
                assert_eq!(breakdown.long_context_billing_applied(), long_context);
                assert_eq!(breakdown.service_tier(), Some(tier.unwrap_or("default")));
            }
        }
    }
}

#[test]
fn billing_breakdown_should_preserve_input_output_and_cache_components() {
    let breakdown = openai_billing_breakdown("gpt-5.6-sol", billing_usage(100, 5, 20, 10), None)
        .expect("known model pricing");

    assert_eq!(breakdown.input_amount().amount().scaled(), 3_500_000);
    assert_eq!(breakdown.output_amount().amount().scaled(), 1_500_000);
    assert_eq!(breakdown.cache_read_amount().amount().scaled(), 100_000);
    assert_eq!(breakdown.cache_write_amount().amount().scaled(), 625_000);
    assert_eq!(breakdown.total_amount().amount().scaled(), 5_725_000);
    assert_eq!(breakdown.service_tier(), Some("default"));
    assert_eq!(breakdown.multiplier_percent(), 100);
}

#[test]
fn billing_breakdown_should_use_latest_gpt_5_6_and_cached_input_prices() {
    let terra = openai_billing_breakdown("gpt-5.6-terra", billing_usage(1, 1, 0, 0), None)
        .expect("gpt-5.6-terra standard pricing");
    assert_eq!(terra.total_amount().amount().scaled(), 140_000);

    let terra_fast =
        openai_billing_breakdown("gpt-5.6-terra", billing_usage(1, 1, 0, 0), Some("fast"))
            .expect("gpt-5.6-terra fast pricing");
    assert_eq!(terra_fast.total_amount().amount().scaled(), 280_000);

    let terra_long =
        openai_billing_breakdown("gpt-5.6-terra", billing_usage(272_001, 0, 0, 0), None)
            .expect("gpt-5.6-terra long-context pricing");
    assert_eq!(terra_long.total_amount().amount().scaled(), 10_880_040_000);

    let luna = openai_billing_breakdown("gpt-5.6-luna", billing_usage(1, 1, 0, 0), None)
        .expect("gpt-5.6-luna standard pricing");
    assert_eq!(luna.total_amount().amount().scaled(), 14_000);

    let gpt_4o = openai_billing_breakdown("gpt-4o", billing_usage(1, 1, 1, 0), None)
        .expect("gpt-4o cached-input pricing");
    assert_eq!(gpt_4o.total_amount().amount().scaled(), 112_500);

    let gpt_4o_mini = openai_billing_breakdown("gpt-4o-mini", billing_usage(1, 1, 1, 0), None)
        .expect("gpt-4o-mini cached-input pricing");
    assert_eq!(gpt_4o_mini.total_amount().amount().scaled(), 6_750);
}

#[test]
fn billing_breakdown_should_apply_fast_and_flex_tiers_without_guessing_unknown_models() {
    let fast = openai_billing_breakdown("gpt-5.4", billing_usage(1, 1, 0, 0), Some("fast"))
        .expect("fast pricing");
    let flex = openai_billing_breakdown("gpt-5.4", billing_usage(1, 1, 0, 0), Some("flex"))
        .expect("flex pricing");

    assert_eq!(fast.total_amount().amount().scaled(), 350_000);
    assert_eq!(fast.service_tier(), Some("fast"));
    assert_eq!(fast.multiplier_percent(), 200);
    assert_eq!(flex.total_amount().amount().scaled(), 87_500);
    assert_eq!(flex.multiplier_percent(), 50);
    assert!(openai_billing_breakdown("unknown-model", billing_usage(1, 1, 0, 0), None).is_none());
}

#[test]
fn billing_breakdown_should_use_official_fast_long_context_prices() {
    let breakdown =
        openai_billing_breakdown("gpt-5.6-sol", billing_usage(272_001, 1, 1, 1), Some("fast"))
            .expect("gpt-5.6-sol fast long-context pricing");

    assert_eq!(
        (
            breakdown.input_price_per_million().amount().scaled(),
            breakdown.cache_read_price_per_million().amount().scaled(),
            breakdown.cache_write_price_per_million().amount().scaled(),
            breakdown.output_price_per_million().amount().scaled(),
        ),
        (
            200_000_000_000,
            20_000_000_000,
            250_000_000_000,
            900_000_000_000,
        )
    );
}

#[test]
fn billing_breakdown_should_fail_closed_for_unpublished_prices() {
    assert_eq!(
        (
            openai_billing_breakdown("gpt-5.5", billing_usage(272_001, 1, 0, 0), Some("fast"))
                .is_none(),
            openai_billing_breakdown("gpt-5.5-pro", billing_usage(1, 1, 0, 0), Some("fast"))
                .is_none(),
            openai_billing_breakdown("gpt-5.3-codex-spark", billing_usage(1, 1, 0, 0), None)
                .is_none(),
            openai_billing_breakdown("gpt-4o", billing_usage(1, 1, 0, 0), Some("flex")).is_none(),
        ),
        (true, true, true, true)
    );
}

#[test]
fn billing_breakdown_should_use_official_gpt_4o_fast_prices() {
    let breakdown = openai_billing_breakdown("gpt-4o", billing_usage(1, 1, 1, 0), Some("priority"))
        .expect("gpt-4o fast pricing");

    assert_eq!(
        (
            breakdown.cache_read_price_per_million().amount().scaled(),
            breakdown.output_price_per_million().amount().scaled(),
            breakdown.standard_amount().amount().scaled(),
            breakdown.total_amount().amount().scaled(),
            breakdown.multiplier_percent(),
        ),
        (21_250_000_000, 170_000_000_000, 112_500, 191_250, 170,)
    );
}

#[test]
fn billing_breakdown_should_use_published_flex_cache_price() {
    let breakdown = openai_billing_breakdown("gpt-5.4", billing_usage(1, 0, 1, 0), Some("flex"))
        .expect("gpt-5.4 flex pricing");

    assert_eq!(
        breakdown.cache_read_price_per_million().amount().scaled(),
        1_300_000_000
    );
}

#[test]
fn billing_breakdown_should_switch_only_after_the_long_context_threshold() {
    let boundary = openai_billing_breakdown("gpt-5.4", billing_usage(272_000, 0, 0, 0), None)
        .expect("short-context boundary");
    let long = openai_billing_breakdown("gpt-5.4", billing_usage(272_001, 0, 0, 0), None)
        .expect("long-context pricing");
    assert!(!boundary.long_context_billing_applied());
    assert!(long.long_context_billing_applied());
    assert!(
        long.calculated_cost()
            .into_estimate()
            .breakdown()
            .unwrap()
            .long_context_billing_applied()
    );

    assert_eq!(
        boundary.input_price_per_million().amount().scaled(),
        25_000_000_000
    );
    assert_eq!(
        long.input_price_per_million().amount().scaled(),
        50_000_000_000
    );
    assert!(openai_billing_breakdown("gpt-5.4", billing_usage(1, 0, 2, 0), None).is_none());
}

#[tokio::test]
async fn exact_limit_success_body_should_be_accepted() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(usage_body(MAX_CODEX_USAGE_BODY_BYTES), "application/json"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let usage = client(&server.uri())
        .fetch_usage(context())
        .await
        .expect("exact-limit usage body");

    assert!(usage["rate_limit"].is_object());
}

#[test]
fn billing_should_use_explicit_variant_prices_and_verified_snapshots() {
    // 每个用例包含一个普通输入 token 和一个输出 token，金额单位为 USD ticks。
    for (model, expected) in [
        ("gpt-5.6-cyber", 875_000),
        ("gpt-5.5-cyber", 875_000),
        ("gpt-daybreak-red-latest", 875_000),
        ("gpt-daybreak-blue-latest", 350_000),
        ("chat-latest", 350_000),
        ("gpt-5.4-2026-03-05", 175_000),
        (" OpenAI/GPT-4o-2024-08-06 ", 125_000),
        ("gpt-4o-2024-05-13", 200_000),
        ("gpt-3.5-turbo-0125", 20_000),
        ("gpt-3.5-turbo-1106", 30_000),
    ] {
        let billing =
            openai_billing_breakdown(model, billing_usage(1, 1, 0, 0), None).expect(model);
        assert_eq!(
            billing.total_amount().amount().scaled(),
            expected,
            "{model}"
        );
    }
}

#[test]
fn billing_should_not_price_shutdown_models_or_restore_them_through_aliases() {
    // 固定官方增量中的旧型号不能再由同族基础型号或服务档位兜底。
    for model in [
        "gpt-4-0314",
        "gpt-5-codex",
        "gpt-5.1-codex",
        "gpt-5.1-codex-max",
        "gpt-5.1-codex-mini",
        "gpt-5.2-codex",
        "gpt-5-chat-latest",
        "gpt-5.1-chat-latest",
        "gpt-5.2-chat-latest",
        "gpt-5.3-chat-latest",
    ] {
        for normalized in [
            model.to_owned(),
            format!(" OpenAI/{} ", model.to_uppercase()),
        ] {
            for tier in [
                None,
                Some("default"),
                Some("standard"),
                Some("flex"),
                Some("fast"),
                Some("priority"),
            ] {
                assert!(
                    openai_billing_breakdown(&normalized, billing_usage(100, 10, 20, 0), tier)
                        .is_none(),
                    "{normalized} {tier:?}"
                );
            }
        }
    }
}

#[test]
fn billing_should_keep_active_base_models_and_not_yet_shutdown_snapshots() {
    for (model, expected) in [
        ("gpt-5", 112_500),
        ("gpt-5.1", 112_500),
        ("gpt-5.2", 157_500),
        ("gpt-5.3-codex", 157_500),
        ("gpt-3.5-turbo-instruct", 35_000),
        ("gpt-3.5-turbo-1106", 30_000),
        ("gpt-4", 900_000),
        ("gpt-4-0613", 900_000),
        ("gpt-4-turbo-2024-04-09", 400_000),
        ("gpt-4o-2024-05-13", 200_000),
        ("gpt-4.1-nano", 5_000),
        ("o1", 750_000),
        ("o1-pro", 7_500_000),
        ("o3-mini", 55_000),
        ("o4-mini", 55_000),
    ] {
        let breakdown =
            openai_billing_breakdown(model, billing_usage(1, 1, 0, 0), None).expect(model);
        assert_eq!(
            breakdown.total_amount().amount().scaled(),
            expected,
            "{model}"
        );
    }
}

#[test]
fn billing_should_not_inherit_prices_for_unknown_models_or_tiers() {
    for model in [
        "gpt-6.1-sol-future",
        "gpt-6.1-sol-2099-01-01",
        "gpt-6-astra-future",
        "gpt-6-astra-2099-01-01",
        "gpt-6-sol-future",
        "gpt-6-sol-2099-01-01",
        "gpt-6-luna-future",
        "gpt-6-luna-2099-01-01",
        "gpt-5.6-sol-wm",
        "gpt-5.6-cyber-future",
        "gpt-5.4-cyber",
        "gpt-5.3-codex-spark",
        "gpt-4.5-preview",
        "gpt-4-32k",
        "gpt-5.4:custom",
        "gpt-5.4.1",
    ] {
        assert!(
            openai_billing_breakdown(model, billing_usage(1, 1, 0, 0), None).is_none(),
            "{model}"
        );
    }
    for (model, input, tier) in [
        ("gpt-5.6-cyber", 272_001, None),
        ("gpt-5.5-cyber", 272_001, None),
        ("gpt-5.6-cyber", 1, Some("fast")),
        ("gpt-5.3-codex", 1, Some("flex")),
        ("gpt-6-astra", 1, Some("auto")),
        ("gpt-6-astra", 1, Some("unknown-tier")),
        ("gpt-6-sol", 1, Some("auto")),
        ("gpt-6-luna", 1, Some("ultrafast")),
    ] {
        assert!(
            openai_billing_breakdown(model, billing_usage(input, 1, 0, 0), tier).is_none(),
            "{model} {tier:?}"
        );
    }
}

#[test]
fn billing_should_reject_overlapping_or_overflowing_cache_counts() {
    for (input, cached, written) in [(100, 20, 90), (100, 0, 101), (u64::MAX, u64::MAX, 1)] {
        assert!(
            openai_billing_breakdown(
                "gpt-6-astra",
                billing_usage(input, 0, cached, written),
                None
            )
            .is_none()
        );
    }
    let cyber = openai_billing_breakdown("gpt-5.6-cyber", billing_usage(100, 10, 20, 10), None)
        .expect("已公开的 Cyber 缓存写价格");
    assert_eq!(
        cyber.cache_write_price_per_million().amount().to_string(),
        "15.6250000000"
    );
    assert_eq!(cyber.total_amount().amount().scaled(), 18_062_500);
}

#[tokio::test]
async fn cli_usage_should_only_send_core_account_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "rate_limit": { "limit_reached": false }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let usage = client(&server.uri())
        .fetch_usage(CodexRequestContext {
            response_control: None,
            trace: None,
            authorization: "Bearer oauth-access",
            account_id: Some("acct_123"),
            request_id: "req_usage_headers",
            turn_state: Some("turn-state"),
            turn_metadata: Some("turn-meta"),
            version: Some("26.318.11754"),
            codex_window_id: Some("cw_1"),
            parent_thread_id: Some("parent-1"),
            cookie_header: Some("session=old"),
            installation_id: Some("install-1"),
            provider_account_id: None,
            session_id: Some("session-1"),
            thread_id: Some("thread-1"),
            client_request_id: Some("client-request-1"),
            account_selection: Default::default(),
        })
        .await
        .expect("usage response");

    assert_eq!(usage["rate_limit"]["limit_reached"], false);
    let requests = server
        .received_requests()
        .await
        .expect("received usage request");
    let headers = &requests[0].headers;
    for (name, expected) in [
        ("authorization", "Bearer oauth-access"),
        ("chatgpt-account-id", "acct_123"),
        ("accept", "*/*"),
        ("accept-encoding", "zstd,gzip"),
        ("cookie", "session=old"),
    ] {
        assert_eq!(
            headers.get(name).and_then(|value| value.to_str().ok()),
            Some(expected),
            "unexpected {name} header"
        );
    }
    assert_eq!(
        headers
            .get("user-agent")
            .and_then(|value| value.to_str().ok()),
        Some("codex_cli_rs/0.144.0 (linux 6.8; x86_64) xterm")
    );
    let quota_header_names = headers
        .keys()
        .map(|name| name.as_str())
        .filter(|name| *name != "host")
        .collect::<BTreeSet<_>>();
    assert_eq!(
        quota_header_names,
        BTreeSet::from([
            "accept",
            "accept-encoding",
            "authorization",
            "chatgpt-account-id",
            "cookie",
            "user-agent",
        ])
    );
    for forbidden in [
        "content-type",
        "originator",
        "sec-ch-ua",
        "x-openai-internal-codex-residency",
        "x-client-request-id",
        "x-codex-installation-id",
        "session_id",
        "session-id",
        "thread-id",
        "x-codex-window-id",
        "x-codex-turn-state",
        "x-codex-turn-metadata",
        "x-codex-beta-features",
        "x-responsesapi-include-timing-metrics",
        "version",
        "x-codex-parent-thread-id",
    ] {
        assert!(
            headers.get(forbidden).is_none(),
            "unexpected {forbidden} header"
        );
    }
}

#[tokio::test]
async fn usage_not_found_should_preserve_status_without_a_nonofficial_fallback() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(404).set_body_string("missing"))
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server.uri())
        .fetch_usage(context())
        .await
        .expect_err("usage 404");
    let CodexClientError::Upstream { status, .. } = error else {
        panic!("expected upstream status");
    };
    assert_eq!(status, StatusCode::NOT_FOUND);

    let requests = server.received_requests().await.expect("usage requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/api/codex/usage");
}

#[tokio::test]
async fn content_length_over_limit_success_body_should_be_rejected() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            usage_body(MAX_CODEX_USAGE_BODY_BYTES + 1),
            "application/json",
        ))
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server.uri())
        .fetch_usage(context())
        .await
        .expect_err("over-limit success body");

    assert_oversized_error(error, StatusCode::BAD_GATEWAY, None);
}

#[tokio::test]
async fn content_length_over_limit_error_body_should_keep_only_safe_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "7")
                .set_body_bytes(vec![b's'; MAX_CODEX_USAGE_BODY_BYTES + 1]),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server.uri())
        .fetch_usage(context())
        .await
        .expect_err("over-limit error body");

    assert_oversized_error(error, StatusCode::TOO_MANY_REQUESTS, Some(7));
}

#[tokio::test]
async fn compressed_error_body_uses_the_decoded_limit_and_preserves_retry_after() {
    let server = MockServer::start().await;
    let body =
        zstd::stream::encode_all(&vec![b'x'; MAX_CODEX_USAGE_BODY_BYTES + 1][..], 1).unwrap();
    assert!(body.len() < MAX_CODEX_USAGE_BODY_BYTES);
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "7")
                .insert_header("content-encoding", "zstd")
                .set_body_bytes(body),
        )
        .expect(1)
        .mount(&server)
        .await;
    let error = client(&server.uri())
        .fetch_usage(context())
        .await
        .unwrap_err();
    assert_oversized_error(error, StatusCode::TOO_MANY_REQUESTS, Some(7));
}

#[tokio::test]
async fn retry_after_http_date_should_be_converted_to_remaining_seconds() {
    let server = MockServer::start().await;
    let retry_at = (Utc::now() + chrono::TimeDelta::seconds(90))
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", retry_at.as_str())
                .set_body_raw(
                    r#"{"error":{"message":"rate limited"}}"#,
                    "application/json",
                ),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server.uri())
        .fetch_usage(context())
        .await
        .expect_err("http-date rate limit");

    let CodexClientError::Upstream {
        status,
        retry_after_seconds,
        ..
    } = error
    else {
        panic!("expected an upstream rate-limit error");
    };
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let seconds = retry_after_seconds.expect("http-date retry-after should yield seconds");
    assert!(
        (1..=90).contains(&seconds),
        "expected remaining seconds within 90s, got {seconds}"
    );
}

#[tokio::test]
async fn retry_after_http_date_in_the_past_should_preserve_zero_delay() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "Mon, 01 Jan 2001 00:00:00 GMT")
                .set_body_raw(
                    r#"{"error":{"message":"rate limited"}}"#,
                    "application/json",
                ),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server.uri())
        .fetch_usage(context())
        .await
        .expect_err("http-date rate limit");

    let CodexClientError::Upstream {
        retry_after_seconds,
        ..
    } = error
    else {
        panic!("expected an upstream rate-limit error");
    };
    assert_eq!(retry_after_seconds, Some(0));
}

#[tokio::test]
async fn chunked_body_over_limit_should_be_rejected_without_content_length() {
    let (base_url, server) = spawn_chunked_server(usage_body(MAX_CODEX_USAGE_BODY_BYTES + 1));

    let error = client(&base_url)
        .fetch_usage(context())
        .await
        .expect_err("over-limit chunked body");
    server.join().expect("chunked server thread");

    assert_oversized_error(error, StatusCode::BAD_GATEWAY, None);
}

fn assert_oversized_error(
    error: CodexClientError,
    expected_status: StatusCode,
    expected_retry_after: Option<u64>,
) {
    let CodexClientError::Upstream {
        status,
        retry_after_seconds,
        body,
        ..
    } = error
    else {
        panic!("expected a bounded upstream error");
    };
    assert_eq!(status, expected_status);
    assert_eq!(retry_after_seconds, expected_retry_after);
    assert_eq!(body, OVERSIZED_BODY_ERROR);
}

fn usage_body(size: usize) -> Vec<u8> {
    const PREFIX: &[u8] = br#"{"rate_limit":{},"padding":""#;
    const SUFFIX: &[u8] = br#""}"#;
    assert!(size >= PREFIX.len() + SUFFIX.len());
    let mut body = Vec::with_capacity(size);
    body.extend_from_slice(PREFIX);
    body.resize(size - SUFFIX.len(), b'p');
    body.extend_from_slice(SUFFIX);
    assert_eq!(body.len(), size);
    body
}

fn spawn_chunked_server(body: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind chunked test server");
    let address = listener.local_addr().expect("chunked server address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept usage request");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set request timeout");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4 * 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).expect("read usage request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n",
            )
            .expect("write chunked headers");
        for chunk in body.chunks(8 * 1024) {
            if write!(stream, "{:x}\r\n", chunk.len()).is_err()
                || stream.write_all(chunk).is_err()
                || stream.write_all(b"\r\n").is_err()
            {
                return;
            }
        }
        let _ = stream.write_all(b"0\r\n\r\n");
    });
    (format!("http://{address}"), server)
}

fn client(base_url: &str) -> CodexBackendClient {
    CodexBackendClient::new(
        build_reqwest_client().expect("build Codex client"),
        base_url,
        profile(),
    )
}

fn profile() -> CodexWireProfileState {
    CodexWireProfileState::new(CodexWireProfile {
        client_kind: provider_openai::transport::profile::selection::ClientKind::Cli,
        raw_user_agent: Some("codex_cli_rs/0.144.0 (linux 6.8; x86_64) xterm".to_owned()),
        installation_seed: None,
        originator: "codex_cli_rs".to_owned(),
        codex_version: "0.144.0".to_owned(),
        desktop_version: String::new(),
        desktop_build: String::new(),
        chromium_major: None,
        os_type: "linux".to_owned(),
        os_version: "6.8".to_owned(),
        arch: "x86_64".to_owned(),
        terminal: "xterm".to_owned(),
        passthrough: false,
        residency: None,
        account_routing_override: None,
        location: Default::default(),
        verified_at: Utc
            .with_ymd_and_hms(2026, 7, 18, 0, 0, 0)
            .single()
            .expect("valid fixture time"),
    })
}

fn context() -> CodexRequestContext<'static> {
    CodexRequestContext {
        response_control: None,
        trace: None,
        authorization: "Bearer oauth-access",
        account_id: Some("acct_123"),
        request_id: "req_usage_limit",
        turn_state: None,
        turn_metadata: None,
        version: None,
        codex_window_id: None,
        parent_thread_id: None,
        cookie_header: None,
        installation_id: None,
        provider_account_id: None,
        session_id: None,
        thread_id: None,
        client_request_id: None,
        account_selection: Default::default(),
    }
}
