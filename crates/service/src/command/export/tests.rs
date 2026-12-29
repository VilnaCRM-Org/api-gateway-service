use std::convert::Infallible;
use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;

use test_support::log::LogRecorder;

use super::*;

#[derive(Debug)]
struct DocumentFailed;

impl fmt::Display for DocumentFailed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the document failed")
    }
}

impl std::error::Error for DocumentFailed {}

/// A writer that accepts every byte and fails when flushed, or fails at once.
#[derive(Debug)]
struct BrokenWriter {
    fail_write: bool,
}

impl Write for BrokenWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.fail_write {
            Err(io::Error::other("write failed"))
        } else {
            Ok(buffer.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("flush failed"))
    }
}

/// A file name in the system temporary directory that is removed when the value is dropped.
#[derive(Debug)]
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("service-export-{}-{name}", std::process::id())))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        // A file that cannot be removed is left to the operating system's temporary cleanup.
        let _removed = std::fs::remove_file(&self.0);
    }
}

fn text() -> impl Fn() -> Result<String, Infallible> + Copy {
    || Ok("document\n".to_owned())
}

/// The scrubbed error of the one entry.
fn cause(recorder: &LogRecorder) -> String {
    let lines = recorder.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].message, "command failed");
    assert_eq!(lines[0].field("operation"), Some("document.export"));
    lines[0].field("error").unwrap().to_owned()
}

/// The kind of the one entry and whether it says more.
fn failed(recorder: &LogRecorder) -> (String, bool) {
    let said = !cause(recorder).is_empty();
    let lines = recorder.lines();
    (lines[0].field("error.kind").unwrap().to_owned(), said)
}

fn args(output: Option<PathBuf>) -> ExportArgs {
    ExportArgs { output }
}

#[test]
fn without_an_output_path_the_document_goes_to_standard_output() {
    let mut stdout = Vec::new();

    let status = run(text(), &args(None), &mut stdout);

    assert_eq!(status, ExitCode::SUCCESS);
    assert_eq!(String::from_utf8(stdout).unwrap(), "document\n");
}

#[test]
fn with_an_output_path_the_document_goes_to_the_file_only() {
    let file = TempFile::new("written");
    let mut stdout = Vec::new();

    let status = run(text(), &args(Some(file.0.clone())), &mut stdout);

    assert_eq!(status, ExitCode::SUCCESS);
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), "document\n");
    assert_eq!(stdout, Vec::<u8>::new());
}

#[test]
fn a_path_that_cannot_be_written_is_one_entry_with_status_1() {
    let (recorder, _guard) = LogRecorder::install();
    let missing = TempFile::new("no-such-directory").0.join("spec");
    let mut stdout = Vec::new();

    let status = run(text(), &args(Some(missing)), &mut stdout);

    assert_eq!(status, ExitCode::from(1));
    assert_eq!(failed(&recorder), ("not_found".to_owned(), true));
    assert_eq!(stdout, Vec::<u8>::new());
}

#[test]
fn a_document_that_cannot_be_produced_is_reported_and_nothing_is_written() {
    let (recorder, _guard) = LogRecorder::install();
    let file = TempFile::new("not-written");
    let mut stdout = Vec::new();

    let status = run(
        || Err::<String, _>(DocumentFailed),
        &args(Some(file.0.clone())),
        &mut stdout,
    );

    assert_eq!(status, ExitCode::from(1));
    assert_eq!(cause(&recorder), "the document failed");
    assert!(!file.0.exists());
    assert_eq!(stdout, Vec::<u8>::new());
}

#[test]
fn a_failed_write_to_standard_output_is_status_1() {
    let (recorder, _guard) = LogRecorder::install();
    let mut stdout = BrokenWriter { fail_write: true };

    let status = run(text(), &args(None), &mut stdout);

    assert_eq!(status, ExitCode::from(1));
    assert_eq!(cause(&recorder), "write failed");
}

#[test]
fn a_failed_flush_of_standard_output_is_status_1() {
    let (recorder, _guard) = LogRecorder::install();
    let mut stdout = BrokenWriter { fail_write: false };

    let status = run(text(), &args(None), &mut stdout);

    assert_eq!(status, ExitCode::from(1));
    assert_eq!(cause(&recorder), "flush failed");
}
