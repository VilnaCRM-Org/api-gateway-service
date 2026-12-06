//! The encodings of the merged `OpenAPI` document (ADR 0033, Story 2.8 of issue #27, FR-27).
//!
//! The prebuild stores every document with its gzip and br encodings, built once per document by
//! [`gzip`] and [`br`] off the request path; a request never compresses. A request receives the
//! representation that [`negotiate`] picks from its `Accept-Encoding`: the stored coding with the
//! highest q-value above zero, br before gzip before identity on a tie, and identity when the
//! request names no stored coding it accepts.

use std::io::Write as _;

use axum::http::HeaderMap;
use axum::http::header::ACCEPT_ENCODING;
use brotli::enc::BrotliEncoderParams;
use flate2::Compression;
use flate2::write::GzEncoder;

/// The br quality of the stored encoding: close to the smallest output at a fraction of the time of
/// the highest quality, so that a document near the size cap is still built within seconds.
const BR_QUALITY: i32 = 9;

/// The br window, as the base-2 logarithm of its size: 4 MiB.
const BR_WINDOW: i32 = 22;

/// The q-value of a coding that names none, in thousandths.
const FULL: u16 = 1000;

/// A representation of the document, by its content coding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// The document as built, without a `Content-Encoding`.
    Identity,
    /// The gzip encoding.
    Gzip,
    /// The br (Brotli) encoding.
    Br,
}

impl Encoding {
    /// The value of the `Content-Encoding` of the representation; none for identity.
    #[must_use]
    pub const fn content_encoding(self) -> Option<&'static str> {
        match self {
            Self::Identity => None,
            Self::Gzip => Some("gzip"),
            Self::Br => Some("br"),
        }
    }
}

/// The q-values, in thousandths, that an `Accept-Encoding` gives the codings the gateway stores and
/// the wildcard; the first entry of a coding counts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Weights {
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
            "br" => &mut self.br,
            "gzip" | "x-gzip" => &mut self.gzip,
            "identity" => &mut self.identity,
            "*" => &mut self.any,
            _ => return self,
        };
        slot.get_or_insert(q);
        self
    }

    /// The stored encodings with their weights, in the order that wins a tie. A stored coding the
    /// field does not name takes the weight of the wildcard; identity, which is always acceptable,
    /// takes only its own, so that it is the fallback when it is not named.
    fn candidates(self) -> [(Encoding, u16); 3] {
        let wildcard = self.any.unwrap_or(0);
        [
            (Encoding::Br, self.br.unwrap_or(wildcard)),
            (Encoding::Gzip, self.gzip.unwrap_or(wildcard)),
            (Encoding::Identity, self.identity.unwrap_or(0)),
        ]
    }
}

/// The coding of the `Accept-Encoding` entry `text`, in lower case, with its q-value in thousandths;
/// none for an empty entry or one whose q-value is not a valid `qvalue`.
pub(crate) fn entry(text: &str) -> Option<(String, u16)> {
    let mut parts = text.split(';');
    let coding = parts.next()?.trim().to_ascii_lowercase();
    if coding.is_empty() {
        return None;
    }
    let weight = parts
        .filter_map(|parameter| parameter.split_once('='))
        .find(|(name, _value)| name.trim().eq_ignore_ascii_case("q"))
        .map_or(Some(FULL), |(_name, value)| qvalue(value.trim()))?;
    Some((coding, weight))
}

/// The `qvalue` `text` of RFC 9110 in thousandths: `0` to `1` with at most three decimals.
fn qvalue(text: &str) -> Option<u16> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if fraction.len() > 3 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let thousandths: u16 = format!("{fraction:0<3}").parse().ok()?;
    match whole {
        "0" => Some(thousandths),
        "1" if thousandths == 0 => Some(FULL),
        _ => None,
    }
}

/// The representation a request with `headers` receives.
///
/// It is the stored coding with the highest q-value above zero, br before gzip before identity on
/// a tie, and identity when none is acceptable: no `Accept-Encoding`, only unsupported codings, or
/// every stored coding refused with `q=0`.
#[must_use]
pub fn negotiate(headers: &HeaderMap) -> Encoding {
    Weights::of(headers)
        .candidates()
        .into_iter()
        .filter(|(_encoding, weight)| *weight > 0)
        .fold(None, |best: Option<(Encoding, u16)>, (encoding, weight)| {
            best.filter(|(_best, top)| *top >= weight)
                .or(Some((encoding, weight)))
        })
        .map_or(Encoding::Identity, |(encoding, _weight)| encoding)
}

/// The gzip encoding of `body`, at the best compression level.
#[must_use]
pub fn gzip(body: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(body).ok()?;
    encoder.finish().ok()
}

/// The br encoding of `body`, at quality 9 with a window of 22 (`BR_QUALITY`, `BR_WINDOW`).
#[must_use]
pub fn br(body: &[u8]) -> Option<Vec<u8>> {
    let params = BrotliEncoderParams {
        quality: BR_QUALITY,
        lgwin: BR_WINDOW,
        size_hint: body.len(),
        ..BrotliEncoderParams::default()
    };
    let mut encoded = Vec::new();
    brotli::BrotliCompress(&mut &*body, &mut encoded, &params).ok()?;
    Some(encoded)
}

#[cfg(test)]
mod tests;
