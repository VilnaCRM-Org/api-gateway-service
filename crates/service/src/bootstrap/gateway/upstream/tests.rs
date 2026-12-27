use axum::http::header::{ACCEPT_ENCODING, CONNECTION, CONTENT_LENGTH, HOST};
use axum::http::{HeaderName, HeaderValue};
use iam_application::{EndpointDirectory, ZoneSource};
use iam_domain::{
    EndpointConditions, EndpointParts, EndpointSlice, EnforcementMode, RetryPolicy, RouteDraft,
    RouteFields, RouteFlag, RouteFlags, RouteId, UpstreamId, UpstreamName, UpstreamSettings,
    UpstreamSettingsDraft, WatchTarget,
};
use shared_domain::Uuid;
use std::sync::atomic::AtomicUsize;
use test_support::rng::FakeRng;
use tokio::net::TcpListener;

use super::*;

fn endpoint(address: &str, port: u16) -> UpstreamEndpoint {
    endpoint_with(address, port, EndpointConditions::healthy())
}

fn endpoint_with(address: &str, port: u16, conditions: EndpointConditions) -> UpstreamEndpoint {
    UpstreamEndpoint::new(EndpointParts {
        address: address.to_owned(),
        port,
        zone: None,
        pod: None,
        conditions,
    })
}

fn service() -> WatchTarget {
    WatchTarget {
        namespace: "vilnacrm".to_owned(),
        service: "user-service".to_owned(),
    }
}

fn target() -> UpstreamTarget {
    let settings = UpstreamSettings::new(&UpstreamSettingsDraft {
        namespace: "vilnacrm".to_owned(),
        service_name: "user-service".to_owned(),
        catalog_service: "user-service".to_owned(),
        port: 8080,
        protocol: UpstreamProtocol::Http1,
        forward_credentials: false,
        connect_timeout_ms: 250,
        response_timeout_ms: 10_000,
        concurrency_limit: 100,
        retry_budget_percent: 10,
        outlier_threshold: 5,
    })
    .unwrap();
    UpstreamTarget::new(
        UpstreamName::new("user-service").unwrap(),
        RouteId::from_uuid(Uuid::parse("00000000-0000-0000-0000-000000000001").unwrap()),
    )
    .with_settings(&settings)
}

fn route_fields(retry: RetryPolicy, graphql: bool) -> RouteFields {
    let flags = RouteFlags::default().with(RouteFlag::Graphql, graphql);
    RouteFields::new(&route_draft(flags, retry)).unwrap()
}

fn streaming_route() -> RouteFields {
    let flags = RouteFlags::default().with(RouteFlag::Streaming, true);
    RouteFields::new(&route_draft(flags, RetryPolicy::None)).unwrap()
}

fn route_draft(flags: RouteFlags, retry: RetryPolicy) -> RouteDraft {
    RouteDraft {
        host: "api.example.test".to_owned(),
        methods: vec![HttpMethod::Get],
        path_pattern: "/x".to_owned(),
        service: "core".to_owned(),
        upstream_id: UpstreamId::from_uuid(
            Uuid::parse("00000000-0000-0000-0000-000000000002").unwrap(),
        ),
        flags,
        enforcement: EnforcementMode::Enforce,
        body_limit: 1_048_576,
        request_timeout_ms: 2_500,
        idle_timeout_ms: 60_000,
        retry,
        rate_policies: Vec::new(),
        cors: None,
    }
}

fn forwarder_over(endpoints: Vec<UpstreamEndpoint>) -> HyperUpstreamForwarder {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "vilnacrm".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    directory.replace(
        &service(),
        vec![EndpointSlice {
            name: "slice".to_owned(),
            endpoints,
        }],
    );
    HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(7)))
}

#[test]
fn a_declared_length_above_the_limit_is_refused_and_one_at_the_limit_is_not() {
    let mut headers = HeaderMap::new();
    assert!(!declared_above(&headers, 10));

    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("10"));
    assert!(!declared_above(&headers, 10));

    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("11"));
    assert!(declared_above(&headers, 10));

    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("many"));
    assert!(!declared_above(&headers, 10));
}

