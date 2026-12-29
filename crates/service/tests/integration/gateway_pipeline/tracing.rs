//! The span `gateway.request` of the public pipeline (NFR-27): every log line of a request carries
//! its request id, and no credential reaches a recorded field.

use std::sync::{Arc, Mutex, PoisonError};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_domain::{ForwardError, UpstreamForwarder, UpstreamTarget};
use test_support::gateway_snapshot::CountingPolicyView;
use test_support::seed::TestRng;
use tower::ServiceExt as _;
use tracing::field::{Field, Visit};
use tracing::span::Attributes;
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use super::{GOOD, pipeline_over, snapshot};

pub(crate) type Fields = Vec<(String, String)>;

#[derive(Default)]
struct Collect(Fields);

impl Visit for Collect {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push((field.name().to_owned(), value.to_owned()));
    }
}

struct SpanFields(Fields);

/// One event with the fields of the span it was emitted in.
#[derive(Debug, Clone)]
pub(crate) struct Line {
    pub(crate) message: String,
    pub(crate) span_name: Option<String>,
    pub(crate) span_fields: Fields,
}

#[derive(Clone, Default)]
pub(crate) struct Capture {
    pub(crate) lines: Arc<Mutex<Vec<Line>>>,
    closed: Arc<Mutex<Vec<(String, Fields)>>>,
}

impl<S> Layer<S> for Capture
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &tracing::Id, context: Context<'_, S>) {
        let mut collect = Collect::default();
        attributes.record(&mut collect);
        if let Some(span) = context.span(id) {
            span.extensions_mut().insert(SpanFields(collect.0));
        }
    }

    fn on_record(
        &self,
        id: &tracing::Id,
        values: &tracing::span::Record<'_>,
        context: Context<'_, S>,
    ) {
        let mut collect = Collect::default();
        values.record(&mut collect);
        if let Some(span) = context.span(id)
            && let Some(stored) = span.extensions_mut().get_mut::<SpanFields>()
        {
            stored.0.extend(collect.0);
        }
    }

    fn on_close(&self, id: tracing::Id, context: Context<'_, S>) {
        if let Some(span) = context.span(&id) {
            let fields = span
                .extensions()
                .get::<SpanFields>()
                .map_or_default(|stored| stored.0.clone());
            self.closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((span.name().to_owned(), fields));
        }
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let mut collect = Collect::default();
        event.record(&mut collect);
        let message = collect
            .0
            .iter()
            .find(|(name, _value)| name == "message")
            .map_or_default(|(_name, value)| value.clone());
        let span = context.event_span(event);
        let line = Line {
            message,
            span_name: span.as_ref().map(|span| span.name().to_owned()),
            span_fields: span
                .and_then(|span| {
                    span.extensions()
                        .get::<SpanFields>()
                        .map(|stored| stored.0.clone())
                })
                .unwrap_or_default(),
        };
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line);
    }
}

/// The trace of the caller.
const TRACE: &str = "0af7651916cd43dd8448eb211c80319c";

/// A forwarder that writes one log line while it handles the request, as an upstream call would.
#[derive(Debug)]
struct LoggingForwarder;

#[async_trait::async_trait]
impl UpstreamForwarder for LoggingForwarder {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        _target: UpstreamTarget,
        _request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        tracing::info!("forwarding to the upstream");
        Ok(StatusCode::OK.into_response())
    }
}

pub(crate) fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(field, _value)| field == name)
        .map(|(_name, value)| value.as_str())
}

#[tokio::test]
async fn the_log_lines_of_a_proxied_request_carry_its_request_id_and_no_credential() {
    let capture = Capture::default();
    let guard = tracing::subscriber::set_default(Registry::default().with(capture.clone()));
    let mut rng = TestRng::from_env();
    let view = Arc::new(CountingPolicyView::serving(snapshot(&mut rng, true)));
    let (router, _clock, _freshness) = pipeline_over(&view, Arc::new(LoggingForwarder), None);
    let request = Request::get("/api/users/1?token=query-secret")
        .header("host", super::HOST)
        .header("authorization", format!("Bearer {GOOD}"))
        .header("cookie", "session=cookie-secret")
        .header("x-request-id", "0190f2a8-7b3c-4d4e-8f10-1234567890ab")
        .header("traceparent", format!("00-{TRACE}-b7ad6b7169203331-01"))
        .body(Body::empty())
        .unwrap();

    let response = router.oneshot(request).await.unwrap();
    drop(guard);

    assert_eq!(response.status(), StatusCode::OK);
    let lines = capture
        .lines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let forwarding = lines
        .iter()
        .find(|line| line.message == "forwarding to the upstream")
        .unwrap();
    assert_eq!(forwarding.span_name.as_deref(), Some("gateway.request"));
    let fields = &forwarding.span_fields;
    assert_eq!(
        field(fields, "request_id"),
        Some("0190f2a8-7b3c-4d4e-8f10-1234567890ab")
    );
    assert_eq!(field(fields, "trace_id"), Some(TRACE));
    assert_eq!(field(fields, "http.request.method"), Some("GET"));
    assert!(field(fields, "route_id").is_some());
    assert_eq!(field(fields, "decision"), Some("allow"));
    let closed = capture
        .closed
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let (_name, final_fields) = closed
        .iter()
        .find(|(name, _fields)| name == "gateway.request")
        .unwrap();
    assert_eq!(
        field(final_fields, "http.response.status_code"),
        Some("200")
    );
    let recorded = format!("{lines:?}{closed:?}");
    for (label, secret) in [
        ("the bearer token", GOOD),
        ("the query secret", "query-secret"),
        ("the cookie secret", "cookie-secret"),
    ] {
        assert!(!recorded.contains(secret), "{label} was recorded");
    }
}
