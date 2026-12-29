use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::time::Duration;

use iam_infrastructure::KubernetesSettings;
use rstest::rstest;

use super::{Patience, STARTING_POD, resolve};
use crate::cli::ServeArgs;
use crate::config::ConfigErrors;

const QUICK: Patience = Patience {
    total: Duration::from_secs(5),
    pause: Duration::from_millis(1),
    timeout: Duration::from_secs(2),
};

/// No time is left for a second request.
const ONCE: Patience = Patience {
    total: Duration::from_secs(1),
    pause: Duration::from_secs(2),
    ..QUICK
};

fn some<T: From<String>>(value: &str) -> Option<T> {
    Option::from(T::from(value.to_owned()))
}

fn args(list: &str) -> ServeArgs {
    let mut args = ServeArgs::default();
    args.secrets.kubernetes_secrets = some(list);
    args.secrets.kubernetes_secrets_namespace = some("keys");
    args
}

/// An API that answers its first requests with `answers`, one each, and then hangs up.
#[expect(
    clippy::disallowed_methods,
    reason = "a unit test serves its stub of the Kubernetes API on a free loopback port"
)]
fn api(answers: Vec<(&'static str, &'static str)>) -> KubernetesSettings {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (status, body) in answers {
            let (mut stream, _peer) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _read = stream.read(&mut request).unwrap();
            let length = body.len();
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    KubernetesSettings {
        api_base: format!("http://127.0.0.1:{port}"),
        token_file: None,
        ca_file: None,
        watch_timeout: Duration::from_secs(1),
    }
}

/// The one problem of `errors`.
fn problem(errors: &ConfigErrors) -> (&'static str, &str) {
    assert_eq!(errors.problems().len(), 1);
    let problem = &errors.problems()[0];
    (problem.variable, &problem.reason)
}

const FORBIDDEN: (&str, &str) = ("403 Forbidden", "");

#[test]
fn every_value_takes_the_place_of_its_setting() {
    // `one` and `two`.
    let api = api(vec![
        ("200 OK", r#"{"data":{"password":"b25l"}}"#),
        ("200 OK", r#"{"data":{"password":"dHdv"}}"#),
    ]);
    let mut args = args("DATABASE_PASSWORD=a/password,KAFKA_SASL_PASSWORD=b/password");

    resolve(&mut args, &api, QUICK).unwrap();

    assert_eq!(args.database.database_password, some("one"));
    assert_eq!(args.kafka.sasl_password, some("two"));
    assert_eq!(args.kafka.probe_sasl_password, None);
}

#[test]
fn a_value_that_cannot_be_read_yet_is_asked_for_again() {
    let api = api(vec![
        FORBIDDEN,
        FORBIDDEN,
        ("200 OK", r#"{"data":{"password":"b25l"}}"#),
    ]);
    let mut args = args("DATABASE_PASSWORD=a/password");

    resolve(&mut args, &api, QUICK).unwrap();

    assert_eq!(args.database.database_password, some("one"));
}

#[test]
fn a_value_that_stays_unreadable_is_a_problem_that_names_its_place() {
    let api = api(vec![FORBIDDEN]);
    let mut args = args("DATABASE_PASSWORD=a/password");

    let errors = resolve(&mut args, &api, ONCE).unwrap_err();

    assert_eq!(
        problem(&errors),
        (
            "KUBERNETES_SECRETS",
            "the key password of the Secret keys/a cannot be read: the Kubernetes API answered 403 Forbidden"
        )
    );
    assert_eq!(args.database.database_password, None);
}

#[rstest]
#[case::no_utf_8(r#"{"data":{"b":"/w=="}}"#)]
#[case::no_base64(r#"{"data":{"b":"s3cret!"}}"#)]
fn a_value_that_is_no_text_is_a_problem_that_does_not_show_it(#[case] body: &'static str) {
    let api = api(vec![("200 OK", body)]);

    let errors = resolve(&mut args("DATABASE_PASSWORD=a/b"), &api, QUICK).unwrap_err();

    assert_eq!(
        problem(&errors).1,
        "the key b of the Secret keys/a cannot be read: the value is no text"
    );
}

#[test]
fn an_api_that_does_not_answer_is_given_up() {
    #[expect(
        clippy::disallowed_methods,
        reason = "a unit test holds a loopback port that never answers"
    )]
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = api(Vec::new());
    settings.api_base = format!("http://{}", silent.local_addr().unwrap());
    let patience = Patience {
        total: Duration::from_secs(1),
        pause: Duration::from_millis(1),
        timeout: Duration::from_millis(50),
    };

    let errors = resolve(&mut args("DATABASE_PASSWORD=a/b"), &settings, patience).unwrap_err();

    assert!(
        problem(&errors)
            .1
            .ends_with("the Kubernetes API gave no value in time")
    );
    // Several requests came, and they ended although the API stays silent.
    silent.set_nonblocking(true).unwrap();
    assert!(silent.incoming().take_while(Result::is_ok).count() > 1);
}

#[test]
fn an_api_that_cannot_be_addressed_is_a_problem() {
    let mut settings = api(Vec::new());
    settings.api_base = "kubernetes".to_owned();

    let errors = resolve(&mut args("DATABASE_PASSWORD=a/b"), &settings, QUICK).unwrap_err();

    assert!(problem(&errors).1.contains("not an http or https URL"));
}

#[test]
fn without_a_list_the_api_is_not_asked_and_a_malformed_one_is_refused_first() {
    let unusable = KubernetesSettings {
        api_base: "kubernetes".to_owned(),
        ..api(Vec::new())
    };

    assert_eq!(resolve(&mut ServeArgs::default(), &unusable, QUICK), Ok(()));
    let errors = resolve(&mut args("x"), &unusable, QUICK).unwrap_err();
    assert!(problem(&errors).1.starts_with("must be a list"));
}

#[test]
fn all_values_share_the_time() {
    const FOUND: (&str, &str) = ("200 OK", r#"{"data":{"b":"b25l"}}"#);
    // The second try of the first value leaves no time for a second try of the other.
    let api = api(vec![FORBIDDEN, FOUND, FORBIDDEN, FOUND]);
    let patience = Patience {
        total: Duration::from_secs(2),
        pause: Duration::from_millis(1_200),
        ..QUICK
    };
    let mut args = args("DATABASE_PASSWORD=a/b,KAFKA_SASL_PASSWORD=c/b");

    let errors = resolve(&mut args, &api, patience).unwrap_err();

    assert!(problem(&errors).1.contains("the Secret keys/c"));
}

#[test]
fn a_starting_pod_waits_for_half_a_minute() {
    assert_eq!(STARTING_POD.total, Duration::from_secs(30));
    assert!(STARTING_POD.pause + STARTING_POD.timeout < STARTING_POD.total);
}
