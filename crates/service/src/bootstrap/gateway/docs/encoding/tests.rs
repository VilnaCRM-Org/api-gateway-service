use std::io::Read as _;

use axum::http::header::ACCEPT_ENCODING;
use axum::http::{HeaderMap, HeaderValue};
use brotli::enc::BrotliEncoderParams;
use flate2::read::GzDecoder;

use super::{BR_QUALITY, Encoding, br, entry, gzip, negotiate, qvalue};

fn accepting(values: &[&str]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for value in values {
        headers.append(ACCEPT_ENCODING, HeaderValue::from_str(value).unwrap());
    }
    headers
}

fn chosen(value: &str) -> Encoding {
    negotiate(&accepting(&[value]))
}

#[test]
fn br_is_preferred_to_gzip_on_a_tie() {
    assert_eq!(chosen("br, gzip"), Encoding::Br);
    assert_eq!(chosen("gzip, br"), Encoding::Br);
    assert_eq!(chosen("gzip, deflate, br, zstd"), Encoding::Br);
}

#[test]
fn the_highest_q_value_wins() {
    assert_eq!(chosen("br;q=0.5, gzip;q=0.8"), Encoding::Gzip);
    assert_eq!(chosen("gzip;q=1, br;q=0.999"), Encoding::Gzip);
    assert_eq!(
        chosen("br;q=0.2, gzip;q=0.1, identity;q=0.5"),
        Encoding::Identity
    );
    assert_eq!(chosen("identity, br"), Encoding::Br);
}

#[test]
fn q_zero_refuses_a_coding() {
    assert_eq!(chosen("gzip;q=1, br;q=0"), Encoding::Gzip);
    assert_eq!(chosen("br;q=0, gzip;q=0"), Encoding::Identity);
    assert_eq!(chosen("*;q=0"), Encoding::Identity);
}

#[test]
fn identity_is_the_fallback() {
    assert_eq!(negotiate(&HeaderMap::new()), Encoding::Identity);
    assert_eq!(chosen(""), Encoding::Identity);
    assert_eq!(chosen("deflate, zstd"), Encoding::Identity);
    assert_eq!(chosen("identity"), Encoding::Identity);
}

#[test]
fn the_wildcard_weighs_every_stored_coding_the_field_does_not_name() {
    assert_eq!(chosen("*"), Encoding::Br);
    assert_eq!(chosen("br;q=0, *"), Encoding::Gzip);
    assert_eq!(chosen("*;q=0.5, identity"), Encoding::Identity);
}

#[test]
fn codings_and_the_q_parameter_are_case_insensitive_and_x_gzip_is_gzip() {
    assert_eq!(chosen("GZIP;Q=1, Br;q=0"), Encoding::Gzip);
    assert_eq!(chosen("x-gzip"), Encoding::Gzip);
    assert_eq!(
        chosen(" gzip ; level=1 ; q=0.7 , br ; q=0.6"),
        Encoding::Gzip
    );
}

#[test]
fn the_first_entry_of_a_coding_counts() {
    assert_eq!(chosen("br;q=0, br, gzip"), Encoding::Gzip);
}

#[test]
fn every_accept_encoding_field_counts() {
    assert_eq!(negotiate(&accepting(&["gzip", "br"])), Encoding::Br);
    assert_eq!(negotiate(&accepting(&["br;q=0", "gzip"])), Encoding::Gzip);
}

#[test]
fn an_entry_with_an_invalid_q_value_is_ignored() {
    assert_eq!(chosen("br;q=2, gzip"), Encoding::Gzip);
    assert_eq!(chosen("br;q=abc"), Encoding::Identity);
    assert_eq!(entry(";q=1"), None);
    assert_eq!(entry("br;q"), Some(("br".to_owned(), 1000)));
}

#[test]
fn a_q_value_is_zero_to_one_with_at_most_three_decimals() {
    assert_eq!(qvalue("0"), Some(0));
    assert_eq!(qvalue("0."), Some(0));
    assert_eq!(qvalue("0.5"), Some(500));
    assert_eq!(qvalue("0.05"), Some(50));
    assert_eq!(qvalue("0.123"), Some(123));
    assert_eq!(qvalue("1"), Some(1000));
    assert_eq!(qvalue("1.000"), Some(1000));
    assert_eq!(qvalue("1.001"), None);
    assert_eq!(qvalue("0.1234"), None);
    assert_eq!(qvalue("0.+5"), None);
    assert_eq!(qvalue("2"), None);
    assert_eq!(qvalue(""), None);
}

#[test]
fn only_a_compressed_representation_has_a_content_encoding() {
    assert_eq!(Encoding::Identity.content_encoding(), None);
    assert_eq!(Encoding::Gzip.content_encoding(), Some("gzip"));
    assert_eq!(Encoding::Br.content_encoding(), Some("br"));
}

#[test]
fn the_stored_encodings_decode_to_the_body() {
    let body = br#"{"openapi":"3.1.0","paths":{}}"#.repeat(64);

    let gzipped = gzip(&body).unwrap();
    let mut decoded = Vec::new();
    GzDecoder::new(gzipped.as_slice())
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, body);
    assert!(gzipped.len() < body.len());

    let brotli = br(&body).unwrap();
    let mut decoded = Vec::new();
    brotli::Decompressor::new(brotli.as_slice(), 4096)
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, body);
    assert!(brotli.len() < body.len());
}

/// A document of `paths` operations whose text varies, so that the encoder choices show.
fn varied_document(paths: usize) -> Vec<u8> {
    let operations = (0..paths)
        .map(|index| {
            format!(
                r#""/v{index}/items/{{id}}/part{}":{{"get":{{"operationId":"op{}","summary":"Read part {index}"}}}}"#,
                index.wrapping_mul(7) % 13,
                index.wrapping_mul(index) % 977
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"openapi":"3.1.0","paths":{{{operations}}}}}"#).into_bytes()
}

fn brotli_with(body: &[u8], params: &BrotliEncoderParams) -> Vec<u8> {
    let mut encoded = Vec::new();
    brotli::BrotliCompress(&mut &*body, &mut encoded, params).unwrap();
    encoded
}

#[test]
fn the_br_encoding_is_made_with_quality_nine_a_window_of_22_and_the_size_of_the_body() {
    assert_eq!(BrotliEncoderParams::default().lgwin, 22);
    for paths in [3, 14_000] {
        let body = varied_document(paths);
        let reference = BrotliEncoderParams {
            quality: 9,
            lgwin: 22,
            size_hint: body.len(),
            ..BrotliEncoderParams::default()
        };

        assert_eq!(BR_QUALITY, 9);
        assert_eq!(br(&body).unwrap(), brotli_with(&body, &reference));
    }
}

#[test]
fn the_br_encoding_differs_from_the_default_quality() {
    let body = varied_document(400);
    let default_quality = BrotliEncoderParams {
        size_hint: body.len(),
        ..BrotliEncoderParams::default()
    };

    assert_ne!(br(&body).unwrap(), brotli_with(&body, &default_quality));
}

#[test]
fn the_br_encoding_of_a_large_body_depends_on_the_size_hint() {
    let body = varied_document(14_000);
    let hintless = BrotliEncoderParams {
        quality: 9,
        ..BrotliEncoderParams::default()
    };

    assert_ne!(br(&body).unwrap(), brotli_with(&body, &hintless));
}
