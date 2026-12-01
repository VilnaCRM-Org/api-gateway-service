use std::io::Write as _;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::non_blocking;

/// A writer that holds every write until it is opened, like a standard output nobody reads.
#[derive(Debug, Clone, Default)]
struct Held {
    open: Arc<(Mutex<bool>, Condvar)>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Held {
    fn release(&self) {
        let (open, opened) = &*self.open;
        *open.lock().unwrap() = true;
        opened.notify_all();
    }

    fn text(&self) -> String {
        String::from_utf8(self.written.lock().unwrap().clone()).unwrap()
    }
}

impl std::io::Write for Held {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let (open, opened) = &*self.open;
        let held = open
            .lock()
            .map_err(|_poisoned| std::io::Error::other("poisoned"))?;
        let guard = opened
            .wait_while(held, |open| !*open)
            .map_err(|_poisoned| std::io::Error::other("poisoned"))?;
        drop(guard);
        self.written
            .lock()
            .map_err(|_poisoned| std::io::Error::other("poisoned"))?
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_thread_that_logs_does_not_wait_for_a_writer_that_blocks() {
    let held = Held::default();
    let (writer, flushed) = non_blocking(held.clone());
    let (done, finished) = mpsc::channel();

    let logging = std::thread::spawn(move || {
        let mut writer = writer;
        writer.write_all(b"{\"message\":\"first\"}\n").unwrap();
        writer.write_all(b"{\"message\":\"second\"}\n").unwrap();
        done.send(()).unwrap();
    });

    finished.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(held.text(), "");
    held.release();
    logging.join().unwrap();
    drop(flushed);
    assert_eq!(
        held.text(),
        "{\"message\":\"first\"}\n{\"message\":\"second\"}\n"
    );
}
