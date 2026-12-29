use std::io::{self, Write};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use iam_domain::{
    AccessAggregate, AccessClass, AccessDecision, AccessEntry, AccessLane, AccessLogSink as _,
    AccessRecord, DecisionReason, SubjectKind,
};
use rstest::rstest;
use serde_json::{Value, json};
use shared_domain::Uuid;

use super::{CollectedLineSink, collected_line, plain, restored};
use crate::access_log::StdoutAccessLogSink;

#[derive(Debug, Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn uuid(counter: u32) -> Uuid {
    Uuid::parse(&format!("00000000-0000-7000-8000-{counter:012x}")).unwrap()
}

fn record() -> AccessRecord {
    AccessRecord {
        decision_id: uuid(1),
        occurred_at: SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_micros(1_500))
            .unwrap(),
        method: "GET".to_owned(),
        host: "api.example.test:8443".to_owned(),
        route_id: Some(uuid(2)),
        route_template: Some("/api/orders/{id}".to_owned()),
        status: 403,
        upstream: Some("orders".to_owned()),
        subgraph: None,
        latency_us: 750,
        bytes_in: 10,
        bytes_out: 20,
        request_id: Some("request-1".to_owned()),
        subject_id: Some("user-1".to_owned()),
        subject_kind: Some(SubjectKind::User),
        decision: AccessDecision::Deny,
        reason: DecisionReason::PermissionMissing,
        permission_key: Some("rest:orders:GET /api/orders/{}".to_owned()),
        denied: vec!["rest:orders:GET /api/orders/{}".to_owned()],
        project_id: None,
        policy_version: Some(42),
        client_network: Some(IpAddr::from([203, 0, 113, 7]).into()),
    }
}

fn line(record: AccessRecord) -> Value {
    let entry = AccessEntry::Record(Box::new(record));
    serde_json::from_str(&collected_line(AccessLane::Audit, &entry)).unwrap()
}

#[test]
fn a_line_has_every_value_of_the_decision_in_its_plain_form() {
    assert_eq!(
        line(record()),
        json!({
            "kind": "record",
            "lane": "audit",
            "decision_id": uuid(1).to_string(),
            "occurred_at": 1_500,
            "method": "GET",
            "host": "api.example.test|8443",
            "route_id": uuid(2).to_string(),
            "route_template": "/api/orders/{id}",
            "status": 403,
            "upstream": "orders",
            "subgraph": null,
            "latency_us": 750,
            "bytes_in": 10,
            "bytes_out": 20,
            "request_id": "request-1",
            "subject_id": "user-1",
            "subject_kind": "user",
            "decision": "deny",
            "reason": "permission_missing",
            "permission_key": "rest|orders|GET~/api/orders/{}",
            "denied": ["rest|orders|GET~/api/orders/{}"],
            "project_id": null,
            "policy_version": 42,
            "client_network": "203.0.113.0/24",
        })
    );
}

/// Texts that a rule of the collector would cut, up to the end of the line for some of them.
/// The host comes from the client, so a credential or an address in it is redacted before; a
/// permission key comes from the catalogue.
#[rstest]
#[case::a_secret("token=[x", "token__REDACTED_", "token__x")]
#[case::a_header("cookie: a", "cookie|~_REDACTED_", "cookie|~a")]
#[case::a_login("bearer 0123456789", "bearer~_REDACTED_", "bearer~0123456789")]
#[case::a_quoted_text("password \"x\\", "password~_x_", "password~_x_")]
#[case::a_mail("a@b.example", "_REDACTED_", "a_b.example")]
#[case::the_two_stand_ins("a|b~c", "a_b_c", "a_b_c")]
#[case::another_script("köln\n", "k_ln_", "k_ln_")]
fn a_value_holds_nothing_that_a_rule_of_the_collector_looks_for(
    #[case] value: &str,
    #[case] host: &str,
    #[case] denied: &str,
) {
    let line = line(AccessRecord {
        host: value.to_owned(),
        denied: vec![value.to_owned()],
        ..record()
    });

    assert_eq!(line["host"], host);
    assert_eq!(line["denied"], json!([denied]));
}

#[test]
fn a_permission_key_is_read_back_as_it_was() {
    let key = "rest:orders:GET /api/v1.0/order_items/{}/a-b";

    assert_eq!(restored(&plain(key)), key);
}

#[test]
fn a_long_value_and_a_long_list_are_cut() {
    let of = |keys: usize| {
        line(AccessRecord {
            host: "h".repeat(201),
            denied: (0..keys).map(|key| format!("k{key}")).collect(),
            ..record()
        })
    };

    let (all, cut) = (of(32), of(35));

    assert_eq!(all["host"], "h".repeat(200));
    assert_eq!(all["denied"].as_array().unwrap().len(), 32);
    assert_eq!(all["denied"][31], "k31");
    assert_eq!(cut["denied"].as_array().unwrap().len(), 33);
    assert_eq!(cut["denied"][31], "k31");
    assert_eq!(cut["denied"][32], "and~3~more");
}

#[test]
fn either_lane_is_one_line_and_nothing_is_acknowledged() {
    let buffer = Buffer::default();
    let sink = CollectedLineSink::new(StdoutAccessLogSink::to_writer(buffer.clone()));
    let aggregate = AccessEntry::Aggregate(AccessAggregate {
        lane: AccessLane::Access,
        class: AccessClass::Audit,
        window_start: SystemTime::UNIX_EPOCH,
        route_id: None,
        route_template: None,
        status: 401,
        reason: DecisionReason::TokenMissing,
        count: 17,
    });

    sink.write(AccessLane::Audit, &AccessEntry::Record(Box::new(record())));
    sink.write(AccessLane::Access, &aggregate);

    let bytes = buffer
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let lines: Vec<Value> = String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        (&lines[0]["lane"], &lines[0]["kind"]),
        (&json!("audit"), &json!("record"))
    );
    assert_eq!(
        (&lines[1]["lane"], &lines[1]["count"]),
        (&json!("access"), &json!(17))
    );
    assert_eq!(sink.acknowledged_audit(), None);
}
