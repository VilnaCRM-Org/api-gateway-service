use iam_application::IamError;
use std::collections::BTreeMap;

use iam_domain::{
    ReviewedRoutesDraft, ReviewedUpstream, RouteReview, ServiceAccountBinding, ServiceAccountTrust,
    SubjectKind,
};

use shared_logging::Dependency;
use test_support::log::LogRecorder;

use super::{
    CreateError, Plan, PlanRefusal, failure_status, host_of, listed, plan_of, report, run,
    subject_of,
};
use crate::bootstrap::{AdministratorError, Bootstrapped};
use crate::cli::IamBootstrapArgs;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";

/// What the entries of the log say, in the order in which they were written.
fn entries(recorder: &LogRecorder) -> Vec<String> {
    recorder
        .lines()
        .iter()
        .map(|line| {
            ["variable", "error", "reason", "subject_id", "role", "host"]
                .iter()
                .filter_map(|name| line.field(name))
                .fold(line.message.clone(), |text, field| {
                    format!("{text} | {field}")
                })
        })
        .collect()
}

fn run_with(args: IamBootstrapArgs) -> (std::process::ExitCode, Vec<String>) {
    let (recorder, _guard) = LogRecorder::install();
    let status = run(args);
    (status, entries(&recorder))
}

/// What the report of a finished plan says.
fn reported(plan: &Plan, outcomes: &[Bootstrapped]) -> Vec<String> {
    let (recorder, _guard) = LogRecorder::install();
    report(plan, outcomes);
    entries(&recorder)
}

#[test]
fn a_user_is_named_by_a_uuid_and_a_service_by_its_name() {
    let user = subject_of(Some(USER), None, false).unwrap().unwrap();
    let service = subject_of(None, Some("schemathesis"), false)
        .unwrap()
        .unwrap();

    assert_eq!(user.kind(), SubjectKind::User);
    assert_eq!(user.to_string(), format!("user:{USER}"));
    assert_eq!(service.kind(), SubjectKind::Service);
    assert_eq!(service.to_string(), "service:schemathesis");
}

#[test]
fn neither_both_or_an_invalid_value_is_a_message() {
    assert_eq!(
        subject_of(None, None, false).unwrap_err(),
        "one of --admin-user, --admin-service and --without-admin is required"
    );
    assert_eq!(
        subject_of(Some(USER), Some("schemathesis"), false).unwrap_err(),
        "--admin-user, --admin-service and --without-admin cannot be used together"
    );
    assert!(
        subject_of(Some("nope"), None, false)
            .unwrap_err()
            .starts_with("--admin-user: ")
    );
    assert!(
        subject_of(None, Some("Not A Service"), false)
            .unwrap_err()
            .starts_with("--admin-service: ")
    );
}

#[test]
fn a_rejected_subject_exits_with_2_and_a_message_before_any_connection() {
    let (status, entries) = run_with(IamBootstrapArgs::default());

    assert_eq!(status, std::process::ExitCode::from(2));
    assert_eq!(
        entries,
        [
            "the options are not valid | one of --admin-user, --admin-service and --without-admin \
             is required"
        ]
    );
}

#[test]
fn invalid_configuration_exits_with_2_and_names_every_variable() {
    let args = IamBootstrapArgs {
        admin_user: Some(USER.to_owned()),
        ..IamBootstrapArgs::default()
    };

    let (status, entries) = run_with(args);

    assert_eq!(status, std::process::ExitCode::from(2));
    assert!(
        entries
            .iter()
            .any(|entry| entry.contains("| DATABASE_URL |")),
        "{entries:?}"
    );
}

/// The message of a plan that is refused with the exit status 2.
fn refused(args: &IamBootstrapArgs) -> String {
    match plan_of(args) {
        Err(PlanRefusal::Options(message)) => message,
        other => panic!("{other:?}"),
    }
}

fn args(user: Option<&str>, host: Option<&str>, repair: bool) -> IamBootstrapArgs {
    IamBootstrapArgs {
        admin_user: user.map(str::to_owned),
        iam_host: host.map(str::to_owned),
        repair_routes: repair,
        ..IamBootstrapArgs::default()
    }
}

#[test]
fn a_host_is_a_lower_case_dns_name_and_optional() {
    assert_eq!(
        host_of(Some("iam.example.test"))
            .unwrap()
            .unwrap()
            .to_string(),
        "iam.example.test"
    );
    assert!(host_of(None).unwrap().is_none());
    assert_eq!(
        host_of(Some("Not A Host")).unwrap_err(),
        "--iam-host: is not a lower-case host name"
    );
}

