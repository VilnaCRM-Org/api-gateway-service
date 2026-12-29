use proc_macro2::TokenStream;
use rstest::rstest;

use super::*;

fn shown_by(source: &str) -> Vec<(usize, String)> {
    let source: TokenStream = source.parse().unwrap();
    shown_at(&source.into_iter().collect::<Vec<_>>())
}

#[rstest]
#[case::text("struct A { token: String }")]
#[case::public("pub(crate) struct A { pub token: &'static str, b: u8 }")]
#[case::optional("struct A { a: u8, token: Option<String> }")]
#[case::bytes("struct A { token: Vec<u8> }")]
#[case::generic("struct A<T> { token: Cow<'static, str>, b: T }")]
#[case::variant("enum A { B, C { token: String } }")]
fn a_readable_credential_is_found(#[case] item: &str) {
    let source = format!("#[derive(Clone, Debug)]\n{item}");

    assert_eq!(shown_by(&source), [(2, "token".to_owned())]);
}

#[rstest]
#[case::wrapped("#[derive(Debug)] struct A { token: Sensitive<String> }")]
#[case::wrapped_inside("#[derive(Debug)] struct A { token: Option<Sensitive<String>> }")]
#[case::own_type("#[derive(Debug)] struct A { token: TokenKind, name: String }")]
#[case::next_field("#[derive(Debug)] struct A { token: bool, name: String }")]
#[case::account("#[derive(Debug)] struct A { sasl_username: String }")]
#[case::no_debug("#[derive(Clone)] struct A { token: String }")]
#[case::other_attribute("#[doc(Debug)] struct A { token: String }")]
#[case::no_attribute("# struct A { token: String }")]
#[case::no_sign("a [derive(Debug)] struct A { token: String }")]
#[case::unit("#[derive(Debug)] struct A; struct B { token: String }")]
#[case::path("#[derive(Debug)] enum A { B = { token::<String>() } }")]
#[case::attribute("#[derive(Debug)] struct A { #[b(token: String)] name: u8 }")]
#[case::last_word("#[derive(Debug)] enum A { token }")]
fn what_shows_no_credential_is_left_alone(#[case] source: &str) {
    assert_eq!(shown_by(source), []);
}
