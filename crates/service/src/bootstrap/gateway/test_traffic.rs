//! Who may send test traffic (platform stories S37.5 and S37.17, ADR 0042).
//!
//! `GATEWAY_TEST_TRAFFIC_FILE` names a JSON file with the SHA-256 digests of the accepted tokens and the
//! accounts of the synthetic tenant of each service. It holds no token, so it is no secret. The file is
//! read again every few seconds. A missing or broken file accepts no token: then only test traffic
//! fails, and a revoked token never stays valid.

use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use iam_domain::{ServiceName, SubjectId, SubjectKind, SubjectRef};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

/// The header with a token that opens the new version of a service.
pub const SHADOW_HEADER: HeaderName = HeaderName::from_static("x-vilna-shadow");

/// The header with a token that marks a request as synthetic.
pub const SYNTHETIC_HEADER: HeaderName = HeaderName::from_static("x-vilna-synthetic");

/// The length of a digest in bytes.
const DIGEST_BYTES: usize = 32;

type TokenDigest = [u8; DIGEST_BYTES];

/// What the two headers of a request say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mark {
    /// No token: the request of a visitor.
    #[default]
    Visitor,
    /// A token that is not accepted, or more than one in a header.
    Refused,
    /// Every token of the request is accepted.
    Test(TestRequest),
}

/// A request with accepted tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TestRequest {
    /// The request goes to the new version.
    pub canary: bool,
    /// The QA agents sent it, so it may change data of a synthetic tenant only.
    pub qa: bool,
}

/// Why the file cannot be used. The text names no value of the file.
#[derive(Debug, thiserror::Error)]
enum FileProblem {
    #[error("the file cannot be read")]
    Unreadable(#[source] std::io::Error),
    #[error("line {0} is no valid entry")]
    Malformed(usize),
    #[error("a digest is not 64 lower-case hexadecimal characters")]
    Digest,
    #[error("an account is not user:<uuid> or service:<name> under the name of a service")]
    Account,
}

/// The file as it is written.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    tokens: Tokens,
    #[serde(default)]
    synthetic_accounts: BTreeMap<String, Vec<String>>,
}

/// The holders and classes of the platform; another name is refused.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Tokens {
    #[serde(default)]
    verify_shadow: Digests,
    #[serde(default)]
    qa_agents_shadow: Digests,
    #[serde(default)]
    qa_agents_synthetic: Digests,
}

/// The digests of one token: the value of now and, during a rotation, the one before it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Digests {
    #[serde(default)]
    current: String,
    #[serde(default)]
    previous: String,
}

/// What the file allows.
#[derive(Debug, Default, PartialEq, Eq)]
struct Rules {
    verify_shadow: Vec<TokenDigest>,
    qa_shadow: Vec<TokenDigest>,
    qa_synthetic: Vec<TokenDigest>,
    accounts: BTreeMap<ServiceName, BTreeSet<SubjectId>>,
}

impl Rules {
    /// What the tokens of a request open, or none when one of them is not accepted.
    fn judge(
        &self,
        shadow: Option<&HeaderValue>,
        synthetic: Option<&HeaderValue>,
    ) -> Option<TestRequest> {
        let qa_shadow = shadow.is_some_and(|token| accepts(&self.qa_shadow, token));
        let verify = shadow.is_some_and(|token| accepts(&self.verify_shadow, token));
        let qa_synthetic = synthetic.is_some_and(|token| accepts(&self.qa_synthetic, token));
        let shadow_holds = shadow.is_none() || qa_shadow || verify;
        let synthetic_holds = synthetic.is_none() || qa_synthetic;
        (shadow_holds && synthetic_holds).then_some(TestRequest {
            canary: shadow.is_some(),
            qa: qa_shadow || qa_synthetic,
        })
    }
}

/// The accepted tokens and the synthetic accounts, kept up to date from the file.
#[derive(Debug, Default)]
pub struct TestTraffic {
    file: Option<PathBuf>,
    rules: RwLock<Arc<Rules>>,
}

impl TestTraffic {
    /// Reads `file`; without one no token is accepted.
    #[must_use]
    pub fn from_file(file: Option<&Path>) -> Arc<Self> {
        let traffic = Self {
            file: file.map(Path::to_path_buf),
            rules: RwLock::default(),
        };
        traffic.reload();
        Arc::new(traffic)
    }

    /// Reads the file again every `interval` on a thread of its own, which ends with this value.
    /// Without a file there is nothing to read and no thread.
    #[must_use]
    pub fn watch(self: &Arc<Self>, interval: Duration) -> Option<JoinHandle<()>> {
        self.file.as_ref()?;
        let traffic = Arc::downgrade(self);
        Some(std::thread::spawn(move || watch_loop(&traffic, interval)))
    }

    /// Takes over what the file says now.
    pub fn reload(&self) {
        let Some(file) = self.file.as_deref() else {
            return;
        };
        let rules = load_or_none(file);
        if *self.rules() != rules {
            self.replace(rules);
        }
    }

