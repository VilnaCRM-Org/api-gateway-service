//! Registers the routes of one service through the management API: the client side of the route Job
//! (Story 16.7, ADR 0036).
//!
//! A `PUT` replaces every route of a host, and one host can hold routes of several services. So the
//! client reads the set, exchanges the routes of its own service, sends the others back as it got
//! them, and binds the write to the version that it read.

use std::io;
use std::time::Duration;

use axum::http::{HeaderValue, StatusCode};
use iam_application::http::response::{IAM_POLICY_VERSION, IAM_PROPAGATION};
use iam_application::http::route_configuration::dto::RouteDeclarationDto;
use iam_domain::RouteDraft;
use serde_json::{Value, json};

use self::management_api::{ManagementApi, Stop};
use crate::config::RouteRegisterSettings;

mod management_api;
mod route_file;
#[cfg(test)]
pub(crate) mod stub;

pub use management_api::OPERATION;
pub use route_file::RouteFile;

/// How often the set is read again in one attempt because another service changed it in between.
const ROUNDS: usize = 5;

/// How long the management API is asked.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// The longest time for everything.
    pub total: Duration,
    /// The pause before a new attempt.
    pub pause: Duration,
    /// The longest time of one read.
    pub read: Duration,
    /// The longest time of the write, which waits for the gateway pods.
    pub write: Duration,
}

/// The patience of a release: it ends well before the 300 seconds after which the Job is stopped.
pub const RELEASE: Patience = Patience {
    total: Duration::from_secs(200),
    pause: Duration::from_secs(5),
    read: Duration::from_secs(10),
    write: Duration::from_mins(1),
};

/// How the routes came to be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registered {
    /// The gateway serves the new routes, and every pod confirmed it.
    Now,
    /// The routes were stored before this run, which wrote nothing.
    Before,
}

/// Why the routes are not registered.
#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    /// The runtime of the command did not start.
    #[error("the runtime could not start: {0}")]
    Runtime(#[source] io::Error),
    /// The token cannot be read or be sent.
    #[error("the token of ROUTE_TOKEN_FILE cannot be read: {0}")]
    Token(#[source] io::Error),
    /// The API refused a request.
    #[error("{request} was refused with {status}: {reason}")]
    Refused {
        /// The method and the path.
        request: String,
        /// The status of the answer.
        status: StatusCode,
        /// What the problem document says.
        reason: String,
    },
    /// An answer has another form than the API gives it.
    #[error("the answer to {0} has an unknown form")]
    UnknownAnswer(String),
    /// The file names an upstream or a rate policy that the service does not have.
    #[error("there is no {0}")]
    UnknownName(String),
    /// Other services changed the routes of the host each time.
    #[error("the routes of the host were changed by others {ROUNDS} times in a row")]
    Contended,
    /// The routes are stored, but not every gateway pod confirmed them.
    #[error("the routes are stored, but the gateway did not confirm that it serves them")]
    Unconfirmed,
    /// The time is over.
    #[error("gave up after {0:?}: {1}")]
    TimedOut(Duration, String),
}

/// Replaces the routes of the service with those of `file`, unless they are stored already.
///
/// It asks again only when the API cannot be reached or answers 5xx, for at most `patience.total`.
///
/// # Errors
///
/// [`RegisterError`]: the API refused a request, a name of the file is unknown, or the gateway did
/// not confirm the routes in time.
pub async fn register(
    settings: &RouteRegisterSettings,
    file: &RouteFile,
    patience: Patience,
) -> Result<Registered, RegisterError> {
    let mut registration = Registration {
        api: ManagementApi::new(settings, patience),
        service: settings.service.as_str(),
        file,
        unconfirmed: false,
    };
    let mut last = "the gateway gave no answer".to_owned();
    let attempts = async {
        loop {
            match registration.attempt().await {
                Ok(registered) => return Ok(registered),
                Err(Stop::Final(error)) => return Err(error),
                Err(Stop::Again(reason)) => last = reason,
            }
            tokio::time::sleep(patience.pause).await;
        }
    };
    // The limit is around the loop, so the loop needs no end of its own.
    let outcome = tokio::time::timeout(patience.total, attempts).await;
    outcome.map_err(|_elapsed| RegisterError::TimedOut(patience.total, last))?
}

/// One run of the command.
struct Registration<'run> {
    api: ManagementApi,
    service: &'run str,
    file: &'run RouteFile,
    /// Whether a write of this run may be stored without a confirmation of the gateway.
    unconfirmed: bool,
}