#[test]
fn a_subject_with_or_without_a_host_is_a_create_plan() {
    let with_host = plan_of(&args(Some(USER), Some("iam.example.test"), false)).unwrap();
    let without_host = plan_of(&args(Some(USER), None, false)).unwrap();

    assert!(matches!(
        with_host,
        Plan::Create {
            iam_host: Some(_),
            ..
        }
    ));
    assert!(matches!(without_host, Plan::Create { iam_host: None, .. }));
}

#[test]
fn an_invalid_host_is_a_message_even_with_a_valid_subject() {
    let message = refused(&args(Some(USER), Some("Nope!"), false));

    assert!(message.starts_with("--iam-host: "), "{message}");
}

#[test]
fn the_subject_is_checked_before_the_host() {
    let message = refused(&args(None, Some("Nope!"), false));

    assert_eq!(
        message,
        "one of --admin-user, --admin-service and --without-admin is required"
    );
}

#[test]
fn repair_needs_a_host_and_takes_no_subject() {
    let plan = plan_of(&args(None, Some("iam.example.test"), true)).unwrap();

    assert!(matches!(plan, Plan::Repair { .. }));
    assert_eq!(
        refused(&args(None, None, true)),
        "--repair-routes requires --iam-host"
    );
    assert_eq!(
        refused(&args(Some(USER), Some("iam.example.test"), true)),
        "--repair-routes cannot be used with --admin-user, --admin-service or --without-admin"
    );
    assert!(refused(&args(None, Some("Nope!"), true)).starts_with("--iam-host: "));
}

#[test]
fn repair_without_a_host_exits_with_2_before_any_connection() {
    let (status, entries) = run_with(args(None, None, true));

    assert_eq!(status, std::process::ExitCode::from(2));
    assert_eq!(
        entries,
        ["the options are not valid | --repair-routes requires --iam-host"]
    );
}

#[test]
fn an_invalid_host_exits_with_2_before_any_connection() {
    let (status, entries) = run_with(args(Some(USER), Some("Nope!"), false));

    assert_eq!(status, std::process::ExitCode::from(2));
    assert_eq!(
        entries,
        ["the options are not valid | --iam-host: is not a lower-case host name"]
    );
}

#[test]
fn the_report_says_whether_the_routes_were_seeded_or_repaired() {
    let subject = subject_of(Some(USER), None, false).unwrap().unwrap();
    let host = host_of(Some("iam.example.test")).unwrap().unwrap();
    let render = |plan: &Plan| reported(plan, &[Bootstrapped::Now]);

    assert_eq!(
        render(&Plan::Create {
            subject: Some(subject.clone()),
            iam_host: Some(host.clone()),
            principals: Vec::new(),
        }),
        [
            format!("bootstrapped | user:{USER}"),
            "seeded the IAM upstream and routes | iam.example.test".to_owned(),
        ]
    );
    assert_eq!(
        render(&Plan::Create {
            subject: Some(subject),
            iam_host: None,
            principals: Vec::new(),
        }),
        [
            format!("bootstrapped | user:{USER}"),
            "no IAM routes seeded: --iam-host is absent".to_owned(),
        ]
    );
    assert_eq!(
        render(&Plan::Repair { iam_host: host }),
        ["repaired the IAM upstream and routes | iam.example.test"]
    );
}

#[test]
fn the_uuid_of_nobody_is_refused_in_every_form() {
    for nobody in [
        super::NIL_USER,
        "00000000000000000000000000000000",
        "{00000000-0000-0000-0000-000000000000}",
        "urn:uuid:00000000-0000-0000-0000-000000000000",
    ] {
        let message = subject_of(Some(nobody), None, false).unwrap_err();
        assert!(message.starts_with("--admin-user: "), "{message}");
    }
}

#[test]
fn the_report_without_an_administrator_says_so_and_keeps_the_names_of_the_principals() {
    let plan = plan_of(&IamBootstrapArgs {
        admin_user: None,
        without_admin: true,
        ..declaring(&[USERS], &[])
    })
    .unwrap();

    assert_eq!(
        reported(&plan, &[Bootstrapped::Before]),
        [
            "no administrator named: --without-admin is set",
            "already bootstrapped | service:users | route-registrar",
            "no IAM routes seeded: --iam-host is absent",
        ]
    );
}

