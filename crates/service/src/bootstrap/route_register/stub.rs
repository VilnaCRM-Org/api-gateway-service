//! A management API with prepared answers, for the tests of the route Job.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

/// The token that the tests put into the token file.
pub(crate) const TOKEN: &str = "s3cret-token";

/// A running stub.
pub(crate) struct Stub {
    /// Its base URL.
    pub(crate) url: String,
    /// The file with [`TOKEN`].
    pub(crate) token_file: PathBuf,
    requests: Receiver<String>,
}

impl Stub {
    /// The head and the body of every request since the last call.
    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.try_iter().collect()
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        // A file that cannot be removed is left to the cleanup of the operating system.
        let _removed = std::fs::remove_file(&self.token_file);
    }
}

/// An answer with `status` (such as `200 OK`), `headers` (each ends with a line break) and `body`.
pub(crate) fn answer(status: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    format!(
        "HTTP/1.1 {status}\r\n{headers}content-length: {length}\r\nconnection: close\r\n\r\n{body}"
    )
}

/// Gives each request the next of `answers`, an empty one by closing the connection, and refuses
/// every connection after the last.
#[expect(
    clippy::disallowed_methods,
    reason = "a unit test serves its stub of the management API on a free loopback port"
)]
pub(crate) fn serving(answers: Vec<String>) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let token_file = std::env::temp_dir().join(format!("route-token-{}", address.port()));
    std::fs::write(&token_file, format!("{TOKEN}\n")).unwrap();
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for answer in answers {
            let (mut stream, _peer) = listener.accept().unwrap();
            // The test may have ended before the last request.
            let _sent = sender.send(request_of(&mut stream));
            let _written = stream.write_all(answer.as_bytes());
        }
    });
    Stub {
        url: format!("http://{address}"),
        token_file,
        requests,
    }
}

/// Reads one request to the end of its body.
fn request_of(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    while !request.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut request).unwrap(), 0, "{request}");
    }
    let length = request
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).unwrap();
    request.push_str(&String::from_utf8(body).unwrap());
    request
}