    fn replace(&self, rules: Rules) {
        *self.rules.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(rules);
        tracing::info!("the accepted test tokens and synthetic accounts changed");
    }

    /// Reads the two token headers. An empty header counts as none.
    #[must_use]
    pub fn mark(&self, headers: &HeaderMap) -> Mark {
        let (Ok(shadow), Ok(synthetic)) = (
            token(headers, &SHADOW_HEADER),
            token(headers, &SYNTHETIC_HEADER),
        ) else {
            return Mark::Refused;
        };
        if shadow.is_none() && synthetic.is_none() {
            return Mark::Visitor;
        }
        self.rules()
            .judge(shadow, synthetic)
            .map_or(Mark::Refused, Mark::Test)
    }

    /// Whether `subject` is an account of the synthetic tenant of `service`.
    #[must_use]
    pub fn is_synthetic(&self, service: &ServiceName, subject: &SubjectId) -> bool {
        self.rules()
            .accounts
            .get(service)
            .is_some_and(|accounts| accounts.contains(subject))
    }

    fn rules(&self) -> Arc<Rules> {
        Arc::clone(&self.rules.read().unwrap_or_else(PoisonError::into_inner))
    }
}

fn watch_loop(traffic: &Weak<TestTraffic>, interval: Duration) {
    loop {
        std::thread::sleep(interval);
        let Some(traffic) = traffic.upgrade() else {
            break;
        };
        traffic.reload();
    }
}

/// More than one value in a header that takes one token.
struct Repeated;

/// The one token of the header `name`, if it has one.
fn token<'headers>(
    headers: &'headers HeaderMap,
    name: &HeaderName,
) -> Result<Option<&'headers HeaderValue>, Repeated> {
    let mut values = headers
        .get_all(name)
        .iter()
        .filter(|value| !value.is_empty());
    let first = values.next();
    if values.next().is_some() {
        return Err(Repeated);
    }
    Ok(first)
}

/// Compares the digest of `token` with every accepted one, in a time that does not depend on them.
fn accepts(accepted: &[TokenDigest], token: &HeaderValue) -> bool {
    let presented: TokenDigest = Sha256::digest(token.as_bytes()).into();
    let mut found = false;
    for digest in accepted {
        let difference = digest
            .iter()
            .zip(&presented)
            .fold(0_u8, |difference, (left, right)| {
                black_box(difference | (left ^ right))
            });
        found |= difference == 0;
    }
    found
}

/// The rules of `file`, or none that accept a token when it cannot be used.
fn load_or_none(file: &Path) -> Rules {
    load(file).unwrap_or_else(|problem| {
        let failure =
            DependencyFailure::caused_by("test_traffic.load", Dependency::FileSystem, &problem)
                .or_kind(ErrorKind::InvalidData);
        log_failure!(
            ERROR,
            failure,
            "the test traffic file cannot be used; no test token is accepted"
        );
        Rules::default()
    })
}

fn load(file: &Path) -> Result<Rules, FileProblem> {
    let text = std::fs::read(file).map_err(FileProblem::Unreadable)?;
    let document: Document =
        serde_json::from_slice(&text).map_err(|error| FileProblem::Malformed(error.line()))?;
    Ok(Rules {
        verify_shadow: digests(&document.tokens.verify_shadow)?,
        qa_shadow: digests(&document.tokens.qa_agents_shadow)?,
        qa_synthetic: digests(&document.tokens.qa_agents_synthetic)?,
        accounts: document
            .synthetic_accounts
            .iter()
            .map(|(service, accounts)| {
                let service = ServiceName::new(service).map_err(|_error| FileProblem::Account)?;
                let accounts = accounts
                    .iter()
                    .map(|account| subject(account))
                    .collect::<Result<_, _>>()?;
                Ok((service, accounts))
            })
            .collect::<Result<_, FileProblem>>()?,
    })
}

/// The digests that are set; an empty text is none.
fn digests(written: &Digests) -> Result<Vec<TokenDigest>, FileProblem> {
    [&written.current, &written.previous]
        .into_iter()
        .filter(|text| !text.is_empty())
        .map(|text| digest(text).ok_or(FileProblem::Digest))
        .collect()
}

fn digest(text: &str) -> Option<TokenDigest> {
    let bytes = text
        .as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some(nibble(*high)?.wrapping_shl(4).wrapping_add(nibble(*low)?)),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()?;
    bytes.try_into().ok()
}

const fn nibble(character: u8) -> Option<u8> {
    match character {
        b'0'..=b'9' => Some(character.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(character.wrapping_sub(b'a').wrapping_add(10)),
        _ => None,
    }
}

fn subject(account: &str) -> Result<SubjectId, FileProblem> {
    let (kind, id) = account.split_once(':').ok_or(FileProblem::Account)?;
    SubjectKind::parse(kind)
        .and_then(|kind| SubjectRef::new(kind, id))
        .map(|subject| subject.id().clone())
        .map_err(|_error| FileProblem::Account)
}

#[cfg(test)]
mod tests;
