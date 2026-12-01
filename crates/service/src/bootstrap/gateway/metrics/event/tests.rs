use tracing::subscriber::with_default;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use super::{Collected, Reading};

/// A layer that keeps the fields of the events it sees.
#[derive(Debug, Clone, Default)]
struct Keep(std::sync::Arc<std::sync::Mutex<Vec<Collected>>>);

impl<S> Layer<S> for Keep
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut collected = Collected::default();
        event.record(&mut collected);
        self.0.lock().unwrap().push(collected);
    }
}

fn collected(emit: impl FnOnce()) -> Collected {
    let keep = Keep::default();
    with_default(Registry::default().with(keep.clone()), emit);
    keep.0.lock().unwrap().pop().unwrap()
}

#[test]
fn the_fields_of_an_event_are_sorted_by_their_type() {
    let value = collected(|| {
        tracing::info!(
            metric = "demo",
            version = -3_i64,
            count = 7_u64,
            seconds = 0.25_f64,
            reason = "stale",
            digest = %"abc",
            "a message"
        );
    });

    assert_eq!(value.metric(), Some("demo"));
    assert_eq!(value.number("version"), Some(Reading::Signed(-3)));
    assert_eq!(value.number("count"), Some(Reading::Unsigned(7)));
    assert_eq!(value.number("seconds"), Some(Reading::Float(0.25)));
    assert_eq!(value.text("reason"), Some("stale"));
    assert_eq!(value.text("digest"), Some("abc"));
}

#[test]
fn the_message_is_not_a_field() {
    let value = collected(|| tracing::info!(metric = "demo", "a message"));

    assert_eq!(value.text("message"), None);
    assert_eq!(value.metric(), Some("demo"));
}

#[test]
fn a_field_that_is_not_there_is_none() {
    let value = collected(|| tracing::info!(metric = "demo"));

    assert_eq!(value.number("seconds"), None);
    assert_eq!(value.text("reason"), None);
}

#[test]
fn a_real_number_that_is_not_finite_is_not_kept() {
    let value =
        collected(|| tracing::info!(metric = "demo", seconds = f64::NAN, ratio = f64::INFINITY));

    assert_eq!(value.number("seconds"), None);
    assert_eq!(value.number("ratio"), None);
}

#[test]
fn an_event_without_a_metric_field_names_no_metric() {
    let value = collected(|| tracing::info!(count = 1_u64));

    assert_eq!(value.metric(), None);
}

#[test]
fn a_counter_amount_is_a_non_negative_integer() {
    assert_eq!(Reading::Unsigned(4).amount(), Some(4));
    assert_eq!(Reading::Signed(4).amount(), Some(4));
    assert_eq!(Reading::Signed(-1).amount(), None);
    assert_eq!(Reading::Float(1.0).amount(), None);
}

#[test]
fn a_duration_is_never_below_zero() {
    assert_eq!(Reading::Float(-0.5).seconds(), Some(0.0));
    assert_eq!(Reading::Float(0.5).seconds(), Some(0.5));
    assert_eq!(Reading::Unsigned(3).seconds(), Some(3.0));
    assert_eq!(Reading::Signed(-3).seconds(), Some(0.0));
    assert_eq!(Reading::Unsigned(u64::MAX).seconds(), None);
    assert_eq!(Reading::Signed(i64::MIN).seconds(), None);
}

#[test]
fn a_reading_renders_as_its_number() {
    assert_eq!(Reading::Unsigned(7).to_string(), "7");
    assert_eq!(Reading::Signed(-7).to_string(), "-7");
    assert_eq!(Reading::Float(0.5).to_string(), "0.5");
    assert_eq!(Reading::Float(1.0).to_string(), "1");
}

/// What one event left in a value that is cleared and reused for every event.
type Seen = (Option<String>, Option<String>, Option<Reading>);

/// A layer that records every event into the same value.
#[derive(Debug, Clone, Default)]
struct Reuse(std::sync::Arc<std::sync::Mutex<(Collected, Vec<Seen>)>>);

impl<S> Layer<S> for Reuse
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut guard = self.0.lock().unwrap();
        let (collected, seen) = &mut *guard;
        collected.clear();
        event.record(collected);
        seen.push((
            collected.metric().map(str::to_owned),
            collected.text("reason").map(str::to_owned),
            collected.number("count"),
        ));
        drop(guard);
    }
}

#[test]
fn a_value_cleared_between_events_keeps_only_the_fields_of_the_latest() {
    let reuse = Reuse::default();
    with_default(Registry::default().with(reuse.clone()), || {
        tracing::info!(metric = "first", reason = %"stale", count = 1_u64);
        tracing::info!(metric = "second");
    });

    let seen = std::mem::take(&mut reuse.0.lock().unwrap().1);
    assert_eq!(
        seen,
        [
            (
                Some("first".to_owned()),
                Some("stale".to_owned()),
                Some(Reading::Unsigned(1))
            ),
            (Some("second".to_owned()), None, None),
        ]
    );
}
