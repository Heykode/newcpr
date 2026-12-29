use super::{CodexBackendClient, CodexRequestContext};
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path, query_param},
};

fn client(base: &str) -> CodexBackendClient {
    CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        base,
        provider_openai::OpenAiConfig::default().wire_profile_state(),
    )
}

#[tokio::test]
async fn subscription_uses_exact_bound_account_and_projects_only_safe_facts() {
    let server = MockServer::start().await;
    let account = "personal/account + A";
    Mock::given(method("GET"))
        .and(path("/backend-api/subscriptions"))
        .and(query_param("account_id", account))
        .and(header("chatgpt-account-id", account))
        .and(header("authorization", "Bearer fixture"))
        .and(header("accept", "*/*"))
        .and(header("x-openai-web-frontend", "codex_webview"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":"subscription-not-account", "plan_type":"enterprise", "secret":"ignored",
            "active_start":"2019-12-02T08:00:00+08:00",
            "account_id": account, "is_active": true, "is_delinquent": true,
            "became_delinquent_timestamp":"2019-12-05T08:00:00+08:00",
            "grace_period_end_timestamp": 1576022400,
            "active_until":" 2020-01-02T08:00:00+08:00 ", "will_renew":true,
            "billing_period":"monthly", "billing_currency":"USD"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let result = client(&format!("{}/backend-api", server.uri()))
        .fetch_subscription(
            CodexRequestContext::auxiliary(
                "Bearer fixture",
                Some(account),
                "subscription_test",
                None,
            ),
            account,
        )
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(!requests[0].headers.contains_key("origin"));
    assert!(!requests[0].headers.contains_key("referer"));
    assert_eq!(
        result.starts_at.unwrap().to_rfc3339(),
        "2019-12-02T00:00:00+00:00"
    );
    assert_eq!(result.plan_type.as_deref(), Some("enterprise"));
    assert_eq!(result.is_active, Some(true));
    assert_eq!(result.is_delinquent, Some(true));
    assert_eq!(
        result.delinquent_since.unwrap().to_rfc3339(),
        "2019-12-05T00:00:00+00:00"
    );
    assert_eq!(result.grace_ends_at.unwrap().timestamp(), 1576022400);
    assert_eq!(result.billing_period.as_deref(), Some("monthly"));
    assert_eq!(result.billing_currency.as_deref(), Some("USD"));
    assert_eq!(
        result.expires_at.unwrap().to_rfc3339(),
        "2020-01-02T00:00:00+00:00"
    );
    assert_eq!(result.will_renew, Some(true));
}

#[tokio::test]
async fn subscription_without_period_preserves_unknown_payment_status() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "plan_type": "free", "active_until": null, "is_delinquent": "false",
            "grace_period_end_timestamp": 1_576_022_400_000_i64
        })))
        .expect(1)
        .mount(&server)
        .await;
    let result = client(&server.uri())
        .fetch_subscription(
            CodexRequestContext::auxiliary("Bearer fixture", Some("account"), "req", None),
            "account",
        )
        .await
        .unwrap();
    assert_eq!(result.plan_type.as_deref(), Some("free"));
    assert_eq!(result.expires_at, None);
    assert_eq!(result.is_delinquent, None);
    assert_eq!(result.grace_ends_at, None);
}

#[tokio::test]
async fn subscription_failures_are_unknown_without_retry() {
    for response in [
        ResponseTemplate::new(200).set_body_json(json!({
            "account_id": "different", "active_until":"2026-10-01T00:00:00Z"
        })),
        ResponseTemplate::new(204),
        ResponseTemplate::new(401),
        ResponseTemplate::new(403),
        ResponseTemplate::new(404),
        ResponseTemplate::new(429),
        ResponseTemplate::new(500),
        ResponseTemplate::new(200).set_body_string("not json"),
        ResponseTemplate::new(200)
            .set_body_json(json!({"active_until":"invalid","will_renew":false})),
        ResponseTemplate::new(200).set_body_json(json!({"will_renew":true})),
        ResponseTemplate::new(200).set_body_json(json!([{"plan_type":"plus"}])),
        ResponseTemplate::new(200).set_body_json(json!(null)),
        ResponseTemplate::new(200).set_body_bytes(b"{\"plan_type\":\"\xff\"}".as_slice()),
        ResponseTemplate::new(200).set_body_string("x".repeat(65537)),
        ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(6)),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        assert!(
            client(&server.uri())
                .fetch_subscription(
                    CodexRequestContext::auxiliary("Bearer fixture", Some("account"), "req", None),
                    "account"
                )
                .await
                .is_none()
        );
    }
}

#[tokio::test]
async fn subscription_unknown_renewal_is_not_false_and_empty_account_does_not_request() {
    let server = MockServer::start().await;
    for renewal in [json!(null), json!("false"), json!(false)] {
        server.reset().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"active_until":"2026-10-01T00:00:00Z","will_renew":renewal}),
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        let result = client(&server.uri())
            .fetch_subscription(
                CodexRequestContext::auxiliary("Bearer fixture", Some("account"), "req", None),
                "account",
            )
            .await
            .unwrap();
        assert_eq!(result.will_renew, renewal.as_bool());
    }
    server.reset().await;
    assert!(
        client(&server.uri())
            .fetch_subscription(
                CodexRequestContext::auxiliary("Bearer fixture", None, "req", None),
                ""
            )
            .await
            .is_none()
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn subscription_preserves_configured_backend_path_prefix() {
    let server = MockServer::start().await;
    Mock::given(path("/proxy/backend-api/subscriptions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"active_until":"2026-10-01T00:00:00Z"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    assert!(
        client(&format!("{}/proxy/backend-api/", server.uri()))
            .fetch_subscription(
                CodexRequestContext::auxiliary("Bearer fixture", Some("account"), "req", None),
                "account"
            )
            .await
            .is_some()
    );
}
