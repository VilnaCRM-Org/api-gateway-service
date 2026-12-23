use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    AccessDecision, AccessLogCursor, AccessLogFilter, AccessLogQuery as _, AccessLogQueryError,
    AccessLogSearch, AccessRecord, DecisionReason, SubjectKind,
};
use rstest::rstest;
use serde_json::{Map, Value, json};

use super::super::tests::{ScriptedTransport, id, range, search};
use super::super::{LokiQueryTransport, LokiResponse};
use super::VictoriaLogsAccessLogQuery;

fn adapter(transport: &Arc<ScriptedTransport>) -> VictoriaLogsAccessLogQuery {
    let transport: Arc<dyn LokiQueryTransport> = Arc::<ScriptedTransport>::clone(transport);
    VictoriaLogsAccessLogQuery::new(transport, "http://logs:9428/", "iam-gateway", "test")
}

/// The fields of the decision `n` as `VictoriaLogs` answers them, `nanos` after its second.
fn fields(n: u64, nanos: u64) -> Map<String, Value> {
    let fields = json!({
        "_time": format!("2026-12-23T21:08:40.{nanos:09}Z"),
        "_msg": "missing _msg field",
        "_stream": "{app=\"iam-gateway\"}",
        "app": "iam-gateway",
        "lane": "audit",
        "kind": "record",
        "decision_id": id(n).to_string(),
        "occurred_at": "1798060120000000",
        "method": "GET",
        "host": "api.example.test",
        "status": "403",
        "upstream": "none",
        "latency_us": "10",
        "bytes_in": "0",
        "bytes_out": "7",
        "decision": "deny",
        "reason": "permission_missing",
        "denied": "[]",
    });
    serde_json::from_value(fields).unwrap()
}

fn answer(entries: &[Map<String, Value>]) -> LokiResponse {
    let lines: Vec<String> = entries
        .iter()
        .map(|fields| format!("{}\n", Value::Object(fields.clone())))
        .collect();
    LokiResponse {
        status: 200,
        body: lines.concat().into_bytes(),
    }
}

fn changed(name: &str, value: Option<&str>) -> Map<String, Value> {
    let mut fields = fields(1, 0);
    match value {
        Some(value) => fields.insert(name.to_owned(), json!(value)),
        None => fields.remove(name),
    };
    fields
}

#[tokio::test]
async fn a_search_asks_for_the_range_the_filters_and_the_order_of_a_page() {
    let transport = ScriptedTransport::answering(vec![Ok(answer(&[]))]);
    let filtered = AccessLogSearch {
        filter: AccessLogFilter {
            decision: Some(AccessDecision::Deny),
            upstream: Some("user-service".to_owned()),
            subject_id: Some("a\" or *".to_owned()),
            status: Some(403),
            ..AccessLogFilter::default()
        },
        ..search(None, 3)
    };

    adapter(&transport).search(&filtered).await.unwrap();

    let query = "{app=\"iam-gateway\",env=\"test\",lane=\"audit\",decision=\"deny\",\
                 upstream=\"user-service\"} subject_id:=\"a\\\" or *\" status:=\"403\" \
                 | sort by (_time desc, decision_id desc) limit 3";
    assert_eq!(
        transport.urls(),
        [format!(
            "http://logs:9428/select/logsql/query?query={}&start=0&end=1000000000000",
            super::super::logql::percent_encode(query)
        )]
    );
}

#[tokio::test]
async fn an_entry_is_the_record_that_the_gateway_pushed() {
    let mut full = fields(1, 7);
    for (name, value) in [
        ("route_id", id(8).to_string()),
        ("route_template", "/users/{id}".to_owned()),
        ("upstream", "user-service".to_owned()),
        ("subgraph", "users".to_owned()),
        ("request_id", "r-1".to_owned()),
        ("subject_id", "user-1".to_owned()),
        ("subject_kind", "user".to_owned()),
        ("permission_key", "rest:users:GET /users/{}".to_owned()),
        ("denied", "[\"a\",\"b\"]".to_owned()),
        ("project_id", id(9).to_string()),
        ("policy_version", "12".to_owned()),
        ("credential_digest_prefix", "0a1b".to_owned()),
        ("client_address", "203.0.113.9".to_owned()),
    ] {
        full.insert(name.to_owned(), json!(value));
    }
    let transport = ScriptedTransport::answering(vec![Ok(answer(&[full, fields(2, 0)]))]);

    let found = adapter(&transport).search(&search(None, 5)).await.unwrap();

    let second = 1_798_060_120;
    assert_eq!(found[0].timestamp_nanos, second * 1_000_000_000 + 7);
    assert_eq!(found[1].timestamp_nanos, second * 1_000_000_000);
    let bare = AccessRecord {
        decision_id: id(2),
        occurred_at: SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(second))
            .unwrap(),
        method: "GET".to_owned(),
        host: "api.example.test".to_owned(),
        route_id: None,
        route_template: None,
        status: 403,
        upstream: None,
        subgraph: None,
        latency_us: 10,
        bytes_in: 0,
        bytes_out: 7,
        request_id: None,
        subject_id: None,
        subject_kind: None,
        decision: AccessDecision::Deny,
        reason: DecisionReason::PermissionMissing,
        permission_key: None,
        denied: Vec::new(),
        project_id: None,
        policy_version: None,
        credential_digest_prefix: None,
        client_address: None,
    };
    assert_eq!(found[1].record, bare);
    assert_eq!(
        found[0].record,
        AccessRecord {
            decision_id: id(1),
            route_id: Some(id(8)),
            route_template: Some("/users/{id}".to_owned()),
            upstream: Some("user-service".to_owned()),
            subgraph: Some("users".to_owned()),
            request_id: Some("r-1".to_owned()),
            subject_id: Some("user-1".to_owned()),
            subject_kind: Some(SubjectKind::User),
            permission_key: Some("rest:users:GET /users/{}".to_owned()),
            denied: vec!["a".to_owned(), "b".to_owned()],
            project_id: Some(id(9)),
            policy_version: Some(12),
            credential_digest_prefix: Some("0a1b".to_owned()),
            client_address: Some("203.0.113.9".parse().unwrap()),
            ..bare
        }
    );
}

