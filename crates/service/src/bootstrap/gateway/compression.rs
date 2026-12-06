//! Compression of the responses of federated routes, once, at the edge (Story 8.8 of issue #27,
//! FR-30, NFR-20, ADR 0034).
//!
//! The router compresses nothing: the forwarder asks it for `Accept-Encoding: identity` on every
//! federated request (see the upstream adapter). The gateway then compresses a federated response
//! of at least `GATEWAY_COMPRESSION_MIN_BYTES` with the coding that [`negotiate`] picks from the
//! client's `Accept-Encoding` among zstd, br and gzip, through the compression of `tower-http`,
//! which adds `Content-Encoding` and `Vary: Accept-Encoding`, drops `Content-Length` and encodes
//! the body as it streams. A response that already carries `Content-Encoding`, a range, an event
//! stream, a smaller response and a request without an acceptable coding are relayed unchanged,
//! and so is every response of a route not flagged `federated`.
//!
//! The coding is negotiated here rather than by `tower-http`, which answers 406 when the client
//! accepts no coding at all: a federated request is never refused for its `Accept-Encoding`, and
//! the one coding chosen is the only one `tower-http` is offered.

use std::convert::Infallible;
use std::future::ready;

use axum::body::Body;
use axum::http::header::ACCEPT_ENCODING;
use axum::http::{HeaderMap, HeaderValue, Request};
use axum::response::Response;
use tower::{Layer as _, ServiceExt as _, service_fn};
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{NotForContentType, Predicate as _, SizeAbove};

use super::docs::encoding::entry;

/// The smallest federated response compressed when `GATEWAY_COMPRESSION_MIN_BYTES` is not set.
pub const DEFAULT_MIN_BYTES: u64 = 1_024;

/// A content coding the gateway compresses federated responses with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    /// zstd, preferred on a tie.
    Zstd,
    /// br (Brotli).
    Br,
    /// gzip, the last on a tie.
    Gzip,
}

impl Coding {
    /// The token of the coding in `Accept-Encoding` and `Content-Encoding`.
    const fn token(self) -> &'static str {
        match self {
            Self::Zstd => "zstd",
            Self::Br => "br",
            Self::Gzip => "gzip",
        }
    }
}

/// The q-values, in thousandths, that an `Accept-Encoding` gives the codings of the gateway,
/// identity and the wildcard; the first entry of a coding counts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Weights {
    zstd: Option<u16>,
    br: Option<u16>,
    gzip: Option<u16>,
    identity: Option<u16>,
    any: Option<u16>,
}

impl Weights {
    /// The weights of every `Accept-Encoding` field of `headers`.
    fn of(headers: &HeaderMap) -> Self {
        headers
            .get_all(ACCEPT_ENCODING)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .filter_map(entry)
            .fold(Self::default(), Self::with)
    }

    /// The weights with the entry `coding` of weight `q`, unless the coding has one already.
    fn with(mut self, (coding, q): (String, u16)) -> Self {
        let slot = match coding.as_str() {
            "zstd" => &mut self.zstd,
            "br" => &mut self.br,
            "gzip" | "x-gzip" => &mut self.gzip,
            "identity" => &mut self.identity,
            "*" => &mut self.any,
            _ => return self,
        };
        slot.get_or_insert(q);
        self
    }

    /// The candidates with their weights, in the order that wins a tie: a coding the field does
    /// not name takes the weight of the wildcard, and identity (`None`) takes only its own, so it
    /// wins only when the client names it above every coding.
    fn candidates(self) -> [(Option<Coding>, u16); 4] {
        let wildcard = self.any.unwrap_or(0);
        [
            (Some(Coding::Zstd), self.zstd.unwrap_or(wildcard)),
            (Some(Coding::Br), self.br.unwrap_or(wildcard)),
            (Some(Coding::Gzip), self.gzip.unwrap_or(wildcard)),
            (None, self.identity.unwrap_or(0)),
        ]
    }
}

/// The coding a federated response to a request with `headers` is compressed with.
///
/// It is the coding with the highest q-value above zero, zstd before br before gzip on a tie;
/// none when the request names no acceptable coding, only unsupported ones, or identity above
/// every coding.
#[must_use]
pub fn negotiate(headers: &HeaderMap) -> Option<Coding> {
    Weights::of(headers)
        .candidates()
        .into_iter()
        .filter(|(_coding, weight)| *weight > 0)
        .fold(
            None,
            |best: Option<(Option<Coding>, u16)>, (coding, weight)| {
                best.filter(|(_best, top)| *top >= weight)
                    .or(Some((coding, weight)))
            },
        )
        .and_then(|(coding, _weight)| coding)
}

/// The compression of federated responses: the smallest response it compresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeCompression {
    min_bytes: u64,
}

impl EdgeCompression {
    /// Compression from [`DEFAULT_MIN_BYTES`].
    pub const DEFAULT: Self = Self::new(DEFAULT_MIN_BYTES);

    /// Compression of the federated responses of at least `min_bytes`.
    #[must_use]
    pub const fn new(min_bytes: u64) -> Self {
        Self { min_bytes }
    }

    /// The coding of the response to a request with `headers`: none unless its route is
    /// `federated`.
    #[must_use]
    pub fn coding(federated: bool, headers: &HeaderMap) -> Option<Coding> {
        federated.then(|| negotiate(headers)).flatten()
    }

    /// `response` compressed with `coding` when there is one and the response qualifies, and
    /// `response` itself otherwise.
    pub async fn apply(self, coding: Option<Coding>, response: Response) -> Response {
        match coding {
            Some(coding) => self.compress(coding, response).await,
            None => response,
        }
    }

    /// `response` through the compression of `tower-http`, offered only `coding`: at least the
    /// threshold long (or of unknown length), not an event stream or gRPC, not encoded already.
    async fn compress(self, coding: Coding, response: Response) -> Response {
        let predicate = SizeAbove::new(self.min_bytes)
            .and(NotForContentType::SSE)
            .and(NotForContentType::GRPC);
        let mut held = Some(response);
        let relay = service_fn(move |_request: Request<()>| {
            ready(Ok::<_, Infallible>(held.take().unwrap_or_default()))
        });
        let service = CompressionLayer::new()
            .no_deflate()
            .compress_when(predicate)
            .layer(relay);
        let mut request = Request::new(());
        request
            .headers_mut()
            .insert(ACCEPT_ENCODING, HeaderValue::from_static(coding.token()));
        let Ok(compressed) = service.oneshot(request).await;
        compressed.map(Body::new)
    }
}

#[cfg(test)]
mod tests;