fn authority(address: &str, port: u16) -> Authority {
    authority_of(&endpoint(address, port)).unwrap()
}

fn slot(address: &str, port: u16) -> EndpointSlot {
    EndpointSlot::of(&endpoint(address, port)).1
}

#[test]
fn a_slot_holds_the_authority_of_its_endpoint_built_once() {
    assert_eq!(
        slot("10.0.0.7", 8080).authority().unwrap().as_str(),
        "10.0.0.7:8080"
    );
    assert_eq!(
        slot("fd00::7", 8080).authority().unwrap().as_str(),
        "[fd00::7]:8080"
    );
    assert_eq!(slot("bad host", 80).authority(), None);
}

#[test]
fn the_absolute_target_holds_the_endpoint_the_path_and_the_query() {
    let uri: Uri = "/api/users?page=2".parse().unwrap();

    assert_eq!(
        absolute(&authority("10.0.0.7", 8080), &uri)
            .unwrap()
            .to_string(),
        "http://10.0.0.7:8080/api/users?page=2"
    );
    assert_eq!(
        absolute(&authority("fd00::7", 8080), &uri)
            .unwrap()
            .to_string(),
        "http://[fd00::7]:8080/api/users?page=2"
    );
}

#[test]
fn a_target_without_a_path_is_the_root() {
    let uri = Uri::from_static("http://gateway.example.test");

    assert_eq!(
        absolute(&authority("10.0.0.7", 80), &uri)
            .unwrap()
            .to_string(),
        "http://10.0.0.7:80/"
    );
}

#[test]
fn a_target_in_authority_form_has_no_path_and_is_sent_to_the_root() {
    let uri = Uri::from_static("gateway.example.test:443");
    assert_eq!(uri.path_and_query(), None);

    assert_eq!(
        absolute(&authority("10.0.0.7", 80), &uri)
            .unwrap()
            .to_string(),
        "http://10.0.0.7:80/"
    );
}

#[test]
fn an_address_that_is_no_authority_gives_no_authority() {
    assert_eq!(authority_of(&endpoint("bad host", 80)), None);
}

#[test]
fn hop_by_hop_headers_and_the_headers_the_connection_names_are_removed() {
    let mut headers = HeaderMap::new();
    headers.insert(CONNECTION, HeaderValue::from_static("close, X-Hop"));
    headers.insert("keep-alive", HeaderValue::from_static("timeout=5"));
    headers.insert("proxy-authenticate", HeaderValue::from_static("Basic"));
    headers.insert("proxy-authorization", HeaderValue::from_static("Basic x"));
    headers.insert("te", HeaderValue::from_static("trailers"));
    headers.insert("trailer", HeaderValue::from_static("Expires"));
    headers.insert("transfer-encoding", HeaderValue::from_static("chunked"));
    headers.insert("upgrade", HeaderValue::from_static("websocket"));
    headers.insert("x-hop", HeaderValue::from_static("1"));
    headers.insert("x-kept", HeaderValue::from_static("2"));
    headers.insert(HOST, HeaderValue::from_static("api.example.test"));

    strip_hop_by_hop(&mut headers);

    let mut left: Vec<&str> = headers.keys().map(HeaderName::as_str).collect();
    left.sort_unstable();
    assert_eq!(left, ["host", "x-kept"]);
}

fn template_of(request: Request, target: &UpstreamTarget) -> Template {
    Template::of(
        request.into_parts().0,
        target,
        protocol_of(target, RouterTransport::default()),
    )
}

#[test]
fn the_request_of_an_attempt_is_absolute_in_the_version_of_the_protocol() {
    let request = Request::builder()
        .uri("/api/users?a=1")
        .header(CONNECTION, "close")
        .header("x-kept", "yes")
        .body(Body::empty())
        .unwrap();
    let template = template_of(request, &target());

    let sent = template
        .request(&slot("10.0.0.7", 8080), Payload::Empty.body())
        .unwrap();
    let over_ipv6 = template
        .request(&slot("fd00::7", 8080), Payload::Empty.body())
        .unwrap();

    assert_eq!(sent.uri().to_string(), "http://10.0.0.7:8080/api/users?a=1");
    assert_eq!(
        over_ipv6.uri().to_string(),
        "http://[fd00::7]:8080/api/users?a=1"
    );
    assert_eq!(sent.version(), Version::HTTP_11);
    assert!(sent.headers().get(CONNECTION).is_none());
    assert_eq!(sent.headers().get("x-kept").unwrap(), "yes");
}

