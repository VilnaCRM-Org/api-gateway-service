//! Which files the gate reads, the lists of field names and the values of the deployment.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::statement::text_of;
use super::{Failure, Finding, Rule};

/// The list that every service shares.
const COMMON: (&str, &str) = ("crates/shared/logging/src/fields.rs", "COMMON");

/// The list of the service.
const SERVICE: (&str, &str) = ("crates/service/src/telemetry/fields.rs", "SERVICE");

/// The file that defines `log_failure!`, whose body is no log statement of the service.
const HELPER: &str = "crates/shared/logging/src/failure.rs";

/// The keys of the values that hold log levels.
const LEVEL_KEYS: [&str; 3] = ["LOG_LEVEL", "RUST_LOG", "logLevel"];

/// The levels that only `APP_ENV=dev` admits.
const DEBUG_LEVELS: [&str; 2] = ["debug", "trace"];

/// How a file is checked.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Scope {
    /// The path relative to the root.
    pub(super) name: String,
    /// Whether the file talks to a dependency, so that a dropped cause is lost for good.
    pub(super) loses_causes: bool,
}

/// The text of `path`.
pub(super) fn read(path: &Path) -> Result<String, Failure> {
    fs::read_to_string(path).map_err(|source| Failure::Read {
        path: path.to_owned(),
        source,
    })
}

/// The names of both lists.
pub(super) fn fields(root: &Path) -> Result<BTreeSet<String>, Failure> {
    let mut names = BTreeSet::new();
    for (file, list) in [COMMON, SERVICE] {
        let path = root.join(file);
        let tokens: TokenStream = read(&path)?.parse().map_err(|source| Failure::Tokens {
            path: path.clone(),
            source,
        })?;
        let tokens: Vec<_> = tokens.into_iter().collect();
        names.extend(listed(&tokens, list).ok_or(Failure::NoList { path, name: list })?);
    }
    Ok(names)
}

/// The texts of the array after `<list> … =`.
fn listed(tokens: &[TokenTree], list: &str) -> Option<Vec<String>> {
    tokens
        .iter()
        .skip_while(|token| !matches!(token, TokenTree::Ident(name) if name == list))
        .skip_while(|token| !matches!(token, TokenTree::Punct(sign) if sign.as_char() == '='))
        .find_map(|token| match token {
            TokenTree::Group(array) if array.delimiter() == Delimiter::Bracket => Some(
                array
                    .stream()
                    .into_iter()
                    .filter_map(|item| text_of(&item))
                    .collect(),
            ),
            TokenTree::Group(_)
            | TokenTree::Ident(_)
            | TokenTree::Punct(_)
            | TokenTree::Literal(_) => None,
        })
}

/// The Rust files of production code.
pub(super) fn sources(root: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut found = Vec::new();
    walk(&root.join("crates"), &mut found)?;
    let helper = root.join(HELPER);
    found.retain(|path| is_production(path) && *path != helper);
    found.sort();
    Ok(found)
}

fn is_production(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
        && path.file_name().is_some_and(|name| name != "tests.rs")
        && !path.components().any(|part| part.as_os_str() == "tests")
}

/// The files that give a deployment its variables; none when there is no `deploy` directory.
pub(super) fn values(root: &Path) -> Result<Vec<PathBuf>, Failure> {
    let directory = root.join("deploy");
    let mut found = Vec::new();
    if directory.is_dir() {
        walk(&directory, &mut found)?;
    }
    found.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "yaml" || extension == "yml")
    });
    found.sort();
    Ok(found)
}

fn walk(directory: &Path, found: &mut Vec<PathBuf>) -> Result<(), Failure> {
    let unreadable = |source| Failure::Read {
        path: directory.to_owned(),
        source,
    };
    for entry in fs::read_dir(directory).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        if path.is_dir() {
            walk(&path, found)?;
        } else {
            found.push(path);
        }
    }
    Ok(())
}

/// How the file at `path` is checked.
pub(super) fn scope(root: &Path, path: &Path) -> Scope {
    let name = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    Scope {
        loses_causes: name.contains("/infrastructure/src/")
            || name.starts_with("crates/service/src/"),
        name,
    }
}

/// The log levels `debug` and `trace` in the values of a deployment, on the line of the key or, for
/// a list of `name` and `value`, on the next one.
pub(super) fn debug_levels(text: &str) -> Vec<Finding> {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default())
        .collect();
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let (key, after) = LEVEL_KEYS
                .iter()
                .find_map(|key| line.split_once(key).map(|(_, after)| (*key, after)))?;
            let next = lines
                .get(index.saturating_add(1))
                .filter(|next| next.trim_start().starts_with("value:"));
            let set = [after, next.copied().unwrap_or_default()].join(" ");
            is_debug(&set).then(|| Finding::new(index.saturating_add(1), Rule::DebugLevel, key))
        })
        .collect()
}

fn is_debug(set: &str) -> bool {
    set.split(|character: char| !character.is_ascii_alphanumeric())
        .any(|word| {
            DEBUG_LEVELS
                .iter()
                .any(|level| word.eq_ignore_ascii_case(level))
        })
}

#[cfg(test)]
mod tests;
