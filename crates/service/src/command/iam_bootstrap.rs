//! `service iam-bootstrap`: creates the first IAM administrator (FR-5).
//!
//! The command connects as `serve` does, so it reads the same configuration. It registers IAM's own
//! specifications, creates the system role `iam-platform-admin` and assigns it globally to the
//! subject named by `--admin-user <uuid>` or `--admin-service <service-name>`. `--without-admin`
//! leaves the administrator out, for an environment that has no user yet. With
//! `--iam-host <host>` it also seeds the upstream `iam-control` and the routes of IAM's management
//! API on that host; `--repair-routes --iam-host <host>` restores that seed and creates no
//! administrator. Each `--principal <name>=system:serviceaccount:<namespace>:<account>` seeds a
//! service principal with the role `route-registrar`, or with the one that `--role <name>=<role>`
//! names (Story 16.7). For each entry of `SERVICE_ACCOUNT_ROUTES` it also declares the upstream of
//! that service. A repeat with the same arguments changes nothing and succeeds.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;

use iam_application::IamError;
use iam_domain::{
    AutomationRole, RouteHost, RouteReview, ServiceAccountBinding, ServiceAccountTrust,
    ServiceName, SubjectKind, SubjectRef,
};
use shared_infrastructure::persistence::connect_lazy;

use crate::bootstrap::{
    Adapters, AdministratorError, Bootstrapped, PrincipalSeed, bootstrap_with_routes,
    bootstrap_without_administrator, repair_gateway_routes, seed_principals, seed_upstreams,
};
use crate::cli::IamBootstrapArgs;
use crate::command::database::{Wait, wait_for_database};
use crate::command::{self, REJECTED};
use crate::config::{Config, database_wait_timeout};

/// The UUID that stands for "nobody", which a template may hold in place of the administrator.
const NIL_USER: &str = "00000000-0000-0000-0000-000000000000";

/// Runs `iam-bootstrap`: creates the first administrator or repairs the seeded IAM routes.
///
/// It prints `bootstrapped <subject>`, or `already bootstrapped <subject>` when a run before it did
/// the same, one such line for each principal, and a line that says whether the IAM routes were
/// seeded. With `--without-admin` the first line is `no administrator named: --without-admin is set`.
/// With `--repair-routes` it restores the seeded upstream and routes and prints
/// `repaired the IAM upstream and routes of <host>`.
///
/// Returns 0 on success, 1 when only other subjects are permanent administrators, `--role` names an unknown
/// role or the database or a migration is not ready (the error is printed as `error: <message>`),
/// and 2 for an invalid subject, principal or host option, a principal that
/// `SERVICE_ACCOUNT_ALLOWLIST` maps to another account, a `--repair-routes` without `--iam-host` or with a subject option, an
/// invalid configuration, reported as one line per problem, or a seed that finds an upstream
/// `iam-control` or a route of the seeded host that is not a system entry (the message names the
/// entries; `--repair-routes` replaces them).
pub fn run(args: IamBootstrapArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    match execute(args, stdout, stderr) {
        Ok(status) => status,
        Err(error) => command::failure(&error, stderr),
    }
}