#[test]
fn the_template_keeps_the_method_and_serves_every_attempt() {
    let request = Request::builder()
        .method("PUT")
        .uri("/x")
        .body(Body::empty())
        .unwrap();
    let template = template_of(request, &target());

    for address in ["10.0.0.1", "10.0.0.2"] {
        let sent = template
            .request(&slot(address, 80), Payload::Empty.body())
            .unwrap();
        assert_eq!(sent.method(), Method::PUT);
        assert_eq!(sent.uri().host(), Some(address));
    }
}

#[test]
fn a_target_with_no_valid_address_cannot_be_built() {
    let request = Request::builder().uri("/x").body(Body::empty()).unwrap();
    let template = template_of(request, &target());

    let outcome = template.request(&slot("bad host", 80), Payload::Empty.body());

    assert_eq!(outcome.unwrap_err(), ForwardError::NoEndpoint);
}

#[test]
fn only_a_request_that_may_be_retried_after_it_was_sent_is_buffered() {
    let parts = |method: &str| {
        Request::builder()
            .method(method)
            .uri("/x")
            .body(Body::empty())
            .unwrap()
            .into_parts()
            .0
    };
    let idempotent = target().with_route(&route_fields(RetryPolicy::Idempotent, false));
    let none = target().with_route(&route_fields(RetryPolicy::None, false));
    let graphql = target().with_route(&route_fields(RetryPolicy::Idempotent, true));

    assert!(buffers(&idempotent, &parts("PUT")));
    assert!(buffers(&idempotent, &parts("GET")));
    assert!(!buffers(&idempotent, &parts("POST")));
    assert!(!buffers(&none, &parts("PUT")));
    assert!(buffers(&graphql, &parts("GET")));
    assert!(!buffers(&graphql, &parts("PUT")));
    assert!(!buffers(&idempotent, &parts("TRACE")));
}

#[tokio::test(start_paused = true)]
async fn the_deadline_is_the_request_timeout_of_the_route_and_none_for_a_streaming_route() {
    let ordinary = target().with_route(&route_fields(RetryPolicy::None, false));
    let before = Instant::now();

    let deadline = deadline_of(&ordinary).unwrap();

    assert_eq!(deadline - before, Duration::from_millis(2_500));
    assert_eq!(deadline_of(&target().with_route(&streaming_route())), None);
}

#[tokio::test(start_paused = true)]
async fn work_that_outlasts_the_deadline_fails_with_a_response_timeout() {
    let deadline = Instant::now().checked_add(Duration::from_secs(2));

    let outcome = within(deadline, tokio::time::sleep(Duration::from_secs(3))).await;

    assert_eq!(outcome.unwrap_err(), ForwardError::ResponseTimeout);
}

#[tokio::test(start_paused = true)]
async fn work_that_finishes_before_the_deadline_or_has_none_completes() {
    let deadline = Instant::now().checked_add(Duration::from_secs(2));

    assert!(
        within(deadline, async { 7 })
            .await
            .is_ok_and(|value| value == 7)
    );
    assert!(
        within(None, tokio::time::sleep(Duration::from_secs(3_600)))
            .await
            .is_ok()
    );
}

#[test]
fn the_requests_in_flight_are_counted_until_the_guard_drops() {
    let forwarder = forwarder_over(Vec::new());
    let target = endpoint("10.0.0.1", 1);
    let first = InFlight::enter(forwarder.slot(&target));
    let second = InFlight::enter(forwarder.slot(&target));

    assert_eq!(forwarder.in_flight_to(&target), 2);
    assert_eq!(first.key(), "10.0.0.1:1");
    drop(first);
    assert_eq!(forwarder.in_flight_to(&target), 1);
    drop(second);
    assert_eq!(forwarder.in_flight_to(&target), 0);
    assert_eq!(forwarder.in_flight_to(&endpoint("10.0.0.1", 2)), 0);
}

