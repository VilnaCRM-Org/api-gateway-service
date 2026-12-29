//! What makes a database session one that can hold the lease (Story 16.8, FR-16): a session of
//! this process, not one that a connection pooler hands to several clients.
//!
//! A lease is a session-level advisory lock, so it protects nothing when statements of the lease
//! connection reach different backends, or when other clients share its backend. Equal backend ids
//! do not show that: a transaction-mode pooler with one idle backend answers the same id twice.
//! The guard therefore compares what the server says about the client of the session with what the
//! process knows about itself: the address of the pod, and the local ports of its own sockets.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// What the server reports about the session of the lease connection.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub(super) struct Session {
    pub(super) pid: i32,
    /// The value that the replica set when it opened the connection.
    pub(super) marker: Option<String>,
    /// Whether this backend holds the lease.
    pub(super) leased: bool,
    pub(super) client_addr: Option<String>,
    pub(super) client_port: Option<i32>,
}

/// Why a session cannot hold the lease.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(super) enum SessionRefusal {
    /// The pod does not know its address, so nothing can be compared.
    #[error("POD_IP is not set, so the session cannot be told from one of a connection pooler")]
    NoPodIp,
    /// Two statements of the connection saw two sessions.
    #[error("the session changed between two statements: a connection pooler shares it")]
    Changed,
    /// The client that the server sees is another host.
    #[error("the database sees another client address than POD_IP: a pooler or a proxy is between")]
    OtherAddress,
    /// The client that the server sees is another process of this host.
    #[error("the client port the database sees is no socket of this process: a pooler is between")]
    OtherSocket,
    /// The sockets of the process cannot be listed.
    #[error("the sockets of this process cannot be read from /proc")]
    NoProc,
}

/// How strictly a replica judges the session of its lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGuard {
    pod_ip: Option<IpAddr>,
    strict: bool,
    proc_root: PathBuf,
}

impl SessionGuard {
    /// The guard of production: without `pod_ip`, or without a readable `/proc`, the replica
    /// never leads.
    #[must_use]
    pub fn strict(pod_ip: Option<IpAddr>) -> Self {
        Self {
            pod_ip,
            strict: true,
            proc_root: PathBuf::from("/proc"),
        }
    }

    /// The guard of development and tests: what cannot be compared is skipped with a warning.
    #[must_use]
    pub fn lenient(pod_ip: Option<IpAddr>) -> Self {
        Self {
            strict: false,
            ..Self::strict(pod_ip)
        }
    }

    /// The same guard, reading the sockets of the process below `root`.
    #[cfg(test)]
    fn with_proc_root(mut self, root: PathBuf) -> Self {
        self.proc_root = root;
        self
    }

    /// Whether the replica can never lead, whatever the session is.
    pub(super) const fn precondition(&self) -> Result<(), SessionRefusal> {
        if self.strict && self.pod_ip.is_none() {
            return Err(SessionRefusal::NoPodIp);
        }
        Ok(())
    }

    /// What the guard of development cannot compare, when there is something.
    fn skipped(&self) -> Option<&'static str> {
        if self.pod_ip.is_none() {
            return Some("POD_IP is not set");
        }
        own_ports(&self.proc_root)
            .is_err()
            .then_some("/proc is not readable")
    }

    /// Logs what is not compared; called once for each lease taken.
    pub(super) fn report_skipped(&self) {
        if let Some(reason) = self.skipped() {
            log_skipped(reason);
        }
    }

    /// Whether the client that the server sees in `session` is a socket of this process.
    ///
    /// Without the address of the pod, which only the guard of development accepts, nothing is
    /// compared: a database behind a published container port sees the address and the port of the
    /// container runtime.
    pub(super) fn check(&self, session: &Session) -> Result<(), SessionRefusal> {
        self.precondition()?;
        let Some(pod_ip) = self.pod_ip else {
            return Ok(());
        };
        let client = session
            .client_addr
            .as_deref()
            .and_then(|address| address.parse::<IpAddr>().ok());
        if client.map(|client| client.to_canonical()) != Some(pod_ip.to_canonical()) {
            return Err(SessionRefusal::OtherAddress);
        }
        match own_ports(&self.proc_root) {
            Ok(ports) => session
                .client_port
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| ports.contains(port))
                .map(|_port| ())
                .ok_or(SessionRefusal::OtherSocket),
            Err(_unreadable) if self.strict => Err(SessionRefusal::NoProc),
            Err(_unreadable) => Ok(()),
        }
    }
}

/// Logged when the checks of the session are left out.
const NOT_CHECKED: &str = "the session of the singleton lease is not checked against this process";

fn log_skipped(reason: &'static str) {
    tracing::warn!(reason, "{NOT_CHECKED}");
}

/// The local ports of the TCP sockets that this process has open to other hosts.
fn own_ports(proc_root: &Path) -> io::Result<HashSet<u16>> {
    let own = proc_root.join("self");
    let sockets = own_sockets(&own.join("fd"))?;
    let mut table = fs::read_to_string(own.join("net/tcp"))?;
    // A kernel without IPv6 has no such table.
    // log-policy: a kernel without IPv6 has no such file
    table.push_str(&fs::read_to_string(own.join("net/tcp6")).unwrap_or_default());
    Ok(table
        .lines()
        .filter_map(connection_of)
        .filter(|(_port, inode)| sockets.contains(*inode))
        .map(|(port, _inode)| port)
        .collect())
}

/// The inodes of the sockets among the descriptors in `directory`.
fn own_sockets(directory: &Path) -> io::Result<HashSet<String>> {
    Ok(fs::read_dir(directory)?
        .filter_map(Result::ok)
        // log-policy: a descriptor may close while the list is read
        .filter_map(|entry| fs::read_link(entry.path()).ok())
        .filter_map(|target| {
            target
                .to_str()?
                .strip_prefix("socket:[")?
                .strip_suffix(']')
                .map(str::to_owned)
        })
        .collect())
}

/// The state of an established connection in the kernel's table.
const ESTABLISHED: &str = "01";

/// The local port and the inode of a line of the kernel's TCP table that is an established
/// connection to another host. A connection over the loopback interface is left out: it leads to
/// a neighbour in the pod, such as a pooler, and never to the database.
fn connection_of(line: &str) -> Option<(u16, &str)> {
    let mut columns = line.split_whitespace();
    let (_address, port) = columns.nth(1)?.rsplit_once(':')?;
    let (remote, _port) = columns.next()?.rsplit_once(':')?;
    let state = columns.next()?;
    let inode = columns.nth(5)?;
    let connected = state == ESTABLISHED && !is_loopback(remote);
    connected
        .then(|| u16::from_str_radix(port, 16).ok())
        .flatten()
        .map(|port| (port, inode))
}

/// Whether the hexadecimal address of the table is a loopback address. The kernel prints 32-bit
/// words in the byte order of the host, which is little-endian on every platform of the image.
fn is_loopback(address: &str) -> bool {
    const LOOPBACK_V6: &str = "00000000000000000000000001000000";
    const MAPPED: &str = "0000000000000000FFFF0000";
    let v4 = address.strip_prefix(MAPPED).unwrap_or(address);
    address == LOOPBACK_V6 || (v4.len() == 8 && v4.ends_with("7F"))
}

#[cfg(test)]
mod tests;
