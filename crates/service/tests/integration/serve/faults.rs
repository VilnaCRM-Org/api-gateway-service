//! The processes under injected faults (Story 16.3, FR-13, NFR-14, NFR-15): a gateway whose broker
//! cannot be reached, a control plane whose PostgreSQL is gone, malformed and oversized input, and
//! a graceful shutdown with a request in flight. Every answer is a refusal; none is a success of a
//! request that the fault should have stopped.

use std::io::{Read as _, Write as _};
use std::time::Duration;

use serde_json::Value;
use sqlx::{AssertSqlSafe, Connection as _, PgPool};
use tokio::time::Instant;

use super::{as_pairs, health_within};
use crate::support::{Scratch, database_url, gateway, request_on, serve, stack_with};

/// The grace period that the shutdown test gives the process.
const GRACE: Duration = Duration::from_secs(10);

#[test]
fn a_gateway_that_cannot_reach_its_broker_refuses_every_request_and_every_decision_check() {
    let scratch = Scratch::new();
    let (server, ports) = gateway(&scratch, &[]);
    let headers = [("authorization", "Bearer not.a.token")];
    let json = [
        ("content-type", "application/json"),
        ("authorization", "Bearer not.a.token"),
    ];

    let anonymous = server.get("/");
    let proxied = server.request("GET", "/api/users/1", &headers, "");
    let decision = request_on(
        ports.decision,
        "POST",
        "/api/access-validations",
        &json,
        "{}",
    );
    let batch = request_on(
        ports.decision,
        "POST",
        "/api/access-validations/batch",
        &json,
        r#"{"checks":[]}"#,
    );
    let finished = server.terminate();

    for answer in [&anonymous, &proxied, &decision, &batch] {
        assert!(answer.status >= 400, "{} {}", answer.status, answer.body);
    }
    assert_eq!(anonymous.status, 503);
    assert_eq!(proxied.status, 503);
    assert_eq!(finished.code, Some(0));
}

#[test]
fn sigterm_with_a_request_in_flight_completes_it_and_exits_within_the_grace_period() {
    let scratch = Scratch::new();
    let (mut server, _ports) = gateway(&scratch, &[("SHUTDOWN_GRACE_PERIOD", "10s")]);
    let mut stream = server.begin("/");
    assert_eq!(server.get("/").status, 503);
    let started = Instant::now();

    server.signal("TERM");
    server.read_until("shutdown signal received");
    server.wait_until_refusing(Duration::from_secs(10));
    stream.write_all(b"\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let finished = server.finish();

    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    assert_eq!(finished.code, Some(0));
    assert!(started.elapsed() < GRACE, "{:?}", started.elapsed());
    // The access record of the completed request carries no message and may follow the last entry.
    assert_eq!(finished.messages().last(), Some(&"stopped"));
}

#[sqlx::test(migrations = false)]
async fn with_postgresql_gone_every_write_and_the_health_check_are_refused(pool: PgPool) {
    let scratch = Scratch::new();
    let current = database_url(&pool).await;
    let (server_url, name) = current.rsplit_once('/').unwrap();
    // A name of the same length as the unique one of this test, derived from it and never from
    // input; the removal first leaves nothing behind from an interrupted run.
    let outage = name.replacen("_sqlx_test_", "_faulted_", 1);
    assert_ne!(outage, name);
    let outage_url = format!("{server_url}/{outage}");
    sqlx::query(AssertSqlSafe(format!(
        r#"DROP DATABASE IF EXISTS "{outage}" WITH (FORCE)"#
    )))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(AssertSqlSafe(format!(r#"CREATE DATABASE "{outage}""#)))
        .execute(&pool)
        .await
        .unwrap();
    let mut connection = sqlx::PgConnection::connect(&outage_url).await.unwrap();
    shared_infrastructure::persistence::MIGRATOR
        .run(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
    let mut owned = stack_with(&outage_url);
    owned.push(("HTTP_MAX_BODY_BYTES", "2048".to_owned()));
    let server = serve(&scratch, &as_pairs(&owned));
    assert_eq!(health_within(&server, Duration::from_secs(30)).status, 204);

    sqlx::query(AssertSqlSafe(format!(
        r#"DROP DATABASE "{outage}" WITH (FORCE)"#
    )))
    .execute(&pool)
    .await
    .unwrap();
    let json = [("content-type", "application/json")];
    let health = server.get("/api/health");
    let created = server.request(
        "POST",
        "/api/example_api_resources",
        &json,
        r#"{"name":"Fault","description":"Written while PostgreSQL is gone"}"#,
    );
    let listed = server.get("/api/roles");
    let malformed = server.request("POST", "/api/example_api_resources", &json, "{");
    let oversized = server.request(
        "POST",
        "/api/example_api_resources",
        &json,
        &format!(r#"{{"name":"{}"}}"#, "x".repeat(4_096)),
    );
    let live = server.get("/ping");
    let finished = server.terminate();
    sqlx::query(AssertSqlSafe(format!(
        r#"DROP DATABASE IF EXISTS "{outage}" WITH (FORCE)"#
    )))
    .execute(&pool)
    .await
    .unwrap();

    for answer in [&health, &created, &listed] {
        assert!(answer.status >= 400, "{} {}", answer.status, answer.body);
    }
    for answer in [&malformed, &oversized] {
        assert!(
            (400..500).contains(&answer.status),
            "{} {}",
            answer.status,
            answer.body
        );
    }
    let problem: Value = serde_json::from_str(&health.body).unwrap();
    assert_eq!(problem["detail"], "Database is not available", "{problem}");
    assert_eq!(live.status, 200);
    assert_eq!(finished.code, Some(0));
}