#[test]
fn the_slot_of_an_endpoint_is_made_once_and_keyed_by_address_and_port() {
    let forwarder = forwarder_over(Vec::new());

    let first = forwarder.slot(&endpoint("10.0.0.1", 80));
    let again = forwarder.slot(&endpoint("10.0.0.1", 80));
    let other_port = forwarder.slot(&endpoint("10.0.0.1", 81));
    let other_address = forwarder.slot(&endpoint("10.0.0.2", 80));

    assert!(Arc::ptr_eq(&first, &again));
    assert!(!Arc::ptr_eq(&first, &other_port));
    assert!(!Arc::ptr_eq(&first, &other_address));
    assert_eq!(forwarder.slots.len(), 3);
}

#[test]
fn an_endpoint_key_hashes_and_compares_like_the_endpoint_it_names() {
    use std::collections::hash_map::DefaultHasher;

    let endpoint = endpoint("10.0.0.7", 8080);
    let (key, _slot) = EndpointSlot::of(&endpoint);
    let hash = |value: &dyn EndpointId| {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    };
    let mut owned = DefaultHasher::new();
    key.hash(&mut owned);

    assert_eq!(owned.finish(), hash(&endpoint));
    assert!(*Borrow::<dyn EndpointId>::borrow(&key) == *id_of(&endpoint));
}

#[test]
fn an_endpoint_is_keyed_by_address_and_port() {
    assert_eq!(endpoint_key(&endpoint("10.0.0.7", 8080)), "10.0.0.7:8080");
}

#[test]
fn a_service_without_endpoints_has_none_to_choose() {
    let forwarder = forwarder_over(Vec::new());

    assert_eq!(
        forwarder.choose(&target(), None).unwrap_err(),
        ForwardError::NoEndpoint
    );
}

#[test]
fn only_an_endpoint_that_is_ready_is_chosen() {
    let unready = endpoint_with("10.0.0.1", 80, EndpointConditions::default());
    let forwarder = forwarder_over(vec![unready.clone(), endpoint("10.0.0.2", 80)]);

    let chosen = forwarder.choose(&target(), None).unwrap();

    assert_eq!(chosen.address(), "10.0.0.2");
    assert_ne!(chosen, unready);
}

#[test]
fn the_choice_avoids_the_endpoint_with_more_requests_in_flight() {
    let forwarder = forwarder_over(vec![endpoint("10.0.0.1", 80), endpoint("10.0.0.2", 80)]);
    let _busy = InFlight::enter(forwarder.slot(&endpoint("10.0.0.1", 80)));

    for _ in 0..20 {
        assert_eq!(
            forwarder.choose(&target(), None).unwrap().address(),
            "10.0.0.2"
        );
    }
}

#[test]
fn a_client_is_built_once_per_protocol_and_connect_timeout() {
    let forwarder = forwarder_over(Vec::new());

    let first = forwarder.client(&target());
    let second = forwarder.client(&target());

    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(forwarder.clients.len(), 1);
}

type Connected = <HttpConnector as Service<Uri>>::Response;

/// A connector whose connection never completes.
#[derive(Debug, Clone, Copy)]
struct NeverConnects;

impl Service<Uri> for NeverConnects {
    type Response = Connected;
    type Error = ConnectError;
    type Future = std::future::Pending<Result<Connected, ConnectError>>;

    fn poll_ready(&mut self, _context: &mut Context<'_>) -> Poll<Result<(), ConnectError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _uri: Uri) -> Self::Future {
        std::future::pending()
    }
}

#[tokio::test(start_paused = true)]
async fn a_connect_that_never_completes_fails_with_the_connect_timeout() {
    let mut connector = TimedConnector {
        inner: NeverConnects,
        timeout: Duration::from_millis(250),
    };

    let outcome = connector.call(Uri::from_static("http://10.0.0.7:80")).await;

    assert!(outcome.unwrap_err().is::<ConnectTimedOut>());
}

