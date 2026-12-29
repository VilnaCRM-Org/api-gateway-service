//! The metrics registry (Story 16.2, NFR-20, NFR-27).
//!
//! Every metric of NFR-27 is a `tracing` event that carries a `metric` field and the reading in
//! the field that [`catalogue`] names for it. The `MetricsLayer` of the process subscriber folds
//! those events into a registry, and `GET /metrics` renders the registry in the Prometheus text
//! format: on the probe listener of the gateway and, outside `/api`, on `iam-control`. The route
//! is no part of the REST or GraphQL contract, so the contract snapshots do not change.
//!
//! The registry reads the events whatever their target and level, so the log level (`LOG_LEVEL`)
//! never hides a metric. The only values that reach the text are numbers and label values that
//! passed [`label::safe`]: a credential, a cookie, a document, a concrete path, a subject id or an
//! IP address that an event carries in some field is never rendered.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse as _, Response};
use axum::routing::{MethodRouter, get};
use tracing::{Event, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

pub use self::catalogue::{CATALOGUE, Kind, Plane, Spec};
use self::event::{Collected, METRIC_FIELD};
use self::family::Family;

pub mod catalogue;
mod event;
mod family;
pub mod label;

/// The media type of the Prometheus text format.
pub const CONTENT_TYPE_TEXT: &str = "text/plain; version=0.0.4; charset=utf-8";

/// The registry: one family per metric of the catalogue, and the index of each family by the name
/// of its metric, built once with the registry so that an event finds its family without a lock.
#[derive(Debug)]
pub struct Metrics {
    families: Vec<Family>,
    by_name: HashMap<&'static str, usize>,
}

/// The buffers an event is collected into and the key of its series is written to, reused by every
/// metric event of a thread.
#[derive(Debug, Default)]
struct Scratch {
    event: Collected,
    key: String,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

/// Runs `work` over the buffers of this thread; over fresh buffers when they are in use (an event
/// emitted while another is folded) or already gone (an event emitted while the thread exits).
fn with_scratch(work: impl Fn(&mut Scratch)) {
    let reused = SCRATCH.try_with(|cell| {
        cell.try_borrow_mut()
            .map(|mut scratch| work(&mut scratch))
            .is_ok()
    });
    if !matches!(reused, Ok(true)) {
        work(&mut Scratch::default());
    }
}

static GLOBAL: OnceLock<Arc<Metrics>> = OnceLock::new();

impl Metrics {
    /// A registry without a series.
    #[must_use]
    pub fn new() -> Self {
        Self {
            families: CATALOGUE.iter().map(Family::new).collect(),
            by_name: CATALOGUE
                .iter()
                .enumerate()
                .map(|(index, spec)| (spec.name, index))
                .collect(),
        }
    }

    /// The registry of this process: the one the subscriber feeds and `/metrics` renders.
    #[must_use]
    pub fn global() -> Arc<Self> {
        Arc::clone(GLOBAL.get_or_init(|| Arc::new(Self::new())))
    }

    /// The layer that folds the metric events of a subscriber into this registry.
    ///
    /// It looks only at events that carry a `metric` field, so it costs the other events nothing,
    /// and it has a filter of its own: the level filter of the log does not apply to it.
    #[must_use]
    pub fn layer<S>(self: &Arc<Self>) -> impl Layer<S> + Send + Sync + 'static + use<S>
    where
        S: Subscriber + for<'span> LookupSpan<'span>,
    {
        MetricsLayer {
            metrics: Arc::clone(self),
        }
        .with_filter(filter_fn(carries_metric))
    }

    /// Folds one event into the family it names; an event that names no metric of the catalogue is
    /// ignored.
    fn apply(&self, event: &Collected, key: &mut String) {
        let Some(name) = event.metric() else {
            return;
        };
        if let Some(family) = self
            .by_name
            .get(name)
            .and_then(|index| self.families.get(*index))
        {
            family.record(event, key);
        }
    }

    /// The Prometheus text of the metrics that `plane` exposes.
    #[must_use]
    pub fn render(&self, plane: Plane) -> String {
        let mut out = String::new();
        for family in self
            .families
            .iter()
            .filter(|family| family.spec().plane == plane)
        {
            family.render(&mut out);
        }
        out
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// The layer that feeds a [`Metrics`].
#[derive(Debug)]
struct MetricsLayer {
    metrics: Arc<Metrics>,
}

impl<S> Layer<S> for MetricsLayer
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        with_scratch(|scratch| {
            scratch.event.clear();
            event.record(&mut scratch.event);
            self.metrics.apply(&scratch.event, &mut scratch.key);
        });
    }
}

/// Whether the callsite is an event with a `metric` field.
fn carries_metric(metadata: &Metadata<'_>) -> bool {
    metadata.is_event() && metadata.fields().field(METRIC_FIELD).is_some()
}

/// What the handler of `/metrics` reads: the registry and the plane it renders.
#[derive(Debug, Clone)]
struct Scrape {
    metrics: Arc<Metrics>,
    plane: Plane,
}

async fn scrape(State(scrape): State<Scrape>) -> Response {
    let text = scrape.metrics.render(scrape.plane);
    ([(CONTENT_TYPE, CONTENT_TYPE_TEXT)], text).into_response()
}

/// The route `GET /metrics` of `plane` over `metrics`.
pub fn route_of<T>(metrics: Arc<Metrics>, plane: Plane) -> MethodRouter<T>
where
    T: Clone + Send + Sync + 'static,
{
    get(scrape).with_state(Scrape { metrics, plane })
}

/// The route `GET /metrics` of `plane` over the registry of the process.
pub fn route<T>(plane: Plane) -> MethodRouter<T>
where
    T: Clone + Send + Sync + 'static,
{
    route_of(Metrics::global(), plane)
}

#[cfg(test)]
mod tests;