#[test]
fn without_admin_names_nobody_and_excludes_every_subject_and_the_repair() {
    let without = |user: Option<&str>, service: Option<&str>, repair| {
        plan_of(&IamBootstrapArgs {
            admin_service: service.map(str::to_owned),
            without_admin: true,
            ..args(user, Some("iam.example.test"), repair)
        })
    };

    assert!(matches!(
        without(None, None, false).unwrap(),
        Plan::Create {
            subject: None,
            iam_host: Some(_),
            ..
        }
    ));
    for (user, service) in [
        (Some(USER), None),
        (Some(super::NIL_USER), None),
        (None, Some("schemathesis")),
        (Some(USER), Some("schemathesis")),
    ] {
        assert_eq!(
            without(user, service, false).unwrap_err(),
            PlanRefusal::Options(
                "--admin-user, --admin-service and --without-admin cannot be used together"
                    .to_owned()
            )
        );
    }
    assert_eq!(
        without(None, None, true).unwrap_err(),
        PlanRefusal::Options(
            "--repair-routes cannot be used with --admin-user, --admin-service or --without-admin"
                .to_owned()
        )
    );
}

#[test]
fn a_seed_conflict_exits_with_2_and_names_the_entries_and_the_repair() {
    let (recorder, _guard) = LogRecorder::install();
    let failure = CreateError::Administrator(AdministratorError::GatewaySeed(
        IamError::SeedConflict("upstream iam-control (u1)".to_owned()),
    ));

    let status = failure_status(&failure);

    assert_eq!(status, std::process::ExitCode::from(2));
    let text = entries(&recorder).join("\n");
    assert!(text.starts_with("command failed | "), "{text}");
    assert!(text.contains("upstream iam-control (u1)"), "{text}");
    assert!(text.contains("--repair-routes"), "{text}");
}

#[test]
fn any_other_seed_failure_exits_with_1() {
    let (recorder, _guard) = LogRecorder::install();
    let failure = CreateError::Administrator(AdministratorError::GatewaySeed(IamError::Conflict));

    let status = failure_status(&failure);

    assert_eq!(status, std::process::ExitCode::from(1));
    assert_eq!(recorder.lines()[0].message, "command failed");
}

const USERS: &str = "users=system:serviceaccount:users:route-register";
const DRILL: &str = "drill=system:serviceaccount:iam:policy-drill";

fn declaring(principals: &[&str], roles: &[&str]) -> IamBootstrapArgs {
    IamBootstrapArgs {
        principals: principals.iter().map(|&text| text.to_owned()).collect(),
        roles: roles.iter().map(|&text| text.to_owned()).collect(),
        ..args(Some(USER), None, false)
    }
}

