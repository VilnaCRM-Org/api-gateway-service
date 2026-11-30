//! The series of one metric: how its events fold into values and how they are written out in the
//! Prometheus text format.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::catalogue::{BUCKETS, Kind, Spec};
use super::event::{Collected, Reading};
use super::label::{ABSENT, safe};

/// The most label sets one metric keeps; an event with a new set beyond it is dropped.
pub(super) const MAX_SERIES: usize = 128;

/// The value of one series.
#[derive(Debug, Clone)]
enum Cell {
    Count(u64),
    Reading(Reading),
    Seconds(Histogram),
    Info,
}

/// A cumulative histogram over [`BUCKETS`].
#[derive(Debug, Clone)]
struct Histogram {
    buckets: Vec<u64>,
    count: u64,
    sum: f64,
}

impl Histogram {
    fn empty() -> Self {
        Self {
            buckets: vec![0; BUCKETS.len()],
            count: 0,
            sum: 0.0,
        }
    }

    fn observed(mut self, seconds: f64) -> Self {
        for (bucket, bound) in self.buckets.iter_mut().zip(BUCKETS) {
            if seconds <= bound {
                *bucket = bucket.saturating_add(1);
            }
        }
        self.count = self.count.saturating_add(1);
        self.sum += seconds;
        self
    }
}

impl Cell {
    const fn total(&self) -> u64 {
        match self {
            Self::Count(total) => *total,
            Self::Reading(_) | Self::Seconds(_) | Self::Info => 0,
        }
    }

    const fn histogram(&self) -> Option<&Histogram> {
        match self {
            Self::Seconds(histogram) => Some(histogram),
            Self::Count(_) | Self::Reading(_) | Self::Info => None,
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One metric of the catalogue with the series its events produced.
#[derive(Debug)]
pub(super) struct Family {
    spec: &'static Spec,
    series: Mutex<BTreeMap<Vec<String>, Cell>>,
}

impl Family {
    /// A family without a series.
    #[must_use]
    pub(super) const fn new(spec: &'static Spec) -> Self {
        Self {
            spec,
            series: Mutex::new(BTreeMap::new()),
        }
    }

    /// The metric this family holds.
    #[must_use]
    pub(super) const fn spec(&self) -> &'static Spec {
        self.spec
    }

    /// Folds `event` into the series of its labels. An event that lacks the reading its metric
    /// needs changes nothing.
    pub(super) fn record(&self, event: &Collected) {
        let labels: Vec<String> = self
            .spec
            .labels
            .iter()
            .map(|name| event.text(name).map_or_else(|| ABSENT.to_owned(), safe))
            .collect();
        let mut series = locked(&self.series);
        let Some(next) = self.fold(series.get(&labels), event) else {
            return;
        };
        if self.spec.latest_only {
            series.clear();
        } else if series.len() >= MAX_SERIES && !series.contains_key(&labels) {
            return;
        }
        series.insert(labels, next);
    }

    fn fold(&self, known: Option<&Cell>, event: &Collected) -> Option<Cell> {
        let reading = self.spec.value.and_then(|field| event.number(field));
        match self.spec.kind {
            Kind::Counter => {
                let amount = self
                    .spec
                    .value
                    .map_or(Some(1), |_field| reading?.amount())?;
                Some(Cell::Count(
                    known.map_or(0, Cell::total).saturating_add(amount),
                ))
            }
            Kind::Gauge => reading.map(Cell::Reading),
            Kind::Histogram => {
                let seconds = reading?.seconds()?;
                let before = known
                    .and_then(Cell::histogram)
                    .map_or_else(Histogram::empty, Clone::clone);
                Some(Cell::Seconds(before.observed(seconds)))
            }
            Kind::Info => Some(Cell::Info),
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
        let series = locked(&self.series);
        if series.is_empty() {
            self.render_unseen(out);
        }
        for (labels, cell) in &*series {
            self.render_cell(out, labels, cell);
        }
    }

    /// The zero of a metric that has no label to wait for.
    fn render_unseen(&self, out: &mut String) {
        if !self.spec.labels.is_empty() {
            return;
        }
        match self.spec.kind {
            Kind::Counter => self.render_cell(out, &[], &Cell::Count(0)),
            Kind::Histogram => self.render_cell(out, &[], &Cell::Seconds(Histogram::empty())),
            Kind::Gauge | Kind::Info => {}
        }
    }

    fn render_cell(&self, out: &mut String, values: &[String], cell: &Cell) {
        let name = self.spec.name;
        match cell {
            Cell::Count(total) => sample(out, name, &self.label_set(values, None), total),
            Cell::Reading(reading) => sample(out, name, &self.label_set(values, None), reading),
            Cell::Info => sample(out, name, &self.label_set(values, None), &1),
            Cell::Seconds(histogram) => self.render_histogram(out, values, histogram),
        }
    }

    fn render_histogram(&self, out: &mut String, values: &[String], histogram: &Histogram) {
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
    fn label_set(&self, values: &[String], le: Option<&str>) -> String {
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