#[tokio::test(start_paused = true)]
async fn a_request_whose_connect_times_out_is_classified_as_a_connect_timeout() {
    let client: Client<_, ReplayBody> =
        Client::builder(TokioExecutor::new()).build(TimedConnector {
            inner: NeverConnects,
            timeout: Duration::from_millis(250),
        });
    let request = Request::builder()
        .uri("http://10.0.0.7:80/x")
        .body(Payload::Empty.body())
        .unwrap();

    let error = client.request(request).await.unwrap_err();

    let classified = classify(&error);
    assert_eq!(classified.error, ForwardError::ConnectTimeout);
    assert_eq!(classified.delivery, Delivery::NotSent);
    assert!(classified.connect);
}

#[tokio::test(start_paused = true)]
async fn an_error_of_the_inner_connector_passes_through_unchanged() {
    let mut connector = TimedConnector {
        inner: tower::service_fn(async |_uri: Uri| {
            Err::<Connected, ConnectError>("refused".into())
        }),
        timeout: Duration::from_millis(250),
    };

    let outcome = connector.call(Uri::from_static("http://10.0.0.7:80")).await;

    assert_eq!(outcome.unwrap_err().to_string(), "refused");
}

#[tokio::test]
async fn a_request_for_a_service_without_endpoints_is_refused_before_anything_is_sent() {
    let forwarder = forwarder_over(Vec::new());
    let request = Request::builder().uri("/x").body(Body::empty()).unwrap();

    let outcome = forwarder.forward(target(), request).await;

    assert_eq!(outcome.unwrap_err(), ForwardError::NoEndpoint);
}

#[tokio::test]
async fn an_endpoint_without_a_valid_address_is_refused_before_anything_is_sent() {
    let forwarder = forwarder_over(vec![endpoint("bad host", 80)]);
    let request = Request::builder().uri("/x").body(Body::empty()).unwrap();

    let outcome = forwarder.forward(target(), request).await;

    assert_eq!(outcome.unwrap_err(), ForwardError::NoEndpoint);
}

/// A body that declares ten bytes and never delivers any.
struct Trickle;

impl hyper::body::Body for Trickle {
    type Data = axum::body::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _context: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        Poll::Pending
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::SizeHint::with_exact(10)
    }
}

#[tokio::test(start_paused = true)]
async fn a_trickling_body_holds_no_permit_and_ends_with_the_request_timeout() {
    let forwarder = forwarder_over(vec![endpoint("10.0.0.1", 8080)]);
    let target = target().with_route(&route_fields(RetryPolicy::Idempotent, false));
    let request = Request::builder()
        .method("PUT")
        .uri("/x")
        .body(Body::new(Trickle))
        .unwrap();
    let started = Instant::now();
    let mut forwarding = Box::pin(forwarder.forward(target, request));

    tokio::select! {
        biased;
        _ = &mut forwarding => panic!("the body never completes"),
        () = std::future::ready(()) => {}
    }
    assert_eq!(forwarder.registry.in_flight("user-service"), 0);
    let outcome = forwarding.await;

    assert_eq!(outcome.unwrap_err(), ForwardError::ResponseTimeout);
    assert!(started.elapsed() >= Duration::from_millis(2_500));
    assert_eq!(forwarder.registry.in_flight("user-service"), 0);
}

#[test]
fn an_ejected_endpoint_is_left_out_of_the_choice() {
    let (first, second) = (endpoint("10.0.0.1", 80), endpoint("10.0.0.2", 80));
    let forwarder = forwarder_over(vec![first.clone(), second.clone()]);
    let target = target();
    let eject = |endpoint: &UpstreamEndpoint| {
        let slot = forwarder.slot(endpoint);
        for _ in 0..target.outlier_threshold() {
            forwarder.record_error(&target, &slot.key);
        }
    };

    eject(&first);
    for _ in 0..20 {
        assert_eq!(forwarder.choose(&target, None).unwrap(), second);
    }
    assert_eq!(
        forwarder.choose(&target, Some(&second)).unwrap_err(),
        ForwardError::NoEndpoint
    );
}

