use async_graphql::futures_util::stream;
use axum::body::Body;
use axum::http::header::{ALLOW, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use rstest::rstest;

use iam_domain::PolicyVersion;
use test_support::gateway_snapshot::GatewaySnapshot;

use super::*;

fn headers(content_type: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(value) = content_type {
        headers.insert(CONTENT_TYPE, HeaderValue::from_str(value).unwrap());
    }
    headers
}

/// The operations of `body` on a per-service GraphQL route.
fn decode_inline(body: &[u8]) -> Result<Vec<GraphQlOperation>, Refusal> {
    decode(Bytes::copy_from_slice(body), Documents::Inline).map(|decoded| decoded.operations)
}

fn rejected(body: &str) -> Refusal {
    decode_inline(body.as_bytes()).unwrap_err()
}

#[test]
fn a_single_operation_is_read_with_its_name() {
    let operations =
        decode_inline(br#"{"query":"query A { a }","operationName":"A","variables":{"x":1}}"#)
            .unwrap();

    assert_eq!(
        operations,
        vec![GraphQlOperation {
            document: "query A { a }".to_owned(),
            operation_name: Some("A".to_owned()),
        }]
    );
}

#[test]
fn null_members_are_the_same_as_absent_ones() {
    let operations = decode_inline(
        br#"{"query":"{ a }","operationName":null,"variables":null,"extensions":null}"#,
    )
    .unwrap();

    assert_eq!(operations[0].operation_name, None);
}

#[test]
fn a_batch_is_read_in_order() {
    let operations = decode_inline(br#"  [{"query":"{ a }"},{"query":"{ b }"}]"#).unwrap();

    assert_eq!(
        operations
            .iter()
            .map(|operation| operation.document.as_str())
            .collect::<Vec<_>>(),
        ["{ a }", "{ b }"]
    );
}

#[test]
fn a_batch_of_ten_is_accepted_and_one_of_eleven_is_refused() {
    let batch = |count: usize| format!("[{}]", vec![r#"{"query":"{ a }"}"#; count].join(","));

    assert_eq!(decode_inline(batch(10).as_bytes()).unwrap().len(), 10);
    assert!(matches!(rejected(&batch(11)), Refusal::BadRequest(_)));
    assert!(matches!(rejected("[]"), Refusal::BadRequest(_)));
}

#[rstest]
#[case::duplicate_query(r#"{"query":"{ a }","query":"{ b }"}"#)]
#[case::duplicate_in_a_batch(r#"[{"query":"{ a }","operationName":"x","operationName":"y"}]"#)]
#[case::persisted_query_only(
    r#"{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ab"}}}"#
)]
#[case::persisted_query_beside_a_document(
    r#"{"query":"{ a }","extensions":{"persistedQuery":{"version":1}}}"#
)]
#[case::document_id(r#"{"documentId":"abc"}"#)]
#[case::query_id(r#"{"query":"{ a }","queryId":"abc"}"#)]
#[case::id(r#"{"query":"{ a }","id":"abc"}"#)]
#[case::empty_query(r#"{"query":""}"#)]
#[case::missing_query(r#"{"operationName":"A"}"#)]
#[case::numeric_query(r#"{"query":1}"#)]
#[case::unknown_member(r#"{"query":"{ a }","debug":true}"#)]
#[case::a_member_of_another_case(r#"{"Query":"{ a }"}"#)]
#[case::name_that_is_not_text(r#"{"query":"{ a }","operationName":1}"#)]
#[case::variables_that_are_a_list(r#"{"query":"{ a }","variables":[1]}"#)]
#[case::extensions_that_are_text(r#"{"query":"{ a }","extensions":"x"}"#)]
#[case::an_element_that_is_not_an_object("[1]")]
#[case::not_json("query { a }")]
#[case::empty("")]
fn a_body_that_is_not_an_accepted_graphql_request_is_a_bad_request(#[case] body: &str) {
    assert!(matches!(rejected(body), Refusal::BadRequest(_)), "{body}");
}

#[rstest]
#[case("application/json")]
#[case("Application/JSON")]
#[case("application/json; charset=utf-8")]
#[case("  application/json ;charset=utf-8")]
fn a_json_body_is_accepted(#[case] declared: &str) {
    assert_eq!(content_type(&headers(Some(declared))), Ok(()));
}

#[rstest]
#[case(Some("multipart/form-data; boundary=x"))]
#[case(Some("text/plain"))]
#[case(Some("application/graphql"))]
#[case(Some("application/jsonp"))]
#[case(Some(""))]
#[case(None)]
fn any_other_body_type_is_unsupported(#[case] declared: Option<&str>) {
    assert_eq!(
        content_type(&headers(declared)),
        Err(Refusal::UnsupportedMediaType)
    );
}

const TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn a_body_is_read_up_to_the_limit_and_refused_above_it() {
    let at_limit = buffer(Body::from(vec![b'a'; 64]), 64, TIMEOUT).await;
    let above = buffer(Body::from(vec![b'a'; 65]), 64, TIMEOUT).await;

    assert_eq!(at_limit.unwrap().len(), 64);
    assert_eq!(above, Err(Refusal::PayloadTooLarge));
}

#[tokio::test]
async fn a_large_body_is_read_when_the_limit_of_the_route_is_large() {
    let body = Body::from(vec![b'a'; 5 * 1024 * 1024]);

    let bytes = buffer(body, 6 * 1024 * 1024, TIMEOUT).await.unwrap();

    assert_eq!(bytes.len(), 5 * 1024 * 1024);
}

#[tokio::test]
async fn a_body_that_fails_while_it_is_read_is_a_bad_request() {
    let failing = Body::from_stream(stream::iter([Err::<Bytes, std::io::Error>(
        std::io::Error::other("reset"),
    )]));

    assert!(matches!(
        buffer(failing, 64, TIMEOUT).await,
        Err(Refusal::BadRequest(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_body_that_never_ends_fails_with_the_response_timeout_of_the_forwarder() {
    let trickle = Body::from_stream(stream::pending::<Result<Bytes, std::io::Error>>());

    let read = buffer(trickle, 64, TIMEOUT).await;

    assert_eq!(read, Err(Refusal::Failed(ForwardError::ResponseTimeout)));
}

async fn answer(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let document: Value = serde_json::from_slice(&body).unwrap();
    (status, document["type"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn the_answers_of_a_graphql_route_are_problems() {
    assert_eq!(
        answer(bad_request("no")).await,
        (
            StatusCode::BAD_REQUEST,
            TYPE_MALFORMED_GRAPHQL_REQUEST.to_owned()
        )
    );
    assert_eq!(
        answer(unsupported_media_type()).await.0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        answer(payload_too_large()).await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[test]
fn a_method_that_is_not_post_is_told_to_use_post() {
    let response = method_not_allowed();

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers().get(ALLOW).unwrap(), "POST");
}

#[test]
fn more_than_one_content_type_is_unsupported() {
    let mut twice = headers(Some("application/json"));
    twice.append(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    assert_eq!(content_type(&twice), Err(Refusal::UnsupportedMediaType));
    let mut same = headers(Some("application/json"));
    same.append(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    assert_eq!(content_type(&same), Err(Refusal::UnsupportedMediaType));
}

#[rstest]
#[case::a_batch(2)]
#[case::an_empty_array(0)]
fn a_batch_on_a_streaming_route_is_refused_before_any_stream_opens(#[case] operations: usize) {
    let refused = one_operation_per_stream(true, operations);

    assert!(matches!(refused, Err(Refusal::BadRequest(_))));
}

#[rstest]
#[case::streaming_single(true, 1)]
#[case::plain_single(false, 1)]
#[case::plain_batch(false, 3)]
fn a_single_operation_or_a_batch_that_opens_no_stream_is_accepted(
    #[case] streaming: bool,
    #[case] operations: usize,
) {
    assert_eq!(one_operation_per_stream(streaming, operations), Ok(()));
}

// Persisted queries on federated routes (Story 7.5 of issue #27)

/// A registered document and its sha256.
const REGISTERED: &str = "query Projects { projects { name } }";
const REGISTERED_HASH: &str = "59102eaaabd68ac650c95aa5ea7a1d23368a4ab12b5322d91737742133c11f9e";

/// A snapshot in which `REGISTERED` is registered under `REGISTERED_HASH`.
fn registry() -> GatewaySnapshot {
    GatewaySnapshot::at(PolicyVersion::new(1).unwrap())
        .with_trusted_document(DocumentHash::new(REGISTERED_HASH).unwrap(), REGISTERED)
}

fn persisted(hash: &str) -> String {
    format!(r#"{{"extensions":{{"persistedQuery":{{"version":1,"sha256Hash":"{hash}"}}}}}}"#)
}

/// The operations and the forwarded body of `body` on a federated route, trusted-only when
/// `required`.
fn decode_federated(body: &str, required: bool) -> Result<(Vec<GraphQlOperation>, Value), Refusal> {
    let snapshot = registry();
    let documents = Documents::Trusted {
        snapshot: &snapshot,
        required,
    };
    decode(Bytes::from(body.to_owned()), documents).map(|decoded| {
        (
            decoded.operations,
            serde_json::from_slice(&decoded.body).unwrap(),
        )
    })
}

#[test]
fn a_registered_hash_is_read_as_its_document_and_forwarded_without_the_extension() {
    let body = format!(
        r#"{{"operationName":"Projects","variables":{{"x":1}},"extensions":{{"persistedQuery":{{"version":1,"sha256Hash":"{REGISTERED_HASH}"}},"tracing":true}}}}"#
    );

    let (operations, forwarded) = decode_federated(&body, false).unwrap();

    assert_eq!(
        operations,
        vec![GraphQlOperation {
            document: REGISTERED.to_owned(),
            operation_name: Some("Projects".to_owned()),
        }]
    );
    assert_eq!(
        forwarded,
        serde_json::json!({
            "operationName": "Projects",
            "variables": {"x": 1},
            "extensions": {"tracing": true},
            "query": REGISTERED,
        })
    );
}

#[test]
fn an_extension_that_only_names_the_persisted_query_is_dropped_whole() {
    let (_operations, forwarded) = decode_federated(&persisted(REGISTERED_HASH), true).unwrap();

    assert_eq!(forwarded, serde_json::json!({ "query": REGISTERED }));
}

#[test]
fn a_hash_beside_the_same_document_is_accepted() {
    let body = format!(
        r#"{{"query":"{REGISTERED}","extensions":{{"persistedQuery":{{"version":1,"sha256Hash":"{REGISTERED_HASH}"}}}}}}"#
    );

    let (operations, forwarded) = decode_federated(&body, true).unwrap();

    assert_eq!(operations[0].document, REGISTERED);
    assert_eq!(forwarded, serde_json::json!({ "query": REGISTERED }));
}

#[test]
fn a_hash_beside_another_document_is_a_malformed_request() {
    let body = format!(
        r#"{{"query":"{{ projects {{ id }} }}","extensions":{{"persistedQuery":{{"version":1,"sha256Hash":"{REGISTERED_HASH}"}}}}}}"#
    );

    assert!(matches!(
        decode_federated(&body, false),
        Err(Refusal::BadRequest(_))
    ));
}

#[rstest]
#[case::unregistered("0000000000000000000000000000000000000000000000000000000000000000")]
#[case::upper_case("59102EAAABD68AC650C95AA5EA7A1D23368A4AB12B5322D91737742133C11F9E")]
#[case::short("ab")]
fn an_unknown_hash_is_persisted_query_not_found(#[case] hash: &str) {
    assert_eq!(
        decode_federated(&persisted(hash), false).unwrap_err(),
        Refusal::PersistedQueryNotFound
    );
}

#[test]
fn a_batch_resolves_each_hash_and_keeps_inline_documents() {
    let body = format!(r#"[{},{{"query":"{{ a }}"}}]"#, persisted(REGISTERED_HASH));

    let (operations, forwarded) = decode_federated(&body, false).unwrap();

    assert_eq!(
        operations
            .iter()
            .map(|operation| operation.document.as_str())
            .collect::<Vec<_>>(),
        [REGISTERED, "{ a }"]
    );
    assert_eq!(
        forwarded,
        serde_json::json!([{ "query": REGISTERED }, { "query": "{ a }" }])
    );
}

#[rstest]
#[case::without_extensions(r#"{ "query" : "{ a }" }"#)]
#[case::with_other_extensions(r#"{ "query" : "{ a }", "extensions": {"tracing": true} }"#)]
fn an_inline_document_on_a_federated_route_is_forwarded_as_sent(#[case] body: &'static str) {
    let snapshot = registry();
    let documents = Documents::Trusted {
        snapshot: &snapshot,
        required: false,
    };

    let Decoded {
        operations,
        body: forwarded,
        ..
    } = decode(Bytes::from_static(body.as_bytes()), documents).unwrap();

    assert_eq!(operations[0].document, "{ a }");
    assert_eq!(&forwarded[..], body.as_bytes());
}

#[rstest]
#[case::single(r#"{"query":"{ a }"}"#)]
#[case::in_a_batch(&format!(r#"[{},{{"query":"{{ a }}"}}]"#, persisted(REGISTERED_HASH)))]
fn an_inline_document_on_a_trusted_only_route_is_refused_403(#[case] body: &str) {
    assert_eq!(
        decode_federated(body, true).unwrap_err(),
        Refusal::TrustedDocumentRequired
    );
}

#[rstest]
#[case::no_document(r#"{"operationName":"A"}"#)]
#[case::empty_query(r#"{"query":""}"#)]
#[case::extensions_that_are_text(r#"{"query":"{ a }","extensions":"x"}"#)]
#[case::persisted_query_that_is_text(r#"{"extensions":{"persistedQuery":"x"}}"#)]
#[case::version_two(
    r#"{"extensions":{"persistedQuery":{"version":2,"sha256Hash":"59102eaaabd68ac650c95aa5ea7a1d23368a4ab12b5322d91737742133c11f9e"}}}"#
)]
#[case::no_version(
    r#"{"extensions":{"persistedQuery":{"sha256Hash":"59102eaaabd68ac650c95aa5ea7a1d23368a4ab12b5322d91737742133c11f9e"}}}"#
)]
#[case::no_hash(r#"{"extensions":{"persistedQuery":{"version":1}}}"#)]
#[case::numeric_hash(r#"{"extensions":{"persistedQuery":{"version":1,"sha256Hash":1}}}"#)]
#[case::unknown_member(r#"{"query":"{ a }","debug":true}"#)]
#[case::document_id(r#"{"documentId":"abc"}"#)]
#[case::name_that_is_not_text(
    r#"{"operationName":1,"extensions":{"persistedQuery":{"version":1,"sha256Hash":"59102eaaabd68ac650c95aa5ea7a1d23368a4ab12b5322d91737742133c11f9e"}}}"#
)]
#[case::variables_that_are_a_list(
    r#"{"variables":[1],"extensions":{"persistedQuery":{"version":1,"sha256Hash":"59102eaaabd68ac650c95aa5ea7a1d23368a4ab12b5322d91737742133c11f9e"}}}"#
)]
#[case::null_query_beside_a_hash(
    r#"{"query":null,"extensions":{"persistedQuery":{"version":1,"sha256Hash":"59102eaaabd68ac650c95aa5ea7a1d23368a4ab12b5322d91737742133c11f9e"}}}"#
)]
fn a_malformed_envelope_on_a_federated_route_is_a_bad_request(#[case] body: &str) {
    for required in [false, true] {
        assert!(
            matches!(
                decode_federated(body, required),
                Err(Refusal::BadRequest(_))
            ),
            "{body} {required}"
        );
    }
}

#[tokio::test]
async fn the_answers_of_a_persisted_query_are_problems() {
    assert_eq!(
        answer(persisted_query_not_found()).await,
        (
            StatusCode::BAD_REQUEST,
            TYPE_PERSISTED_QUERY_NOT_FOUND.to_owned()
        )
    );
    assert_eq!(
        answer(trusted_document_required()).await,
        (
            StatusCode::FORBIDDEN,
            TYPE_TRUSTED_DOCUMENT_REQUIRED.to_owned()
        )
    );
}

#[test]
fn a_socket_payload_keeps_refusing_a_persisted_query() {
    assert_eq!(
        decode_operation(&persisted(REGISTERED_HASH)),
        Err("Persisted queries are not accepted.")
    );
}

#[rstest]
#[case::object(r#"{"query":"{ a }"}"#, false)]
#[case::array_of_one(r#" [{"query":"{ a }"}]"#, true)]
#[case::array_of_two(r#"[{"query":"{ a }"},{"query":"{ b }"}]"#, true)]
fn a_json_array_is_a_batch_however_many_operations_it_holds(
    #[case] body: &str,
    #[case] batch: bool,
) {
    let decoded = decode(Bytes::copy_from_slice(body.as_bytes()), Documents::Inline).unwrap();

    assert_eq!(decoded.batch, batch);
}

/// The `variables` member that [`decode`] keeps for the bypass.
fn decoded_variables(body: &str) -> Option<Value> {
    decode(Bytes::from(body.to_owned()), Documents::Inline)
        .unwrap()
        .variables
}

#[rstest]
#[case::one_object(r#"{"query":"query($n: Int) { a(n: $n) }","variables":{"n":1}}"#, Some(serde_json::json!({"n": 1})))]
#[case::one_object_without_variables(r#"{"query":"{ a }"}"#, None)]
#[case::a_batch_of_one(
    r#"[{"query":"query($n: Int) { a(n: $n) }","variables":{"n":1}}]"#,
    None
)]
#[case::a_batch_of_two(
    r#"[{"query":"query($n: Int) { a(n: $n) }","variables":{"n":1}},{"query":"{ b }"}]"#,
    None
)]
fn only_the_variables_of_a_body_of_one_object_are_kept_for_the_bypass(
    #[case] body: &str,
    #[case] expected: Option<Value>,
) {
    assert_eq!(decoded_variables(body), expected);
}
