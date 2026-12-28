use super::*;

#[tokio::test]
async fn concurrency_sweeps_overlaps_boundaries_running_and_quality_filters() {
    let Some(database) = TestDatabase::create("concurrency_sweep").await else {
        return;
    };
    let start = chrono::DateTime::from_timestamp(1_700_000_100, 0).unwrap();
    seed_observability_facts(&database.pool, start - TimeDelta::days(1))
        .await
        .unwrap();
    let range = ObservabilityRange::new(start, start + TimeDelta::minutes(30)).unwrap();
    // First bucket: one request for all 900s + overlapping 450s.
    // Second: the boundary request ends as the running request starts, peak remains one.
    for (id, begin, end, quality) in [
        ("finish_a", -3600, Some(-2700), false),
        ("finish_b", -3600, Some(-2700), false),
        ("start_a", -2700, Some(-1800), false),
        ("start_b", -2700, Some(-1800), false),
        ("start_c", -2700, Some(-1800), false),
        ("instant_boundary", -2700, Some(-2700), false),
        ("crossing", -60, Some(900), false),
        ("overlap", 0, Some(450), false),
        ("boundary", 900, Some(1350), false),
        ("running", 1350, None, false),
        ("zero", 450, Some(450), false),
        ("outside", 1800, Some(1801), false),
        ("quality", 0, Some(1800), true),
    ] {
        sqlx::query(
            "insert into model_requests
            select (jsonb_populate_record(null::model_requests, to_jsonb(mr) ||
                jsonb_build_object('id',$1::text,'started_at',$2::timestamptz,
                    'completed_at',$3::timestamptz,'deadline_at',$4::timestamptz,
                    'outcome',$5::text,'protocol',$6::text,'client_transport',$7::text,
                    'request_kind',$8::text))).*
            from model_requests mr where id='req_observe_uncommitted'",
        )
        .bind(id)
        .bind(start + TimeDelta::seconds(begin))
        .bind(end.map(|end| start + TimeDelta::seconds(end)))
        .bind(range.end + TimeDelta::hours(1))
        .bind(if end.is_some() {
            "succeeded"
        } else {
            "running"
        })
        .bind(if quality {
            "admin_quality_check"
        } else {
            "openai"
        })
        .bind(if quality { "internal" } else { "http_sse" })
        .bind(if quality {
            "account_quality_check"
        } else {
            "chat"
        })
        .execute(&database.pool)
        .await
        .unwrap();
    }
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let handoff = repository
        .usage_concurrency(
            ObservabilityRange::new(start - TimeDelta::hours(1), start - TimeDelta::minutes(15))
                .unwrap(),
            UsageRecordFilter::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        handoff
            .iter()
            .map(|point| (point.average_concurrency, point.peak_concurrency))
            .collect::<Vec<_>>(),
        [(2.0, 2), (3.0, 3), (0.0, 0)]
    );
    let points = repository
        .usage_concurrency(range, UsageRecordFilter::default())
        .await
        .unwrap();
    assert_eq!(points.len(), 2);
    assert!((points[0].average_concurrency - 1.5).abs() < 1e-9);
    assert_eq!(points[0].peak_concurrency, 2);
    assert!((points[1].average_concurrency - 1.0).abs() < 1e-9);
    assert_eq!(points[1].peak_concurrency, 1);
    let partial = repository
        .usage_concurrency(
            ObservabilityRange::new(
                start + TimeDelta::seconds(450),
                start + TimeDelta::seconds(1350),
            )
            .unwrap(),
            UsageRecordFilter::default(),
        )
        .await
        .unwrap();
    assert_eq!(partial.len(), 2);
    assert!(
        partial
            .iter()
            .all(|point| (point.average_concurrency - 1.0).abs() < 1e-9)
    );
    let filtered = repository
        .usage_concurrency(
            range,
            UsageRecordFilter {
                client_api_key_ref: Some("missing".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        filtered
            .iter()
            .all(|point| point.average_concurrency == 0.0 && point.peak_concurrency == 0)
    );
    // Official running-request intervals end at the requested range boundary.
    let future = repository
        .usage_concurrency(
            ObservabilityRange::new(
                Utc::now() + TimeDelta::hours(1),
                Utc::now() + TimeDelta::hours(2),
            )
            .unwrap(),
            UsageRecordFilter::default(),
        )
        .await
        .unwrap();
    assert!(
        future
            .iter()
            .all(|point| point.average_concurrency == 1.0 && point.peak_concurrency == 1)
    );
    database.close().await;
}
