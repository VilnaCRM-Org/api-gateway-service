//! The series of one metric: how its events fold into values and how they are written out in the
//! Prometheus text format.
//!
//! The series of a family live in a copy-on-write map behind an [`ArcSwap`]: an event whose label
//! set is known finds its series without a lock and folds into it with atomic operations. Only the
//! first event of a new label set takes the lock of its family, to publish a map that holds it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use arc_swap::ArcSwap;

use super::catalogue::{BUCKETS, Kind, Spec};
use super::event::{Collected, Reading};
use super::label::{ABSENT, word};

/// The most label sets one metric keeps; an event with a new set beyond it is dropped.
pub(super) const MAX_SERIES: usize = 128;

/// What separates the label values in the key of a series. It sorts below every byte a label
/// value may hold, so the keys sort as the lists of their values do.
const SEPARATOR: char = '\u{1f}';

/// What one event adds to a series.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Update {
    /// An amount added to a counter.
    Add(u64),
    /// The latest reading of a gauge.
    Set(Reading),
    /// A duration in seconds observed by a histogram.
    Observe(f64),
    /// The presence of an info metric.
    Mark,
}

/// A cumulative histogram over [`BUCKETS`] whose observations are atomic additions.
#[derive(Debug)]
struct Histogram {
    buckets: Box<[AtomicU64]>,
    count: AtomicU64,
    sum: AtomicU64,
}

/// What a histogram held when it was read.
#[derive(Debug, Clone, PartialEq)]
struct HistogramReading {
    buckets: Vec<u64>,
    count: u64,
    sum: f64,
}

impl HistogramReading {
    fn empty() -> Self {
        Self {
            buckets: vec![0; BUCKETS.len()],
            count: 0,
            sum: 0.0,
        }
    }
}

