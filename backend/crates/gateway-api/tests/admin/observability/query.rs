//! 查询 wire 校验的固定合同测试。

use gateway_api::admin::observability::{
    DashboardQuery, DiagnosticDimension, DiagnosticsQuery, OpsQuery, TrendKind, UsageQuery,
    parse_attempt_index, parse_datetime, parse_status,
};
use serde_json::json;

#[tokio::test]
async fn request_status_filter_accepts_known_values_and_rejects_unknown_values() {
    use crate::admin::{AdminTestFixture, AdminTestState};
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (query, expected) in [
        ("", StatusCode::OK),
        ("?recordStatus=success", StatusCode::OK),
        ("?recordStatus=error", StatusCode::OK),
        ("?recordStatus=all", StatusCode::OK),
        ("?upstreamTransport=local_tokenizer", StatusCode::OK),
        ("?clientTransport=local_tokenizer", StatusCode::BAD_REQUEST),
        ("?recordStatus=unknown", StatusCode::BAD_REQUEST),
        ("?recordStatus=error&errorOrigin=proxy", StatusCode::OK),
        ("?recordStatus=error&errorOrigin=upstream", StatusCode::OK),
        ("?recordStatus=error&errorOrigin=connection", StatusCode::OK),
        ("?recordStatus=error&errorOrigin=unknown", StatusCode::OK),
        (
            "?recordStatus=error&errorOrigin=invalid",
            StatusCode::BAD_REQUEST,
        ),
        (
            "?recordStatus=success&errorOrigin=proxy",
            StatusCode::BAD_REQUEST,
        ),
        (
            "?recordStatus=all&errorOrigin=proxy",
            StatusCode::BAD_REQUEST,
        ),
        ("?errorOrigin=proxy", StatusCode::BAD_REQUEST),
    ] {
        let response = gateway_api::admin::observability::router::<AdminTestState>()
            .with_state(fixture.state())
            .oneshot(
                Request::builder()
                    .uri(format!("/api/admin/usage/records{query}"))
                    .header("x-request-id", "req_status_filter")
                    .header(header::COOKIE, "cpr_admin_session=valid-session")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

#[test]
fn dashboard_query_should_parse_terminal_trend_kinds() {
    let query: DashboardQuery = serde_json::from_value(json!({"kind": "errors"})).unwrap();
    assert_eq!(query.trend_kind().unwrap(), TrendKind::Errors);
}

#[tokio::test]
async fn analytics_queries_reject_list_only_status_and_error_origin() {
    use crate::admin::{AdminTestFixture, AdminTestState};
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let router =
        gateway_api::admin::observability::router::<AdminTestState>().with_state(fixture.state());
    for (path, base) in [
        ("/api/admin/usage/records/summary", "provider=openai"),
        ("/api/admin/usage/insights/overview", "provider=openai"),
        ("/api/admin/usage/insights/health", "provider=openai"),
        ("/api/admin/usage/insights/performance", "metric=latency"),
        ("/api/admin/usage/insights/cost", "metric=cost"),
    ] {
        for (extra, expected) in [
            // 合法查询进入测试 Store；此夹具没有配置汇总数据，返回 503。
            ("", StatusCode::SERVICE_UNAVAILABLE),
            ("&errorOrigin=proxy", StatusCode::BAD_REQUEST),
            ("&recordStatus=error", StatusCode::BAD_REQUEST),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("{path}?{base}{extra}"))
                        .header("x-request-id", "req_analytics_filter")
                        .header(header::COOKIE, "cpr_admin_session=valid-session")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path}?{base}{extra}");
        }
    }
}

#[test]
fn dashboard_query_should_reject_unknown_trend_kind() {
    let query: DashboardQuery = serde_json::from_value(json!({"kind": "secret"})).unwrap();
    assert_eq!(query.trend_kind().unwrap_err().field(), "kind");
}

#[test]
fn usage_query_should_accept_element_plus_pagination() {
    let query: UsageQuery = serde_json::from_value(json!({
        "currentPage": 129,
        "pageSize": 10
    }))
    .unwrap();
    assert_eq!(query.validate_pagination().unwrap(), (129, 10));
}

#[test]
fn usage_query_should_reject_removed_total_toggle() {
    assert!(serde_json::from_value::<UsageQuery>(json!({"includeTotal": true})).is_err());
}

#[test]
fn usage_query_should_reject_removed_cursor_contract() {
    assert!(serde_json::from_value::<UsageQuery>(json!({"cursor": "opaque"})).is_err());
}

#[test]
fn usage_query_should_reject_nonstandard_page_name() {
    assert!(serde_json::from_value::<UsageQuery>(json!({"page": 1})).is_err());
}

#[test]
fn ops_query_should_reject_page_size_above_terminal_limit() {
    let query: OpsQuery = serde_json::from_value(json!({"pageSize": 101})).unwrap();
    assert_eq!(query.validate_pagination().unwrap_err().field(), "pageSize");
}

#[test]
fn ops_query_should_reject_removed_filters() {
    assert!(serde_json::from_value::<OpsQuery>(json!({"failureClass": "rate_limited"})).is_err());
}

#[test]
fn observability_query_shared_filters_parse_real_url_parameters() {
    use axum::extract::Query;
    for suffix in [
        "accountIds=acct_a%2Cacct_b&accountSearch=team&clientStatusCode=502&upstreamStatusCode=403&minLatencyMs=100&upstreamMode=excel",
        "route=responses&requestedModel=model-a&errorScope=events&errorPhase=read_body",
    ] {
        let uri = format!("/?{suffix}").parse().unwrap();
        let usage = Query::<UsageQuery>::try_from_uri(&uri).expect("usage URL query");
        usage.details.filter().expect("valid usage details");
        let errors = Query::<OpsQuery>::try_from_uri(&uri).expect("ops URL query");
        errors.details.filter().expect("valid error details");
        let diagnostics =
            Query::<DiagnosticsQuery>::try_from_uri(&uri).expect("diagnostics URL query");
        diagnostics
            .details
            .filter()
            .expect("valid diagnostics details");
    }
}

#[test]
fn observability_query_shared_filters_reject_invalid_ranges() {
    for (field, code) in [("clientStatusCode", 99), ("upstreamStatusCode", 600)] {
        let query: OpsQuery = serde_json::from_value(json!({(field): code})).unwrap();
        assert_eq!(query.details.filter().unwrap_err().field(), field);
    }
    for value in [
        json!({"minLatencyMs": 2, "maxLatencyMs": 1}),
        json!({"clientStatusCode": 99}),
        json!({"upstreamStatusCode": 600}),
        json!({"upstreamMode": "guessed"}),
        json!({"clientIp": "not-an-ip"}),
        json!({"accountIds": vec!["a"; 51].join(",")}),
    ] {
        let query: UsageQuery = serde_json::from_value(value).unwrap();
        assert!(query.details.filter().is_err());
    }
}

#[test]
fn diagnostics_query_should_keep_wire_dimension_name() {
    let query: DiagnosticsQuery =
        serde_json::from_value(json!({"dimension": "failure_class"})).unwrap();
    assert_eq!(query.dimension().unwrap(), DiagnosticDimension::Failure);
    assert_eq!(DiagnosticDimension::Failure.display_name(), "failureClass");
}

#[test]
fn key_model_diagnostics_should_default_to_bounded_pages() {
    let query: DiagnosticsQuery = serde_json::from_value(json!({"dimension": "keyModel"})).unwrap();
    let dimension = query.dimension().unwrap();
    assert_eq!(dimension, DiagnosticDimension::KeyModel);
    assert_eq!(dimension.display_name(), "keyModel");
    let page = query.page(dimension).unwrap().unwrap();
    assert_eq!(page.current_page, 1);
    assert_eq!(page.page_size.get(), 20);
}

#[test]
fn diagnostics_pagination_should_reject_invalid_pages_and_other_dimensions() {
    for (value, field) in [
        (
            json!({"dimension": "keyModel", "currentPage": 0}),
            "currentPage",
        ),
        (json!({"dimension": "keyModel", "pageSize": 0}), "pageSize"),
        (
            json!({"dimension": "keyModel", "pageSize": 101}),
            "pageSize",
        ),
        (json!({"dimension": "model", "currentPage": 1}), "dimension"),
        (json!({"dimension": "apiKey", "pageSize": 20}), "dimension"),
    ] {
        let query: DiagnosticsQuery = serde_json::from_value(value).unwrap();
        assert_eq!(
            query.page(query.dimension().unwrap()).unwrap_err().field(),
            field
        );
    }
    let query: DiagnosticsQuery = serde_json::from_value(json!({
        "dimension": "keyModel", "currentPage": 2, "pageSize": 100,
    }))
    .unwrap();
    let page = query.page(query.dimension().unwrap()).unwrap().unwrap();
    assert_eq!(page.current_page, 2);
    assert_eq!(page.page_size.get(), 100);
    assert!(
        DiagnosticsQuery::default()
            .page(DiagnosticDimension::Model)
            .unwrap()
            .is_none()
    );
    assert!(
        serde_json::from_value::<DiagnosticsQuery>(json!({
            "dimension": "keyModel", "currentPage": -1,
        }))
        .is_err()
    );
}

#[test]
fn scalar_query_parsers_should_reject_out_of_range_values_without_echoing_input() {
    assert_eq!(parse_status(Some(99)).unwrap_err().field(), "statusCode");
    assert_eq!(
        parse_attempt_index(Some(0)).unwrap_err().field(),
        "attemptIndex"
    );
    assert_eq!(
        parse_datetime(Some("not-a-time")).unwrap_err().field(),
        "timeRange"
    );
}
