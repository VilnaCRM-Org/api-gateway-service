use rstest::rstest;

use super::*;

/// Every dropped cause of `source`, at any depth.
fn dropped(source: &str) -> Vec<String> {
    walk(source.parse().unwrap(), &mut Names::default(), false)
}

fn walk(tokens: TokenStream, names: &mut Names, awaited: bool) -> Vec<String> {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let mut found = Vec::new();
    names.open();
    for (index, token) in tokens.iter().enumerate() {
        names.learn(&tokens, index);
        found.extend(dropped_at((&tokens, names), index, awaited));
        if let TokenTree::Group(group) = token {
            let inside = if group.delimiter() == Delimiter::Brace {
                matches_a_call(&tokens, index)
            } else {
                awaited
            };
            found.extend(walk(group.stream(), names, inside));
        }
    }
    names.close();
    found
}

#[rstest]
#[case::map_err("load().await.map_err(|_error| Gone)?", "map_err")]
#[case::anonymous("load().await.map_err(|_| Gone)?", "map_err")]
#[case::typed("load().await.map_err(|_: Error| Gone)?", "map_err")]
#[case::or_else("let x = load().await.or_else(|_gone| other());", "or_else")]
#[case::unwrap_or_else("load().await.unwrap_or_else(|_gone| 0)", "unwrap_or_else")]
#[case::map_or_else("load().await.map_or_else(|_gone| 0, id)", "map_or_else")]
#[case::ok("load().await.ok()", "ok")]
#[case::unwrap_or("load().await.unwrap_or(0)", "unwrap_or")]
#[case::unwrap_or_default("load().await.unwrap_or_default()", "unwrap_or_default")]
#[case::map_or("load().await.map_or(0, id)", "map_or")]
#[case::after_map("load().await.map(id).ok()", "ok")]
#[case::second_statement("let x = one(); load().await.ok()", "ok")]
#[case::files("std::fs::read(path).ok()", "ok")]
#[case::file("File::open(path).map_err(|_e| Gone)", "map_err")]
#[case::options("OpenOptions::new().open(path).ok()", "ok")]
#[case::socket("TcpStream::connect(at).ok()", "ok")]
#[case::arm("match load().await { Ok(x) => x, Err(_gone) => 0 }", "Err")]
#[case::nested_arm("match load().await { Ok(Err(_)) => 0, x => x }", "Err")]
#[case::if_let("if let Err(_gone) = load().await { x() }", "Err")]
#[case::let_else("let Err(_) = load().await else { x() };", "Err")]
#[case::ok_or_else("let Ok(x) = load().await else { return };", "Ok")]
#[case::if_ok("if let Ok(x) = load().await { use(x) }", "Ok")]
#[case::any_arm("match load().await { Ok(x) => x, _ => 0 }", "_")]
#[case::ignored("let _result = load().await;", "_result")]
#[case::anonymous_let("let _ = load().await;", "_")]
#[case::drop("drop(load().await)", "drop")]
#[case::is_err("if load().await.is_err() { x() }", "is_err")]
#[case::is_ok("load().await.is_ok()", "is_ok")]
#[case::later("let r = load().await; r.ok()", "ok")]
#[case::later_file("let r = File::open(path); r.map(id).ok()", "ok")]
#[case::mutable("let mut r = load().await; r.ok()", "ok")]
#[case::shadowed("let r = load().await; let r = r.ok();", "ok")]
#[case::later_map_err("let r = load().await; r.map_err(|_e| Gone)?", "map_err")]
#[case::inner_block("let r = load().await; { r.ok() }", "ok")]
#[case::deep("fn a() { if b { load().await.ok() } }", "ok")]
fn a_dropped_cause_is_found(#[case] source: &str, #[case] by: &str) {
    assert_eq!(dropped(source), [by]);
}

#[rstest]
#[case::used("load().await.map_err(|error| wrap(error))?")]
#[case::function("load().await.map_err(wrap)?")]
#[case::elapsed("timeout(load()).await.map_err(|_elapsed| Late)?")]
#[case::no_call("text.parse().map_err(|_error| Bad)")]
#[case::parse_after_the_call("load().await?.parse().map_err(|_error| Bad)")]
#[case::other_statement("load().await?; text.parse().ok()")]
#[case::other_argument("both(load().await, text.parse().ok())")]
#[case::other_operand("a.await == text.parse().ok()")]
#[case::closure("list.map(|text| text.parse().ok())")]
#[case::returned("load.await; return text.parse().ok()")]
#[case::logged_before("load().await.map_err(log).ok()")]
#[case::loop_source("for x in list.first().ok()")]
#[case::ok_arm("match load().await { Ok(_x) => 0, Err(error) => wrap(error) }")]
#[case::arm_of_no_call("match text.parse() { Ok(x) => x, Err(_bad) => 0 }")]
#[case::inner_block("match load().await { Ok(x) => { match x { Err(_y) => 1 } } Err(e) => e }")]
#[case::earlier_match("match a.await { x => x }; if b { Err(_c) }")]
#[case::if_let_of_no_call("if let Err(_bad) = text.parse() { load().await }")]
#[case::ok_of_no_call("let Ok(x) = text.parse() else { return }; load().await")]
#[case::ok_of_a_call_that_cannot_fail("let Ok(x) = load().await; { x }")]
#[case::ok_compared("Ok(1) == load().await")]
#[case::two_names("match load().await { Err((_a, b)) => b }")]
#[case::name("ok.await")]
#[case::any_arm_of_no_call("match text.parse() { Ok(x) => x, _ => 0 }")]
#[case::named_let("let result = load().await;")]
#[case::checked_let("let _guard = load().await?;")]
#[case::elapsed_let("let _elapsed = timeout(load()).await;")]
#[case::let_of_no_call("let _guard = lock(&mutex);")]
#[case::dropped_value("drop(guard)")]
#[case::dropped_answer("drop(load().await?)")]
#[case::method("list.drop(load().await)")]
#[case::later_value("let r = load().await?; r.ok()")]
#[case::later_field("let r = load().await.rows; r.ok()")]
#[case::later_member("let r = load().await; list.r.ok()")]
#[case::later_check("let r = load().await; let r = r?; r.ok()")]
#[case::later_other("let r = load().await; let r = parse(text); r.ok()")]
#[case::other_name("let r = load().await; let s = s.trim(); s.ok()")]
#[case::other_block("{ let r = load().await; } r.ok()")]
#[case::later_look("let r = load().await; if r.is_err() { stop() } r")]
#[case::later_handled("let r = load().await; match r { Ok(x) => x, Err(error) => wrap(error) }")]
fn a_kept_cause_is_no_finding(#[case] source: &str) {
    assert_eq!(dropped(source), Vec::<String>::new());
}

#[test]
fn nothing_is_dropped_after_the_last_token() {
    assert_eq!(dropped_at((&[], &Names::default()), 1, true), None);
    assert!(!matches_a_call(&[], 1));
}
