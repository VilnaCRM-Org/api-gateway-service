//! A server that answers every request with one prepared response, for the tests of the adapters
//! that call an HTTP API.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// A running stub: the port it listens on and the head of every request it took.
pub(crate) struct Stub {
    pub(crate) port: u16,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    /// The request lines and headers received so far, one text per request.
    pub(crate) fn heads(&self) -> Vec<String> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The text of a response with `status` (for example `200 OK`) and `body`.
pub(crate) fn response(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Serves `response` to every connection on a free loopback port.
#[expect(
    clippy::disallowed_methods,
    reason = "a test serves on a free loopback port"
)]
pub(crate) async fn answering(response: Vec<u8>) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let taken = Arc::clone(&heads);
    drop(tokio::spawn(async move {
        loop {
            let (mut stream, _peer) = listener.accept().await.unwrap();
            let mut buffer = vec![0_u8; 4096];
            // log-policy: a stub server of the tests, whose client may close early
            let read = stream.read(&mut buffer).await.unwrap_or(0);
            taken
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(String::from_utf8_lossy(buffer.get(..read).unwrap_or_default()).into_owned());
            // log-policy: a stub server of the tests, whose client may close early
            drop(stream.write_all(&response).await);
            // log-policy: a stub server of the tests, whose client may close early
            drop(stream.shutdown().await);
        }
    }));
    Stub { port, heads }
}
