//! Renders the captured log entries, so that a test compares a whole entry at once.

use test_support::log::{LogLine, LogRecorder};

/// Every recorded entry as `LEVEL [metrics ]message{ name=value}`.
pub(crate) fn entries(log: &LogRecorder) -> Vec<String> {
    log.lines().iter().map(rendered).collect()
}

fn rendered(line: &LogLine) -> String {
    let mut text = line.level.to_string();
    if line.target == "metrics" {
        text.push_str(" metrics");
    }
    if !line.message.is_empty() {
        text = format!("{text} {}", line.message);
    }
    for (name, value) in &line.fields {
        text = format!("{text} {name}={value}");
    }
    text
}