#[test]
fn endpoint_ids_are_equal_only_with_the_same_address_and_port() {
    let one = endpoint("10.0.0.1", 1);
    let same = endpoint("10.0.0.1", 1);
    let other_port = endpoint("10.0.0.1", 2);
    let other_address = endpoint("10.0.0.2", 1);
    let key = EndpointKey {
        address: "10.0.0.1".into(),
        port: 1,
    };

    assert!(id_of(&one) == id_of(&same));
    assert!(id_of(&one) == Borrow::<dyn EndpointId>::borrow(&key));
    assert!(id_of(&one) != id_of(&other_port));
    assert!(id_of(&one) != id_of(&other_address));
    assert!(Borrow::<dyn EndpointId>::borrow(&key) != id_of(&other_address));
}

/// The target of a federated route on an upstream that speaks `protocol`.
fn federated_target(protocol: UpstreamProtocol) -> UpstreamTarget {
    let settings = UpstreamSettings::new(&UpstreamSettingsDraft {
        namespace: "vilnacrm".to_owned(),
        service_name: "user-service".to_owned(),
        catalog_service: "federation".to_owned(),
        port: 8080,
        protocol,
        forward_credentials: true,
        connect_timeout_ms: 250,
        response_timeout_ms: 10_000,
        concurrency_limit: 100,
        retry_budget_percent: 10,
        outlier_threshold: 5,
    })
    .unwrap();
    let flags = RouteFlags::default()
        .with(RouteFlag::Graphql, true)
        .with(RouteFlag::Federated, true);
    let draft = RouteDraft {
        service: "federation".to_owned(),
        methods: vec![HttpMethod::Post],
        ..route_draft(flags, RetryPolicy::None)
    };
    UpstreamTarget::new(
        UpstreamName::new("router").unwrap(),
        RouteId::from_uuid(Uuid::parse("00000000-0000-0000-0000-000000000003").unwrap()),
    )
    .with_settings(&settings)
    .with_route(&RouteFields::new(&draft).unwrap())
}

#[test]
fn a_federated_route_is_offered_only_the_router_and_other_routes_only_their_service() {
    let router: SocketAddr = "127.0.0.1:4000".parse().unwrap();
    let forwarder = forwarder_over(vec![endpoint("10.0.0.7", 8080)]).with_router(Some(router));
    let federated = federated_target(UpstreamProtocol::Http1);

    assert_eq!(forwarder.offered(&federated), [endpoint("127.0.0.1", 4000)]);
    assert_eq!(forwarder.offered(&target()), [endpoint("10.0.0.7", 8080)]);
    assert_eq!(
        forwarder.choose(&federated, None).unwrap(),
        endpoint("127.0.0.1", 4000)
    );
}

#[test]
fn an_ipv6_router_is_reached_through_its_bracketed_authority() {
    let router: SocketAddr = "[::1]:4000".parse().unwrap();
    let forwarder = forwarder_over(Vec::new()).with_router(Some(router));

    let chosen = forwarder
        .choose(&federated_target(UpstreamProtocol::Http1), None)
        .unwrap();

    assert_eq!(authority_of(&chosen).unwrap().as_str(), "[::1]:4000");
}

#[test]
fn without_a_router_a_federated_route_has_no_endpoint_even_when_its_service_has_some() {
    let forwarder = forwarder_over(vec![endpoint("10.0.0.7", 8080)]).with_router(None);

    assert_eq!(
        forwarder.choose(&federated_target(UpstreamProtocol::Http1), None),
        Err(ForwardError::NoEndpoint)
    );
}

#[test]
fn the_router_is_spoken_to_over_http_1_1_by_default_whatever_the_upstream_names() {
    let default = RouterTransport::default();
    assert_eq!(
        protocol_of(&federated_target(UpstreamProtocol::H2c), default),
        UpstreamProtocol::Http1
    );
    assert_eq!(protocol_of(&target(), default), UpstreamProtocol::Http1);
    let h2c = federated_target(UpstreamProtocol::H2c);
    let parts = axum::http::Request::post("/graphql")
        .body(())
        .unwrap()
        .into_parts()
        .0;

    assert_eq!(
        Template::of(parts, &h2c, protocol_of(&h2c, default)).version,
        Version::HTTP_11
    );
}

