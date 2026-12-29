use proc_macro2::TokenStream;
use rstest::rstest;

use super::*;

/// The outputs that one block of statements writes to.
fn written(source: &str) -> Vec<String> {
    let source: TokenStream = source.parse().unwrap();
    let tokens: Vec<_> = source.into_iter().collect();
    let mut names = Names::default();
    names.open();
    let mut found = Vec::new();
    for index in 0..=tokens.len() {
        names.learn(&tokens, index);
        found.extend(written_at(&tokens, &names, index).map(|(_, subject)| subject));
    }
    found
}

#[rstest]
#[case::call("std::io::stdout().write_all(text)?;", "stdout")]
#[case::error_output("stderr().write_all(text)?;", "stderr")]
#[case::locked("io::stdout().lock().write_all(text)?;", "stdout")]
#[case::first("stdout().flush()", "stdout")]
#[case::name("let mut out = io::stdout(); out.write_all(text)?;", "out")]
#[case::locked_name("let out = io::stdout().lock(); out.flush()", "out")]
#[case::macro_call("writeln!(io::stderr(), \"{text}\")", "writeln")]
#[case::macro_name("let mut out = io::stdout(); write!(&mut out, \"{text}\")", "write")]
fn a_direct_write_is_found(#[case] source: &str, #[case] by: &str) {
    assert_eq!(written(source), [by]);
}

#[rstest]
#[case::handed_on("init(level, std::io::stdout());")]
#[case::function("init(level, std::io::stdout)")]
#[case::handed_on_by_name("let mut out = std::io::stdout(); run(command, &mut out)")]
#[case::locked_and_handed_on("report(&mut io::stdout().lock(), &tokens)")]
#[case::other_method("child.stdout().read(text)")]
#[case::member("let out = stdout(); report.out.push(1);")]
#[case::setting("Command::new(a).stdout(Stdio::null()).spawn()")]
#[case::index("stdout[0].write()")]
#[case::other_writer("writeln!(text, \"{}\", stdout)")]
#[case::argument_of_the_text("writeln!(text, \"{}\", stdout())")]
#[case::other_macro("format!(\"{}\", stdout())")]
#[case::other_macro_with_it_first("note!(stdout(), 1)")]
#[case::no_macro("write = (stdout())")]
#[case::other_name("file.write_all(text)")]
#[case::other_lock("let guard = mutex.lock(); guard.push(1)")]
fn any_other_use_is_no_finding(#[case] source: &str) {
    assert_eq!(written(source), Vec::<String>::new());
}

#[test]
fn nothing_is_written_after_the_last_token() {
    assert_eq!(written_at(&[], &Names::default(), 1), None);
}
