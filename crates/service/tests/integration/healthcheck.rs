//! `service healthcheck` against a running service and against a port nothing listens on.

use sqlx::PgPool;

use crate::support::{Scratch, Server, database_url, gateway, serve, silent_listener, stack_with};

/// A running service on the database of `pool`, with `extra` variables after the stack's own.
async fn serve_on(scratch: &Scratch, pool: &PgPool, extra: &[(&str, &str)]) -> Server {
    let url = database_url(pool).await;
    let owned = stack_with(&url);
    let mut variables: Vec<(&str, &str)> = owned
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    variables.extend_from_slice(extra);
    serve(scratch, &variables)
}

fn exit_code(scratch: &Scratch, arguments: &[&str], port: &str) -> Option<i32> {
    scratch.run(arguments, &[("APP_PORT", port)]).status.code()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn succeeds_against_a_running_service_and_fails_with_nothing_listening(pool: PgPool) {
    let scratch = Scratch::new();
    let server = serve_on(&scratch, &pool, &[]).await;
    let port = server.port.to_string();
    let alive = exit_code(&scratch, &["healthcheck"], &port);
    let flag = scratch
        .run(&["healthcheck", "--port", &port], &[])
        .status
        .code();
    let finished = server.terminate();
    let dead = exit_code(&scratch, &["healthcheck"], &port);

    assert_eq!(alive, Some(0));
    assert_eq!(flag, Some(0));
    assert_eq!(finished.code, Some(0));
    assert_eq!(dead, Some(1));
}

#[test]
fn an_unparsable_port_and_a_listener_that_never_answers_fail() {
    let scratch = Scratch::new();
    let listener = silent_listener();
    let port = listener.local_addr().unwrap().port().to_string();
    let started = tokio::time::Instant::now();

    let unparsable = exit_code(&scratch, &["healthcheck"], "not-a-port");
    let silent = exit_code(&scratch, &["healthcheck"], &port);

    assert_eq!(unparsable, Some(1));
    assert_eq!(silent, Some(1));
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn prints_nothing() {
    let scratch = Scratch::new();

    let output = scratch.run(&["healthcheck"], &[("APP_PORT", "1")]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, Vec::<u8>::new());
    assert_eq!(output.stderr, Vec::<u8>::new());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn probes_the_address_the_service_listens_on(pool: PgPool) {
    let scratch = Scratch::new();
    let server = serve_on(&scratch, &pool, &[("APP_HOST", "127.0.0.2")]).await;
    let port = server.port.to_string();
    let with_host = |host: &str| {
        scratch
            .run(
                &["healthcheck"],
                &[("APP_PORT", port.as_str()), ("APP_HOST", host)],
            )
            .status
            .code()
    };

    let bound = with_host("127.0.0.2");
    let loopback = with_host("127.0.0.1");
    let unspecified = with_host("0.0.0.0");
    let invalid = with_host("not-an-address");
    let flag = scratch
        .run(
            &["healthcheck", "--port", &port, "--host", "127.0.0.2"],
            &[],
        )
        .status
        .code();
    let finished = server.terminate();

    assert_eq!(bound, Some(0));
    assert_eq!(flag, Some(0));
    assert_eq!(loopback, Some(1));
    assert_eq!(unspecified, Some(1));
    assert_eq!(invalid, Some(1));
    assert_eq!(finished.code, Some(0));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_unspecified_listener_is_probed_on_the_loopback_interface(pool: PgPool) {
    let scratch = Scratch::new();
    let server = serve_on(&scratch, &pool, &[("APP_HOST", "0.0.0.0")]).await;
    let port = server.port.to_string();

    let alive = scratch
        .run(
            &["healthcheck"],
            &[("APP_PORT", port.as_str()), ("APP_HOST", "0.0.0.0")],
        )
        .status
        .code();
    let finished = server.terminate();

    assert_eq!(alive, Some(0));
    assert_eq!(finished.code, Some(0));
}

fn gateway_probe(scratch: &Scratch, port: u16) -> Option<i32> {
    let listen = format!("127.0.0.1:{port}");
    scratch
        .run(
            &["healthcheck", "--mode", "gateway"],
            &[("GATEWAY_PROBE_LISTEN", listen.as_str())],
        )
        .status
        .code()
}

#[test]
fn the_gateway_mode_probes_ping_on_the_probe_listener() {
    let scratch = Scratch::new();
    let (server, ports) = gateway(&scratch, &[]);

    let probe = gateway_probe(&scratch, ports.probe);
    let public = gateway_probe(&scratch, ports.public);
    let internal = gateway_probe(&scratch, ports.internal);
    let flag = scratch
        .run(
            &[
                "healthcheck",
                "--mode",
                "gateway",
                "--gateway-probe-listen",
                &format!("127.0.0.1:{}", ports.probe),
            ],
            &[],
        )
        .status
        .code();
    let finished = server.terminate();
    let dead = gateway_probe(&scratch, ports.probe);

    assert_eq!(probe, Some(0));
    assert_eq!(public, Some(1), "the public listener answers 503");
    assert_eq!(internal, Some(1), "the internal listener has no /ping");
    assert_eq!(flag, Some(0));
    assert_eq!(finished.code, Some(0));
    assert_eq!(dead, Some(1));
}

#[test]
fn an_unparsable_probe_address_fails_the_gateway_check_silently() {
    let scratch = Scratch::new();

    let output = scratch.run(
        &["healthcheck", "--mode", "gateway"],
        &[("GATEWAY_PROBE_LISTEN", "nowhere")],
    );

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, Vec::<u8>::new());
    assert_eq!(output.stderr, Vec::<u8>::new());
}

#[test]
fn the_ready_probe_of_the_gateway_mode_follows_readiness_not_liveness() {
    let scratch = Scratch::new();
    let (server, ports) = gateway(&scratch, &[]);
    let listen = format!("127.0.0.1:{}", ports.probe);

    let live = gateway_probe(&scratch, ports.probe);
    let probe = |choice: &str| {
        scratch
            .run(
                &["healthcheck", "--mode", "gateway", "--probe", choice],
                &[("GATEWAY_PROBE_LISTEN", listen.as_str())],
            )
            .status
            .code()
    };
    let ready = probe("ready");
    let explicit_live = probe("live");
    let unknown = probe("startup");
    let finished = server.terminate();

    assert_eq!(live, Some(0));
    assert_eq!(explicit_live, Some(0));
    assert_eq!(unknown, Some(2), "clap refuses an unknown probe");
    assert_eq!(
        ready,
        Some(1),
        "a gateway before its bootstrap is not ready"
    );
    assert_eq!(finished.code, Some(0));
}
