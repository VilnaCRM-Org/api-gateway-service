use std::io::{self, Write};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use iam_domain::{
    AccessAggregate, AccessClass, AccessDecision, AccessEntry, AccessLane, AccessLogSink as _,
    AccessRecord, DecisionReason, SubjectKind,
};
use serde_json::{Value, json};
use shared_domain::Uuid;
use test_support::access_log_sink::RecordingAccessLogSink;

use super::{ArchiveLineSink, archive_line};
use crate::access_log::StdoutAccessLogSink;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const REQUEST: &str = "0190F2A8-7b3c-4d4e-8f10-1234567890ab";

fn uuid(counter: u32) -> Uuid {
    Uuid::parse(&format!("00000000-0000-7000-8000-{counter:012x}")).unwrap()
}

fn record() -> AccessRecord {
    AccessRecord {
        decision_id: uuid(1),
        occurred_at: SystemTime::UNIX_EPOCH,
        method: "GET".to_owned(),
        host: "api.example.test".to_owned(),
        route_id: Some(uuid(2)),
        route_template: Some("/api/orders/{id}".to_owned()),
        status: 403,
        upstream: Some("orders".to_owned()),
        subgraph: None,
        latency_us: 750,
        bytes_in: 10,
        bytes_out: 20,
        request_id: Some(REQUEST.to_owned()),
        subject_id: Some(USER.to_owned()),
        subject_kind: Some(SubjectKind::User),
        decision: AccessDecision::Deny,
        reason: DecisionReason::PermissionMissing,
        permission_key: None,
        denied: vec!["rest:orders:GET /api/orders/{}".to_owned()],
        project_id: None,
        policy_version: Some(42),
        credential_digest_prefix: Some("0a1b2c3d".to_owned()),
        client_address: Some(IpAddr::from([203, 0, 113, 7])),
    }
}

fn line(lane: AccessLane, record: AccessRecord) -> Value {
    serde_json::from_str(&archive_line(lane, &AccessEntry::Record(Box::new(record)))).unwrap()
}

fn aggregate(lane: AccessLane) -> AccessEntry {
    AccessEntry::Aggregate(AccessAggregate {
        lane,
        class: AccessClass::Audit,
        window_start: SystemTime::UNIX_EPOCH,
        route_id: Some(uuid(2)),
        route_template: Some("/api/orders/{id}".to_owned()),
        status: 401,
        reason: DecisionReason::TokenMissing,
        count: 17,
    })
}

#[test]
fn a_decision_has_the_fields_of_the_contract_and_no_path_host_or_digest() {
    assert_eq!(
        line(AccessLane::Audit, record()),
        json!({
            "audit_event": "audit.decision",
            "outcome": "deny",
            "reason": "permission_missing",
            "operation": "GET",
            "user_id": USER,
            "trace_id": "0190f2a87b3c4d4e8f101234567890ab",
            "source_address": "203.0.113.7",
            "decision_id": uuid(1).to_string(),
            "route_id": uuid(2).to_string(),
            "status": 403,
        })
    );
}

#[test]
fn the_event_names_the_lane() {
    assert_eq!(
        line(AccessLane::Access, record())["audit_event"],
        "access.decision"
    );
}

#[test]
fn an_aggregate_says_how_many_decisions_it_stands_for() {
    let line: Value = serde_json::from_str(&archive_line(
        AccessLane::Audit,
        &aggregate(AccessLane::Audit),
    ))
    .unwrap();

    assert_eq!(
        line,
        json!({
            "audit_event": "audit.aggregate",
            "reason": "token_missing",
            "status": 401,
            "count": 17,
            "route_id": uuid(2).to_string(),
        })
    );
}

#[test]
fn a_subject_that_is_no_user_with_a_uuid_is_left_out() {
    let mut service = record();
    service.subject_kind = Some(SubjectKind::Service);
    let mut named = record();
    named.subject_id = Some("someone@example.test".to_owned());
    let mut anonymous = record();
    anonymous.subject_id = None;
    anonymous.subject_kind = None;

    for record in [service, named, anonymous] {
        assert!(line(AccessLane::Audit, record).get("user_id").is_none());
    }
}

#[test]
fn a_request_id_in_another_form_is_left_out() {
    for id in [
        "req-9",
        "0190f2a87b3c4d4e8f101234567890a",
        "0190f2a87b3c4d4e8f101234567890ag",
    ] {
        let mut record = record();
        record.request_id = Some(id.to_owned());
        assert!(line(AccessLane::Audit, record).get("trace_id").is_none());
    }
    let mut without = record();
    without.request_id = None;
    assert!(line(AccessLane::Audit, without).get("trace_id").is_none());
}

#[test]
fn a_method_is_written_only_as_a_plain_word_of_at_most_64_letters() {
    for (method, kept) in [
        ("A".repeat(64), true),
        ("A".repeat(65), false),
        (String::new(), false),
        ("M-SEARCH".to_owned(), false),
    ] {
        let mut record = record();
        record.method.clone_from(&method);
        let line = line(AccessLane::Audit, record);
        assert_eq!(line.get("operation").is_some(), kept, "{method}");
    }
}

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

#[test]
fn every_entry_of_both_lanes_gives_one_line_and_reaches_the_inner_sink() {
    let buffer = Buffer::default();
    let inner = Arc::new(RecordingAccessLogSink::withholding());
    let sink = ArchiveLineSink::new(
        StdoutAccessLogSink::to_writer(buffer.clone()),
        Arc::<RecordingAccessLogSink>::clone(&inner),
    );

    sink.write(AccessLane::Access, &aggregate(AccessLane::Access));
    sink.write(AccessLane::Audit, &AccessEntry::Record(Box::new(record())));
    inner.acknowledge(2);
    sink.flush();

    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["audit_event"].clone())
        .collect();
    assert_eq!(events, ["access.aggregate", "audit.decision"]);
    assert_eq!(inner.entries().len(), 2);
    assert_eq!(sink.acknowledged_audit(), Some(2));
    assert_eq!(inner.flushes(), 1);
}