/// The names and the roles of the declared principals.
fn declared(args: &IamBootstrapArgs) -> Vec<String> {
    match plan_of(args) {
        Ok(Plan::Create { principals, .. }) => principals
            .iter()
            .map(|seed| format!("{} {}", seed.binding.principal(), seed.role.name()))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_principal_is_a_route_registrar_unless_a_role_is_named() {
    assert_eq!(
        declared(&declaring(&[USERS, DRILL], &["drill=policy-drill"])),
        ["users route-registrar", "drill policy-drill"]
    );
    assert_eq!(
        declared(&declaring(&[USERS], &["users=route-registrar"])),
        ["users route-registrar"]
    );
    assert_eq!(declared(&declaring(&[], &[])), Vec::<String>::new());
}

#[test]
fn an_unknown_role_exits_with_1_before_any_connection() {
    let (status, entries) = run_with(declaring(&[USERS], &["users=iam-platform-admin"]));

    assert_eq!(status, std::process::ExitCode::from(1));
    assert_eq!(
        entries,
        ["the options are not valid | --role must name one of route-registrar, policy-drill"]
    );
}

#[test]
fn an_unusable_principal_or_role_option_is_refused() {
    let message = |principals: &[&str], roles: &[&str]| refused(&declaring(principals, roles));

    assert!(message(&["users"], &[]).starts_with("--principal: \"users\" is not of the form"));
    assert_eq!(
        message(&[USERS, USERS], &[]),
        "--principal: \"users\" is named twice"
    );
    assert_eq!(
        message(&["anonymous=system:serviceaccount:a:b"], &[]),
        "--principal: the service name anonymous cannot be a route registrar"
    );
    assert_eq!(
        message(&[USERS], &["users"]),
        "--role: must have the form <name>=<role>"
    );
    assert_eq!(
        message(&[USERS], &["Users=policy-drill"]),
        "--role: must start with a service name"
    );
    assert_eq!(
        message(&[USERS], &["users=policy-drill", "users=route-registrar"]),
        "--role: users is named twice"
    );
    assert_eq!(
        message(&[USERS], &["drill=policy-drill"]),
        "--role: drill is no --principal"
    );
}

#[test]
fn a_repair_takes_no_principal_and_no_role() {
    for (principals, roles) in [(&[USERS][..], &[][..]), (&[], &["users=policy-drill"])] {
        let args = IamBootstrapArgs {
            admin_user: None,
            iam_host: Some("iam.example.test".to_owned()),
            repair_routes: true,
            ..declaring(principals, roles)
        };

        assert_eq!(
            refused(&args),
            "--repair-routes cannot be used with --principal or --role"
        );
    }
}

#[test]
fn a_principal_must_be_the_one_of_the_allow_list_when_there_is_one() {
    let plan = plan_of(&declaring(&[USERS], &[])).unwrap();
    let trust = |entry: &str| {
        let binding = ServiceAccountBinding::parse(entry).unwrap();
        ServiceAccountTrust::new("iam-control".to_owned(), vec![binding]).unwrap()
    };
    let repair = plan_of(&args(None, Some("iam.example.test"), true)).unwrap();

    let none = RouteReview::default();

    assert_eq!(listed(&plan, None, &none), Ok(()));
    assert_eq!(
        listed(&plan, Some(&trust(USERS)), &reviewing(&trust(USERS))),
        Ok(())
    );
    assert_eq!(listed(&repair, Some(&trust(DRILL)), &none), Ok(()));
    for other in [DRILL, "notes=system:serviceaccount:users:route-register"] {
        assert_eq!(
            listed(&plan, Some(&trust(other)), &none),
            Err(PlanRefusal::Options(format!(
                "--principal: SERVICE_ACCOUNT_ALLOWLIST does not hold {USERS}"
            )))
        );
    }
}

/// The review of `trust` with an entry for the principal `users`.
fn reviewing(trust: &ServiceAccountTrust) -> RouteReview {
    let entry = ReviewedRoutesDraft {
        hosts: vec!["api.example.test".to_owned()],
        path_prefixes: vec!["/api/users".to_owned()],
        anonymous: Vec::new(),
        origins: Vec::new(),
        operation_origins: BTreeMap::new(),
        upstream: ReviewedUpstream {
            service: "users".to_owned(),
            port: 8080,
            forward_credentials: false,
        },
    };
    RouteReview::new(trust, BTreeMap::from([("users".to_owned(), entry)])).unwrap()
}

#[test]
fn a_listed_registrar_needs_a_reviewed_entry_and_a_drill_needs_none() {
    let trust = |entry: &str| {
        let binding = ServiceAccountBinding::parse(entry).unwrap();
        ServiceAccountTrust::new("iam-control".to_owned(), vec![binding]).unwrap()
    };
    let registrar = plan_of(&declaring(&[USERS], &[])).unwrap();
    let drill = plan_of(&declaring(&[DRILL], &["drill=policy-drill"])).unwrap();

    assert_eq!(
        listed(&registrar, Some(&trust(USERS)), &RouteReview::default()),
        Err(PlanRefusal::Options(
            "--principal: SERVICE_ACCOUNT_ROUTES has no entry for users".to_owned()
        ))
    );
    assert_eq!(
        listed(&drill, Some(&trust(DRILL)), &RouteReview::default()),
        Ok(())
    );
}

#[test]
fn the_placeholder_of_the_chart_is_no_administrator() {
    let refusal = refused(&args(
        Some("00000000-0000-0000-0000-000000000000"),
        None,
        false,
    ));

    assert!(
        refusal.contains("is the placeholder of the chart"),
        "{refusal}"
    );
}

#[test]
fn the_report_names_what_was_there_already() {
    let plan = plan_of(&declaring(&[USERS, DRILL], &["drill=policy-drill"])).unwrap();
    let outcomes = [
        Bootstrapped::Before,
        Bootstrapped::Now,
        Bootstrapped::Before,
    ];

    assert_eq!(
        reported(&plan, &outcomes),
        [
            &format!("already bootstrapped | user:{USER}"),
            "bootstrapped | service:users | route-registrar",
            "already bootstrapped | service:drill | policy-drill",
            "no IAM routes seeded: --iam-host is absent",
        ]
    );
}

#[test]
fn a_failed_step_names_what_it_needed() {
    let failed = || std::io::Error::from(std::io::ErrorKind::ConnectionRefused);

    assert_eq!(
        CreateError::Runtime(failed()).dependency(),
        Dependency::Process
    );
    assert_eq!(
        CreateError::Database(Box::new(failed())).dependency(),
        Dependency::Database
    );
}