#[test]
fn the_router_transport_names_the_protocol_of_the_router_hop_and_nothing_else() {
    let h2c = RouterTransport {
        protocol: UpstreamProtocol::H2c,
        pool_idle: 4,
    };
    let forwarder = forwarder_over(Vec::new()).with_router_transport(h2c);
    let routed = federated_target(UpstreamProtocol::Http1);
    let bypassing = federated_target(UpstreamProtocol::Http1).bypassing_router();

    assert_eq!(protocol_of(&routed, h2c), UpstreamProtocol::H2c);
    assert_eq!(protocol_of(&bypassing, h2c), UpstreamProtocol::Http1);
    assert_eq!(protocol_of(&target(), h2c), UpstreamProtocol::Http1);
    assert!(!Arc::ptr_eq(
        &forwarder.client(&routed),
        &forwarder.client(&bypassing)
    ));
    assert!(Arc::ptr_eq(
        &forwarder.client(&routed),
        &forwarder.client(&routed)
    ));
}

// Story 8.8 of issue #27: the router compresses nothing, the gateway compresses at the edge.

#[test]
fn a_federated_request_asks_the_router_for_identity_whatever_the_client_accepts() {
    for accepted in [Some("br"), Some("zstd, br, gzip;q=0.5"), None] {
        let mut request = axum::http::Request::post("/graphql");
        if let Some(accepted) = accepted {
            request = request.header(ACCEPT_ENCODING, accepted);
        }
        let template = template_of(
            request.body(Body::empty()).unwrap(),
            &federated_target(UpstreamProtocol::Http1),
        );

        let sent: Vec<&HeaderValue> = template.headers.get_all(ACCEPT_ENCODING).iter().collect();
        assert_eq!(
            sent,
            [&HeaderValue::from_static("identity")],
            "{accepted:?}"
        );
    }
}

#[test]
fn a_request_of_another_route_keeps_the_encodings_of_the_client() {
    let request = axum::http::Request::get("/users")
        .header(ACCEPT_ENCODING, "br")
        .body(Body::empty())
        .unwrap();

    let template = template_of(request, &target());

    assert_eq!(template.headers[ACCEPT_ENCODING], "br");
}

// Story 8.6 of issue #27: a request that bypasses the router goes to its upstream like any other.

#[test]
fn a_request_that_bypasses_the_router_is_offered_its_service_in_its_protocol_and_asks_for_identity()
{
    let router: SocketAddr = "127.0.0.1:4000".parse().unwrap();
    let forwarder = forwarder_over(vec![endpoint("10.0.0.7", 8080)]).with_router(Some(router));
    let bypassing = federated_target(UpstreamProtocol::H2c).bypassing_router();
    let request = axum::http::Request::post("/graphql")
        .header(ACCEPT_ENCODING, "br")
        .body(Body::empty())
        .unwrap();

    let template = template_of(request, &bypassing);

    assert_eq!(forwarder.offered(&bypassing), [endpoint("10.0.0.7", 8080)]);
    assert_eq!(
        protocol_of(&bypassing, RouterTransport::default()),
        UpstreamProtocol::H2c
    );
    assert_eq!(template.version, Version::HTTP_2);
    assert_eq!(template.headers[ACCEPT_ENCODING], "identity");
}

/// A port that hangs up on every connection, counting them.
#[expect(
    clippy::disallowed_methods,
    reason = "a unit test serves an endpoint on a free loopback port"
)]
async fn hanging_up(accepted: Arc<AtomicUsize>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((connection, _peer)) = listener.accept().await {
            accepted.fetch_add(1, Ordering::SeqCst);
            drop(connection);
        }
    });
    port
}

#[tokio::test]
async fn a_retry_that_also_fails_answers_with_the_failure_of_the_second_attempt() {
    let accepted = Arc::new(AtomicUsize::new(0));
    let first = hanging_up(Arc::clone(&accepted)).await;
    let second = hanging_up(Arc::clone(&accepted)).await;
    let forwarder = forwarder_over(vec![
        endpoint("127.0.0.1", first),
        endpoint("127.0.0.1", second),
    ]);
    let target = target().with_route(&route_fields(RetryPolicy::Idempotent, false));
    let request = Request::builder().uri("/x").body(Body::empty()).unwrap();

    let outcome = forwarder.forward(target, request).await;

    assert!(outcome.is_err());
    assert_eq!(accepted.load(Ordering::SeqCst), 2);
}