impl Histogram {
    fn empty() -> Self {
        Self {
            buckets: BUCKETS.iter().map(|_bound| AtomicU64::new(0)).collect(),
            count: AtomicU64::new(0),
            sum: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    fn observe(&self, seconds: f64) {
        for (bucket, bound) in self.buckets.iter().zip(BUCKETS) {
            if seconds <= bound {
                add(bucket, 1);
            }
        }
        add(&self.count, 1);
        self.sum
            .update(Ordering::Relaxed, Ordering::Relaxed, |bits| {
                (f64::from_bits(bits) + seconds).to_bits()
            });
    }

    fn read(&self) -> HistogramReading {
        HistogramReading {
            buckets: self
                .buckets
                .iter()
                .map(|bucket| bucket.load(Ordering::Relaxed))
                .collect(),
            count: self.count.load(Ordering::Relaxed),
            sum: f64::from_bits(self.sum.load(Ordering::Relaxed)),
        }
    }
}

/// Adds `amount` to `counter`, saturating at its largest value.
fn add(counter: &AtomicU64, amount: u64) {
    counter.update(Ordering::Relaxed, Ordering::Relaxed, |total| {
        total.saturating_add(amount)
    });
}

/// The value of one series.
#[derive(Debug)]
enum Cell {
    Count(AtomicU64),
    Reading(Mutex<Reading>),
    Seconds(Histogram),
    Info,
}

/// What a series held when it was read.
#[derive(Debug, Clone, PartialEq)]
enum CellReading {
    Count(u64),
    Reading(Reading),
    Seconds(HistogramReading),
    Info,
}

impl Cell {
    /// The cell of a series whose first event brought `update`.
    fn starting(update: Update) -> Self {
        let cell = match update {
            Update::Add(_) => Self::Count(AtomicU64::new(0)),
            Update::Set(reading) => Self::Reading(Mutex::new(reading)),
            Update::Observe(_) => Self::Seconds(Histogram::empty()),
            Update::Mark => Self::Info,
        };
        cell.apply(update);
        cell
    }

    /// Folds `update` into the cell; an update of another kind changes nothing.
    fn apply(&self, update: Update) {
        match (self, update) {
            (Self::Count(total), Update::Add(amount)) => add(total, amount),
            (Self::Reading(latest), Update::Set(reading)) => *locked(latest) = reading,
            (Self::Seconds(histogram), Update::Observe(seconds)) => histogram.observe(seconds),
            (Self::Count(_) | Self::Reading(_) | Self::Seconds(_) | Self::Info, _) => {}
        }
    }

    fn read(&self) -> CellReading {
        match self {
            Self::Count(total) => CellReading::Count(total.load(Ordering::Relaxed)),
            Self::Reading(latest) => CellReading::Reading(*locked(latest)),
            Self::Seconds(histogram) => CellReading::Seconds(histogram.read()),
            Self::Info => CellReading::Info,
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One label set of a metric with its value.
#[derive(Debug)]
struct Series {
    labels: Box<[Box<str>]>,
    cell: Cell,
}

/// The series of a family by the key of their label values.
type SeriesMap = BTreeMap<Box<str>, Arc<Series>>;

/// One metric of the catalogue with the series its events produced.
#[derive(Debug)]
pub(super) struct Family {
    spec: &'static Spec,
    series: ArcSwap<SeriesMap>,
    /// Taken only by the first event of a new label set, so that two of them never publish maps
    /// that lose each other's series.
    growing: Mutex<()>,
}

impl Family {
    /// A family without a series.
    #[must_use]
    pub(super) fn new(spec: &'static Spec) -> Self {
        Self {
            spec,
            series: ArcSwap::from_pointee(SeriesMap::new()),
            growing: Mutex::new(()),
        }
    }

    /// The metric this family holds.
    #[must_use]
    pub(super) const fn spec(&self) -> &'static Spec {
        self.spec
    }

    /// Folds `event` into the series of its labels; `key` is a buffer the key of the series is
    /// written to, kept by the caller so that a known series costs no allocation. An event that
    /// lacks the reading its metric needs changes nothing.
    pub(super) fn record(&self, event: &Collected, key: &mut String) {
        let Some(update) = self.update_of(event) else {
            return;
        };
        key.clear();
        for (index, name) in self.spec.labels.iter().enumerate() {
            if index > 0 {
                key.push(SEPARATOR);
            }
            key.push_str(label_value(event, name));
        }
        if let Some(series) = self.series.load().get(key.as_str()) {
            series.cell.apply(update);
            return;
        }
        self.grow(event, key, update);
    }

    /// Publishes a map that holds the new series of `key`, unless another event published it in
    /// the meantime or the metric holds [`MAX_SERIES`] already. A metric of the latest label set
    /// only keeps the new series alone.
    fn grow(&self, event: &Collected, key: &str, update: Update) {
        let _growing = locked(&self.growing);
        let current = self.series.load_full();
        if let Some(series) = current.get(key) {
            series.cell.apply(update);
            return;
        }
        let mut next = if self.spec.latest_only {
            SeriesMap::new()
        } else if current.len() >= MAX_SERIES {
            return;
        } else {
            SeriesMap::clone(&current)
        };
        let labels = self
            .spec
            .labels
            .iter()
            .map(|name| Box::from(label_value(event, name)))
            .collect();
        let series = Series {
            labels,
            cell: Cell::starting(update),
        };
        next.insert(Box::from(key), Arc::new(series));
        self.series.store(Arc::new(next));
    }

    fn update_of(&self, event: &Collected) -> Option<Update> {
        let reading = self.spec.value.and_then(|field| event.number(field));
        match self.spec.kind {
            Kind::Counter => {
                let amount = self
                    .spec
                    .value
                    .map_or(Some(1), |_field| reading?.amount())?;
                Some(Update::Add(amount))
            }
            Kind::Gauge => reading.map(Update::Set),
            Kind::Histogram => Some(Update::Observe(reading?.seconds()?)),
            Kind::Info => Some(Update::Mark),
        }
    }

    /// Appends the family to `out`: its `# HELP` and `# TYPE` lines and one line per sample. A
    /// counter or histogram without labels is written as zero before its first event.
    pub(super) fn render(&self, out: &mut String) {
        let spec = self.spec;
        for part in ["# HELP ", spec.name, " ", spec.help, "\n"] {
            out.push_str(part);
        }
        for part in ["# TYPE ", spec.name, " ", type_of(spec.kind), "\n"] {
            out.push_str(part);
        }
        let series = self.series.load();
        if series.is_empty() {
            self.render_unseen(out);
        }
        for series in series.values() {
            self.render_cell(out, &series.labels, &series.cell.read());
        }
    }

    /// The zero of a metric that has no label to wait for.
    fn render_unseen(&self, out: &mut String) {
        if !self.spec.labels.is_empty() {
            return;
        }
        match self.spec.kind {
            Kind::Counter => self.render_cell(out, &[], &CellReading::Count(0)),
            Kind::Histogram => {
                self.render_cell(out, &[], &CellReading::Seconds(HistogramReading::empty()));
            }
            Kind::Gauge | Kind::Info => {}
        }
    }

    fn render_cell(&self, out: &mut String, values: &[Box<str>], cell: &CellReading) {
        let name = self.spec.name;
        match cell {
            CellReading::Count(total) => sample(out, name, &self.label_set(values, None), total),
            CellReading::Reading(reading) => {
                sample(out, name, &self.label_set(values, None), reading);
            }
            CellReading::Info => sample(out, name, &self.label_set(values, None), &1),
            CellReading::Seconds(histogram) => self.render_histogram(out, values, histogram),
        }
    }

    fn render_histogram(
        &self,
        out: &mut String,
        values: &[Box<str>],
        histogram: &HistogramReading,
    ) {
        let name = self.spec.name;
        for (bound, count) in BUCKETS.iter().zip(&histogram.buckets) {
            let labels = self.label_set(values, Some(&bound.to_string()));
            sample(out, &format!("{name}_bucket"), &labels, count);
        }
        let infinity = self.label_set(values, Some("+Inf"));
        sample(out, &format!("{name}_bucket"), &infinity, &histogram.count);
        let labels = self.label_set(values, None);
        sample(out, &format!("{name}_sum"), &labels, &histogram.sum);
        sample(out, &format!("{name}_count"), &labels, &histogram.count);
    }

    /// `{name="value",...}` for the labels of the metric, with the bucket bound `le` last; empty
    /// when there is nothing to write.
    fn label_set(&self, values: &[Box<str>], le: Option<&str>) -> String {
        let mut pairs: Vec<String> = self
            .spec
            .labels
            .iter()
            .zip(values)
            .map(|(name, value)| format!("{name}=\"{value}\""))
            .collect();
        if let Some(bound) = le {
            pairs.push(format!("le=\"{bound}\""));
        }
        if pairs.is_empty() {
            String::new()
        } else {
            format!("{{{}}}", pairs.join(","))
        }
    }
}

/// The value of the label `name` of `event`: the word it carries, [`ABSENT`] when it carries none.
fn label_value<'event>(event: &'event Collected, name: &str) -> &'event str {
    event.text(name).map_or(ABSENT, word)
}

const fn type_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Counter => "counter",
        Kind::Gauge | Kind::Info => "gauge",
        Kind::Histogram => "histogram",
    }
}

fn sample(out: &mut String, name: &str, labels: &str, value: &dyn std::fmt::Display) {
    for part in [name, labels, " ", &value.to_string(), "\n"] {
        out.push_str(part);
    }
}

#[cfg(test)]
mod tests;