impl Registration<'_> {
    async fn attempt(&mut self) -> Result<Registered, Stop> {
        let host = self.file.host();
        let path = format!("/api/route-configurations/{host}");
        let declared = self.declared().await?;
        let wanted = comparable(declared.clone(), &path)?;
        for _round in 0..ROUNDS {
            let stored = self.api.route_set(&path).await?;
            let (own, mut routes): (Vec<Value>, Vec<Value>) = stored
                .routes
                .into_iter()
                .partition(|route| service_of(route) == Some(self.service));
            if comparable(parsed(own, &path)?, &path)? == wanted {
                return self.stored_before();
            }
            routes.extend(declared.iter().map(|route| json!(route)));
            let body = json!({ "routes": routes }).to_string();
            if let Some(registered) = self.replace(&path, stored.etag, body).await? {
                return Ok(registered);
            }
        }
        Err(Stop::Final(RegisterError::Contended))
    }

    /// The routes of the file with the identifiers of the upstreams and rate policies they name.
    async fn declared(&self) -> Result<Vec<RouteDeclarationDto>, Stop> {
        let upstreams = if self.file.names_upstreams() {
            let mut found = self.api.entries("/api/upstreams").await?;
            found.retain(|entry| entry.catalog_service.as_deref() == Some(self.service));
            found
        } else {
            Vec::new()
        };
        let rate_policies = if self.file.names_rate_policies() {
            self.api.entries("/api/rate-policies").await?
        } else {
            Vec::new()
        };
        self.file
            .resolved(&upstreams, &rate_policies)
            .map_err(Stop::Final)
    }

    /// Replaces the set of the version `etag`; `None` when the host has another version by now.
    async fn replace(
        &mut self,
        path: &str,
        etag: HeaderValue,
        body: String,
    ) -> Result<Option<Registered>, Stop> {
        // The write may be stored although its answer never comes.
        let before = std::mem::replace(&mut self.unconfirmed, true);
        let answer = self.api.replace(path, etag, body).await?;
        if answer.status == StatusCode::PRECONDITION_FAILED {
            self.unconfirmed = before;
            return Ok(None);
        }
        let answer = answer.accepted()?;
        if !answer.headers.contains_key(IAM_POLICY_VERSION) {
            // The server found nothing to change.
            self.unconfirmed = before;
            return self.stored_before().map(Some);
        }
        if answer.headers.get(IAM_PROPAGATION) == Some(&HeaderValue::from_static("complete")) {
            Ok(Some(Registered::Now))
        } else {
            Err(Stop::Final(RegisterError::Unconfirmed))
        }
    }

    /// The outcome when the stored routes are those of the file already. The API has no proof for a
    /// set that it did not just write, so a write of this run that was not confirmed is a failure.
    const fn stored_before(&self) -> Result<Registered, Stop> {
        if self.unconfirmed {
            Err(Stop::Final(RegisterError::Unconfirmed))
        } else {
            Ok(Registered::Before)
        }
    }
}

/// The service of a stored route.
fn service_of(route: &Value) -> Option<&str> {
    route.get("service")?.as_str()
}

/// The stored routes in the form of the API.
fn parsed(routes: Vec<Value>, path: &str) -> Result<Vec<RouteDeclarationDto>, Stop> {
    serde_json::from_value(Value::Array(routes)).map_err(|_error| unknown_answer(path))
}

/// The routes with the defaults of the server filled in, in an order of their own. The gateway takes
/// the most specific pattern, so the order of a set has no meaning.
fn comparable(routes: Vec<RouteDeclarationDto>, path: &str) -> Result<Vec<RouteDraft>, Stop> {
    let mut drafts = routes
        .into_iter()
        .map(RouteDeclarationDto::into_draft)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_error| unknown_answer(path))?;
    for draft in &mut drafts {
        draft.methods.sort();
        draft.methods.dedup();
    }
    drafts.sort_by(|one, other| {
        (&one.path_pattern, &one.methods).cmp(&(&other.path_pattern, &other.methods))
    });
    Ok(drafts)
}

fn unknown_answer(path: &str) -> Stop {
    Stop::Final(RegisterError::UnknownAnswer(format!("GET {path}")))
}

#[cfg(test)]
mod tests;
