//! The router hop of the federated routes (Story 9.2 of issue #27, FR-28, NFR-17), in process,
//! with the production forwarder and a fake router on a loopback socket: 100 requests answer the
//! same over HTTP/1.1 and over h2c, the router accepts no more connections than the pool holds,
//! and a router that cannot be reached answers 502 and is not ready.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::http::uri::PathAndQuery;
use axum::http::{StatusCode, Version};
use http_body_util::BodyExt as _;
use iam_application::ParseBudgetSettings;
use iam_domain::UpstreamProtocol;
use service::bootstrap::gateway::upstream::{HyperUpstreamForwarder, RouterTransport};

use super::{
    Calls, GOOD, PROBLEM, QUERY, STUB_AND_IAM, bound, fake_router, forwarder_over, gateway_over,
    graphql, refusal, send, snapshot,
};

/// How many federated requests each protocol answers.
const REQUESTS: usize = 100;

/// The idle connections the pool keeps in these scenarios.
const POOL_IDLE: usize = 4;

/// The status and the body of `REQUESTS` federated requests sent through a gateway whose router hop
/// speaks `protocol`, with the calls the fake router saw.
async fn answers(protocol: UpstreamProtocol) -> (Vec<(StatusCode, Vec<u8>)>, Calls) {
    let (address, calls) = fake_router().await;
    let transport = RouterTransport {
        protocol,
        pool_idle: POOL_IDLE,
    };
    let gateway = gateway_over(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder_over(Some(address), transport),
        ParseBudgetSettings::default(),
    );
    let mut answered = Vec::new();
    for _ in 0..REQUESTS {
        let response = send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await;
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        answered.push((status, body.to_vec()));
    }
    (answered, calls)
}

/// The number of connections the fake router accepted: its distinct client addresses.
fn connections(calls: &Calls) -> usize {
    calls
        .all()
        .iter()
        .map(|call| call.peer)
        .collect::<BTreeSet<SocketAddr>>()
        .len()
}

#[tokio::test]
async fn a_hundred_requests_answer_the_same_over_http_1_1_and_h2c_within_the_pool() {
    let (over_http1, http1_calls) = answers(UpstreamProtocol::Http1).await;
    let (over_h2c, h2c_calls) = answers(UpstreamProtocol::H2c).await;

    assert_eq!(over_http1.len(), REQUESTS);
    assert_eq!(over_http1, over_h2c);
    assert!(
        over_http1
            .iter()
            .all(|(status, body)| *status == StatusCode::OK
                && body.as_slice() == br#"{"data":{"projects":[]}}"#.as_slice())
    );
    for (calls, version) in [
        (&http1_calls, Version::HTTP_11),
        (&h2c_calls, Version::HTTP_2),
    ] {
        assert_eq!(calls.all().len(), REQUESTS);
        assert!(calls.all().iter().all(|call| call.version == version));
        assert!(connections(calls) <= POOL_IDLE, "{}", connections(calls));
    }
}

#[tokio::test]
async fn a_router_that_cannot_be_reached_is_502_problem_json_and_not_ready() {
    let closed = bound().await;
    let address = closed.local_addr().unwrap();
    drop(closed);
    for protocol in [UpstreamProtocol::Http1, UpstreamProtocol::H2c] {
        let transport = RouterTransport {
            protocol,
            pool_idle: POOL_IDLE,
        };
        let forwarder = forwarder_over(Some(address), transport);
        let gateway = gateway_over(
            snapshot(Some(("a1", STUB_AND_IAM))),
            Arc::<HyperUpstreamForwarder>::clone(&forwarder),
            ParseBudgetSettings::default(),
        );

        let (status, content_type, _kind) =
            refusal(send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY, "{protocol:?}");
        assert_eq!(content_type, PROBLEM);
        assert!(
            !forwarder
                .router_ready(&PathAndQuery::from_static("/readiness"))
                .await
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_router_that_accepts_the_connection_and_never_answers_is_503_problem_json_at_the_timeout()
{
    let silent = bound().await;
    let gateway = gateway_over(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder_over(
            Some(silent.local_addr().unwrap()),
            RouterTransport::default(),
        ),
        ParseBudgetSettings::default(),
    );
    let started = tokio::time::Instant::now();

    let response = send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()["retry-after"], "1");
    assert_eq!(response.headers()["content-type"], PROBLEM);
    assert_eq!(started.elapsed().as_secs(), 30);
    drop(silent);
}