#[tokio::test]
async fn a_cursor_skips_the_entries_of_its_timestamp_that_earlier_pages_returned() {
    let transport = ScriptedTransport::answering(vec![Ok(answer(&[
        fields(5, 40),
        fields(4, 40),
        fields(3, 40),
        fields(2, 30),
    ]))]);
    let cursor = AccessLogCursor {
        timestamp_nanos: 1_798_060_120_000_000_040,
        returned: 2,
    };

    let found = adapter(&transport)
        .search(&search(Some(cursor), 1))
        .await
        .unwrap();

    let ids: Vec<_> = found.iter().map(|entry| entry.record.decision_id).collect();
    assert_eq!(ids, [id(3)]);
    assert!(transport.urls()[0].contains("limit%203&start=0&"));
}

/// A `_time` without a fraction, and the shorter fraction of a round number of milliseconds.
#[rstest]
#[case("2026-12-23T21:08:40Z", 0)]
#[case("2026-12-23T21:08:40.25Z", 250_000_000)]
#[tokio::test]
async fn a_time_may_have_a_short_fraction(#[case] time: &str, #[case] nanos: u64) {
    let transport = ScriptedTransport::answering(vec![Ok(answer(&[changed("_time", Some(time))]))]);

    let found = adapter(&transport).search(&search(None, 1)).await.unwrap();

    let expected = 1_798_060_120_000_000_000_u64.checked_add(nanos);
    assert_eq!(Some(found[0].timestamp_nanos), expected);
}

#[rstest]
#[case::an_aggregate("kind", Some("aggregate"))]
#[case::no_kind("kind", None)]
#[case::no_id("decision_id", None)]
#[case::no_time("_time", None)]
#[case::a_local_time("_time", Some("2026-12-23T21:08:40+01:00"))]
#[case::a_broken_fraction("_time", Some("2026-12-23T21:08:40.xZ"))]
#[case::no_instant("occurred_at", None)]
#[case::a_word_for_a_number("status", Some("many"))]
#[case::a_word_for_an_optional_number("policy_version", Some("many"))]
#[case::a_word_for_an_address("client_address", Some("here"))]
#[case::a_word_for_a_list("denied", Some("some"))]
#[case::an_unknown_decision("decision", Some("perhaps"))]
#[tokio::test]
async fn an_entry_that_is_no_decision_fails_the_search_without_a_partial_page(
    #[case] name: &str,
    #[case] value: Option<&str>,
) {
    let entries = [fields(2, 0), changed(name, value)];
    let transport = ScriptedTransport::answering(vec![Ok(answer(&entries))]);

    let error = adapter(&transport)
        .search(&search(None, 3))
        .await
        .unwrap_err();

    assert_eq!(error, AccessLogQueryError::Unavailable);
}

#[tokio::test]
async fn a_failed_answer_fails_the_search() {
    let transport = ScriptedTransport::answering(vec![
        Err(AccessLogQueryError::Timeout),
        Ok(LokiResponse {
            status: 400,
            body: Vec::new(),
        }),
    ]);
    let adapter = adapter(&transport);

    let slow = adapter.search(&search(None, 3)).await;
    let refused = adapter.search(&search(None, 3)).await;

    assert_eq!(slow, Err(AccessLogQueryError::Timeout));
    assert_eq!(refused, Err(AccessLogQueryError::Unavailable));
}

#[tokio::test]
async fn a_decision_is_looked_up_by_its_id_in_the_window_around_it() {
    let transport = ScriptedTransport::answering(vec![
        Ok(answer(&[fields(7, 0)])),
        Ok(answer(&[fields(8, 0)])),
        Ok(answer(&[])),
    ]);
    let adapter = adapter(&transport);

    let found = adapter.find(id(7)).await.unwrap();
    let other = adapter.find(id(7)).await.unwrap();
    let none = adapter.find(id(7)).await.unwrap();

    assert_eq!(found.map(|entry| entry.record.decision_id), Some(id(7)));
    assert_eq!((other, none), (None, None));
    let url = &transport.urls()[0];
    assert!(url.contains("decision_id%3A%3D%220190f2a8-7b3c-7d4e-8f10-000000000007%22"));
    assert!(url.contains("limit%201&start="));
    assert!(!url.contains(&format!("start={}", range().start_nanos())));
}

#[tokio::test]
async fn an_id_that_is_not_a_uuid_v7_is_none_without_a_query() {
    let transport = ScriptedTransport::answering(Vec::new());
    let v4 = shared_domain::Uuid::parse("5f1c2d3e-4b5a-4c6d-8e7f-0123456789ab").unwrap();

    assert_eq!(adapter(&transport).find(v4).await, Ok(None));
    assert_eq!(transport.urls().len(), 0);
}

#[tokio::test]
async fn the_store_is_ready_when_its_health_endpoint_answers_with_a_success_status() {
    let status = |status| LokiResponse {
        status,
        body: Vec::new(),
    };
    let transport = ScriptedTransport::answering(vec![Ok(status(200)), Ok(status(503))]);
    let adapter = adapter(&transport);

    assert_eq!(adapter.ready().await, Ok(()));
    assert_eq!(adapter.ready().await, Err(AccessLogQueryError::Unavailable));
    assert_eq!(transport.urls()[0], "http://logs:9428/health");
}