fn execute(
    args: IamBootstrapArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> io::Result<ExitCode> {
    let plan = match plan_of(&args) {
        Ok(plan) => plan,
        Err(refusal) => return refusal.report(stderr),
    };
    let wait = database_wait_timeout(args.wait_timeout.as_deref());
    let config = command::with_secrets(args.service).and_then(Config::from_args);
    let (wait, config) = match wait.and_then(|wait| Ok((wait, config?))) {
        Ok(settings) => settings,
        Err(errors) => {
            for problem in errors.problems() {
                writeln!(stderr, "{}: {}", problem.variable, problem.reason)?;
            }
            return Ok(ExitCode::from(REJECTED));
        }
    };
    if let Err(refusal) = listed(
        &plan,
        config.service_accounts.as_ref(),
        &config.route_review,
    ) {
        return refusal.report(stderr);
    }
    // The command reviews no token, and the account of its Job may not ask the cluster to.
    let config = Config {
        service_accounts: None,
        ..config
    };
    match carry_out(&config, plan.clone(), wait, stderr) {
        Ok(outcomes) => {
            report(&plan, &outcomes, stdout)?;
            if matches!(plan, Plan::Create { .. }) {
                for upstream in config.route_review.upstreams() {
                    writeln!(stdout, "declared the upstream {}", upstream.name().as_str())?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => Ok(failure_status(&failure, stderr)),
    }
}

/// Reports the failure of the plan and returns its exit status: 2 when the seed finds entries
/// that are not system entries in the place of IAM's own (the message names them and the repair
/// that replaces them), 1 for every other failure.
fn failure_status(failure: &CreateError, stderr: &mut dyn Write) -> ExitCode {
    let conflict = matches!(
        failure,
        CreateError::Administrator(AdministratorError::GatewaySeed(IamError::SeedConflict(_)))
    );
    if !conflict {
        return command::failure(failure, stderr);
    }
    let _written = writeln!(stderr, "error: {failure}").and_then(|()| {
        writeln!(
            stderr,
            "run `service iam-bootstrap --repair-routes --iam-host <host>` to replace them with the system entries"
        )
    });
    ExitCode::from(REJECTED)
}

/// What the command does.
#[derive(Debug, Clone)]
enum Plan {
    /// Creates the first administrator, unless there is no subject, and, with a host, seeds the
    /// IAM routes.
    Create {
        subject: Option<SubjectRef>,
        iam_host: Option<RouteHost>,
        principals: Vec<Principal>,
    },
    /// Restores the seeded upstream and routes of the host.
    Repair { iam_host: RouteHost },
}

/// A declared principal: the account that acts as it and its role.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Principal {
    binding: ServiceAccountBinding,
    role: AutomationRole,
}

/// Why the options name no plan.
#[derive(Debug, PartialEq, Eq)]
enum PlanRefusal {
    /// An option is missing, malformed or contradicts another one; exit status 2.
    Options(String),
    /// `--role` names a role outside the closed set; exit status 1.
    UnknownRole(String),
}

impl PlanRefusal {
    /// Prints the refusal and returns its exit status.
    fn report(&self, stderr: &mut dyn Write) -> io::Result<ExitCode> {
        match self {
            Self::Options(message) => {
                writeln!(stderr, "{message}")?;
                Ok(ExitCode::from(REJECTED))
            }
            Self::UnknownRole(role) => writeln!(
                stderr,
                "error: --role: \"{}\" is not one of route-registrar, policy-drill",
                role.escape_debug()
            )
            .map(|()| ExitCode::FAILURE),
        }
    }
}

impl From<String> for PlanRefusal {
    fn from(message: String) -> Self {
        Self::Options(message)
    }
}

/// Prints what the successful `plan` did: `outcomes` are those of the administrator, when the plan
/// names one, and of the principals, in their order.
fn report(plan: &Plan, outcomes: &[Bootstrapped], stdout: &mut dyn Write) -> io::Result<()> {
    match plan {
        Plan::Create {
            subject,
            iam_host,
            principals,
        } => {
            if subject.is_none() {
                writeln!(stdout, "no administrator named: --without-admin is set")?;
            }
            let seeded = principals.iter().map(|seed| {
                format!(
                    "service:{} as {}",
                    seed.binding.principal(),
                    seed.role.name()
                )
            });
            let names = subject.iter().map(ToString::to_string).chain(seeded);
            for (name, outcome) in names.zip(outcomes) {
                let done = match outcome {
                    Bootstrapped::Now => "bootstrapped",
                    Bootstrapped::Before => "already bootstrapped",
                };
                writeln!(stdout, "{done} {name}")?;
            }
            match iam_host {
                Some(host) => writeln!(stdout, "seeded the IAM upstream and routes of {host}"),
                None => writeln!(stdout, "no IAM routes seeded: --iam-host is absent"),
            }
        }
        Plan::Repair { iam_host } => {
            writeln!(stdout, "repaired the IAM upstream and routes of {iam_host}")
        }
    }
}

/// The plan that the options name.
///
/// # Errors
///
/// The message to print when the subject options are wrong (see [`subject_of`]), the host is no
/// host name, a principal or its role is unusable (see [`principals_of`]), `--repair-routes` lacks
/// `--iam-host` or comes with a subject or principal option.
fn plan_of(args: &IamBootstrapArgs) -> Result<Plan, PlanRefusal> {
    let (user, service) = (args.admin_user.as_deref(), args.admin_service.as_deref());
    if args.repair_routes {
        if user.is_some() || service.is_some() || args.without_admin {
            let message = "--repair-routes cannot be used with --admin-user, --admin-service or --without-admin";
            return Err(message.to_owned().into());
        }
        if !args.principals.is_empty() || !args.roles.is_empty() {
            let message = "--repair-routes cannot be used with --principal or --role";
            return Err(message.to_owned().into());
        }
        return host_of(args.iam_host.as_deref())?
            .map(|iam_host| Plan::Repair { iam_host })
            .ok_or_else(|| "--repair-routes requires --iam-host".to_owned().into());
    }
    let subject = subject_of(user, service, args.without_admin)?;
    let iam_host = host_of(args.iam_host.as_deref())?;
    let principals = principals_of(&args.principals, &args.roles)?;
    Ok(Plan::Create {
        subject,
        iam_host,
        principals,
    })
}

/// The principals that `--principal` declares, each with the role of its `--role` or the role
/// `route-registrar`.
///
/// # Errors
///
/// [`PlanRefusal::UnknownRole`] for a role outside the closed set; [`PlanRefusal::Options`] for a
/// malformed option, a principal, an account or a role option that is named twice, a role of a
/// principal that is not declared, and a principal that cannot hold its role.
fn principals_of(principals: &[String], roles: &[String]) -> Result<Vec<Principal>, PlanRefusal> {
    let mut chosen: Vec<(ServiceName, AutomationRole)> = Vec::new();
    for option in roles {
        let (name, role) = role_of(option)?;
        if chosen.iter().any(|(known, _role)| *known == name) {
            return Err(format!("--role: {name} is named twice").into());
        }
        chosen.push((name, role));
    }
    let bindings = principals
        .iter()
        .map(|option| ServiceAccountBinding::parse(option))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("--principal: {error}"))?;
    ServiceAccountTrust::new(String::new(), bindings.clone())
        .map_err(|error| format!("--principal: {error}"))?;
    if let Some((name, _role)) = chosen
        .iter()
        .find(|(name, _role)| !bindings.iter().any(|binding| binding.principal() == name))
    {
        return Err(format!("--role: {name} is no --principal").into());
    }
    bindings
        .into_iter()
        .map(|binding| {
            let role = chosen
                .iter()
                .find(|(name, _role)| name == binding.principal())
                .map_or(AutomationRole::RouteRegistrar, |(_name, role)| *role);
            role.grants(binding.principal())
                .map_err(|error| format!("--principal: {error}"))?;
            Ok(Principal { binding, role })
        })
        .collect()
}

/// The principal and the role of a `--role <name>=<role>`.
fn role_of(option: &str) -> Result<(ServiceName, AutomationRole), PlanRefusal> {
    let (name, role) = option
        .split_once('=')
        .ok_or_else(|| format!("--role: {option:?} is not of the form <name>=<role>"))?;
    let name = ServiceName::new(name)
        .map_err(|_error| format!("--role: {name:?} is not a service name"))?;
    let role =
        AutomationRole::parse(role).ok_or_else(|| PlanRefusal::UnknownRole(role.to_owned()))?;
    Ok((name, role))
}

/// Refuses a declared principal that the allow-list of the service, when there is one, does not
/// map to the same account, because its tokens would not be accepted as that principal, and a
/// route registrar without a reviewed entry, because it could register nothing.
fn listed(
    plan: &Plan,
    trust: Option<&ServiceAccountTrust>,
    review: &RouteReview,
) -> Result<(), PlanRefusal> {
    let (Plan::Create { principals, .. }, Some(trust)) = (plan, trust) else {
        return Ok(());
    };
    let reviewed = |name: &ServiceName| {
        review
            .upstreams()
            .any(|upstream| upstream.settings().catalog_service() == name)
    };
    let unlisted = principals
        .iter()
        .find(|seed| trust.principal_of(seed.binding.username()) != Some(seed.binding.principal()));
    if let Some(seed) = unlisted {
        return Err(format!(
            "--principal: SERVICE_ACCOUNT_ALLOWLIST does not hold {}={}",
            seed.binding.principal(),
            seed.binding.username()
        )
        .into());
    }
    let unreviewed = principals.iter().find(|seed| {
        seed.role == AutomationRole::RouteRegistrar && !reviewed(seed.binding.principal())
    });
    unreviewed.map_or(Ok(()), |seed| {
        Err(format!(
            "--principal: SERVICE_ACCOUNT_ROUTES has no entry for {}",
            seed.binding.principal()
        )
        .into())
    })
}

/// The host that `--iam-host` names, when it is given.
///
/// # Errors
///
/// The message to print when the value is no lower-case DNS name.
fn host_of(value: Option<&str>) -> Result<Option<RouteHost>, String> {
    value
        .map(|host| {
            RouteHost::new(host)
                .map_err(|_error| format!("--iam-host: {host:?} is not a lower-case host name"))
        })
        .transpose()
}

/// Why the administrator could not be created.
#[derive(Debug, thiserror::Error)]
enum CreateError {
    #[error("the runtime could not start: {0}")]
    Runtime(#[source] io::Error),
    #[error("the database cannot be used: {0}")]
    Database(Box<dyn std::error::Error>),
    #[error("the service could not be wired: {0}")]
    Wiring(#[source] crate::bootstrap::BootstrapError),
    #[error("{0}")]
    Administrator(#[from] AdministratorError),
}

/// Runs the plan on a runtime of its own, once the database can be reached, and returns the
/// outcomes that [`report`] prints.
fn carry_out(
    config: &Config,
    plan: Plan,
    wait: Duration,
    stderr: &mut dyn Write,
) -> Result<Vec<Bootstrapped>, CreateError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CreateError::Runtime)?;
    {
        let _entered = runtime.enter();
        let pool = connect_lazy(&config.database)
            .map_err(Into::into)
            .map_err(CreateError::Database)?;
        let wait = Wait::new(wait, config.database.acquire_timeout);
        wait_for_database(&runtime, &pool, wait, stderr).map_err(CreateError::Database)?;
    }
    runtime.block_on(async {
        let adapters = Adapters::connect(config).map_err(CreateError::Wiring)?;
        match plan {
            Plan::Create {
                subject,
                iam_host,
                principals,
            } => {
                let seeds: Vec<PrincipalSeed> = principals
                    .iter()
                    .map(|seed| PrincipalSeed {
                        principal: seed.binding.principal().clone(),
                        role: seed.role,
                    })
                    .collect();
                let mut outcomes = Vec::new();
                if let Some(subject) = subject {
                    outcomes.push(bootstrap_with_routes(&adapters, subject, iam_host).await?);
                } else {
                    bootstrap_without_administrator(&adapters, iam_host).await?;
                }
                outcomes.extend(seed_principals(&adapters, &seeds).await?);
                seed_upstreams(&adapters, &config.route_review).await?;
                Ok(outcomes)
            }
            Plan::Repair { iam_host } => {
                repair_gateway_routes(&adapters, iam_host).await?;
                Ok(Vec::new())
            }
        }
    })
}

/// The subject that exactly one of the two options names, or none with `--without-admin`.
///
/// # Errors
///
/// The message to print when none or more than one of the three options is given, or the value is
/// no UUID (`--admin-user`) or no service name (`--admin-service`).
fn subject_of(
    user: Option<&str>,
    service: Option<&str>,
    without: bool,
) -> Result<Option<SubjectRef>, String> {
    match (user, service, without) {
        (Some(id), None, false) => user_of(id).map(Some),
        (None, Some(name), false) => SubjectRef::new(SubjectKind::Service, name)
            .map(Some)
            .map_err(|_error| format!("--admin-service: {name:?} is not a service name")),
        (None, None, true) => Ok(None),
        (None, None, false) => {
            Err("one of --admin-user, --admin-service and --without-admin is required".to_owned())
        }
        _ => Err(
            "--admin-user, --admin-service and --without-admin cannot be used together".to_owned(),
        ),
    }
}

/// The user with the UUID `id`, in any form of a UUID, unless it is the one that stands for nobody.
fn user_of(id: &str) -> Result<SubjectRef, String> {
    let subject = SubjectRef::new(SubjectKind::User, id)
        .map_err(|_error| format!("--admin-user: {id:?} is not a UUID"))?;
    if subject.id().to_string() == NIL_USER {
        return Err(format!(
            "--admin-user: {NIL_USER} is the placeholder of the chart; name the first administrator"
        ));
    }
    Ok(subject)
}

#[cfg(test)]
mod tests;
