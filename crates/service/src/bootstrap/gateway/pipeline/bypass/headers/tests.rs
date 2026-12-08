use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;

use super::{PROPAGATED, TRANSPORT, restrict_request, restrict_response};

/// The router configuration that the compose sidecar mounts.
const ROUTER_CONFIG: &str =
    include_str!("../../../../../../../../deploy/federation-router/router.config.yaml");

/// The Kubernetes `ConfigMap` that carries the same router configuration.
const ROUTER_CONFIG_MAP: &str =
    include_str!("../../../../../../../../deploy/kubernetes/configmap-federation-router.yaml");

/// The header names of every `- propagate:` rule of `text`, whose next line is `named: <name>`.
fn propagated(text: &str) -> BTreeSet<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines
        .windows(2)
        .filter(|pair| pair[0] == "- propagate:")
        .map(|pair| {
            pair[1]
                .strip_prefix("named: ")
                .unwrap_or_else(|| panic!("a propagate rule names one header: {}", pair[1]))
                .to_owned()
        })
        .collect()
}

#[test]
fn the_propagated_headers_are_those_the_router_configuration_names_in_compose_and_kubernetes() {
    let constant: BTreeSet<String> = PROPAGATED.iter().map(|name| (*name).to_owned()).collect();

    assert_eq!(propagated(ROUTER_CONFIG), constant);
    assert_eq!(propagated(ROUTER_CONFIG_MAP), constant);
}

fn header_map(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.append(*name, value.parse().unwrap());
    }
    headers
}

fn names(headers: &HeaderMap) -> BTreeSet<&str> {
    headers.keys().map(axum::http::HeaderName::as_str).collect()
}

#[test]
fn a_bypassed_request_keeps_only_the_propagated_and_transport_headers() {
    let mut headers = header_map(&[
        ("authorization", "Bearer a.b.c"),
        ("x-request-id", "req-1"),
        ("x-iam-subject", "user-1"),
        ("x-iam-subject-kind", "user"),
        ("x-iam-session", "session-1"),
        ("x-iam-policy-version", "7"),
        ("content-type", "application/json"),
        ("accept", "application/json"),
        ("content-length", "42"),
        ("accept-encoding", "br"),
        ("cookie", "__Host-auth_token=x"),
        ("cookie", "a=b"),
        ("x-custom", "1"),
        ("x-forwarded-for", "203.0.113.9"),
        (
            "traceparent",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
        ),
        ("host", "api.example.test"),
    ]);

    restrict_request(&mut headers);

    let expected: BTreeSet<&str> = PROPAGATED.iter().chain(TRANSPORT.iter()).copied().collect();
    assert_eq!(names(&headers), expected);
}

#[test]
fn a_bypassed_answer_keeps_its_status_and_only_the_headers_of_its_body() {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::ACCEPTED;
    *response.headers_mut() = header_map(&[
        ("content-type", "application/json"),
        ("content-encoding", "gzip"),
        ("content-length", "17"),
        ("set-cookie", "subgraph_session=leaked"),
        ("set-cookie", "other=leaked"),
        ("cache-control", "public, max-age=600"),
        ("x-answered-by", "stub"),
        ("vary", "origin"),
    ]);

    let restricted = restrict_response(response);

    assert_eq!(restricted.status(), StatusCode::ACCEPTED);
    assert_eq!(
        names(restricted.headers()),
        BTreeSet::from(["content-encoding", "content-length", "content-type", "vary"])
    );
    let vary: Vec<_> = restricted.headers().get_all("vary").iter().collect();
    assert_eq!(vary, ["accept-encoding"]);
}
