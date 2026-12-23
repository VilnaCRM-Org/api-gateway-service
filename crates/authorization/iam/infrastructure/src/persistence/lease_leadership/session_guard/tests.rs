use std::fs;
use std::net::IpAddr;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rstest::rstest;
use test_support::log::LogRecorder;
use tracing::Level;

use super::{Session, SessionGuard, SessionRefusal, connection_of};

static SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// A `/proc` of a process with the sockets 900 to 902.
struct Proc(PathBuf);

impl Proc {
    fn new(tcp: &str, tcp6: Option<&str>) -> Self {
        let number = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("lease-proc-{}-{number}", std::process::id()));
        fs::create_dir_all(root.join("self/fd")).unwrap();
        fs::create_dir_all(root.join("self/net")).unwrap();
        for (descriptor, target) in [
            ("3", "socket:[900]"),
            ("4", "socket:[901]"),
            ("5", "socket:[902]"),
            ("6", "/dev/null"),
        ] {
            symlink(target, root.join("self/fd").join(descriptor)).unwrap();
        }
        fs::write(root.join("self/net/tcp"), tcp).unwrap();
        if let Some(tcp6) = tcp6 {
            fs::write(root.join("self/net/tcp6"), tcp6).unwrap();
        }
        Self(root)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // A directory that cannot be removed is left to the cleanup of the operating system.
        let _removed = fs::remove_dir_all(&self.0);
    }
}

/// A line of the table: local `10.42.0.5:<port>`, the remote address, the state and the inode.
fn line(port: u16, remote: &str, state: &str, inode: u32) -> String {
    format!(
        "   0: 05002A0A:{port:04X} {remote}:1538 {state} 00000000:00000000 02:000005A0 00000000 \
         1000        0 {inode} 2 0000000000000000 20 4 30 10 -1\n"
    )
}

const DATABASE: &str = "07002A0A";
const POD_IP: &str = "10.42.0.5";

fn pod_ip() -> IpAddr {
    POD_IP.parse().unwrap()
}

fn session(address: Option<&str>, port: Option<i32>) -> Session {
    Session {
        pid: 77,
        marker: Some("marker".to_owned()),
        leased: true,
        client_addr: address.map(str::to_owned),
        client_port: port,
    }
}

#[test]
fn a_session_of_an_own_socket_from_the_pod_address_is_accepted() {
    let table = line(40_000, DATABASE, "01", 900);
    let proc = Proc::new(&table, None);
    let guard = SessionGuard::strict(Some(pod_ip())).with_proc_root(proc.path().to_owned());

    assert_eq!(guard.check(&session(Some(POD_IP), Some(40_000))), Ok(()));
}

#[test]
fn a_socket_of_the_ipv6_table_counts_as_well() {
    let table = "   1: 0000000000000000FFFF000005002A0A:9C41 0000000000000000FFFF000007002A0A:1538 \
                 01 00000000:00000000 00:00000000 00000000 1000 0 901 1 0 20 4 30 10 -1\n";
    let proc = Proc::new("", Some(table));
    let guard = SessionGuard::strict(Some(pod_ip())).with_proc_root(proc.path().to_owned());

    assert_eq!(guard.check(&session(Some(POD_IP), Some(40_001))), Ok(()));
}

#[rstest]
#[case::another_host(Some("10.42.0.99"), Some(40_000), SessionRefusal::OtherAddress)]
#[case::a_unix_socket(None, None, SessionRefusal::OtherAddress)]
#[case::another_process(Some(POD_IP), Some(40_002), SessionRefusal::OtherSocket)]
#[case::no_socket(Some(POD_IP), Some(50_000), SessionRefusal::OtherSocket)]
#[case::no_port(Some(POD_IP), None, SessionRefusal::OtherSocket)]
#[case::the_way_to_a_neighbour(Some(POD_IP), Some(40_003), SessionRefusal::OtherSocket)]
#[case::a_closed_one(Some(POD_IP), Some(40_004), SessionRefusal::OtherSocket)]
fn a_session_of_another_client_is_refused(
    #[case] address: Option<&str>,
    #[case] port: Option<i32>,
    #[case] refusal: SessionRefusal,
) {
    let table = [
        line(40_000, DATABASE, "01", 900),
        line(40_002, DATABASE, "01", 555),
        line(40_003, "0100007F", "01", 901),
        line(40_004, DATABASE, "06", 902),
    ]
    .concat();
    let proc = Proc::new(&table, None);

    for guard in [
        SessionGuard::strict(Some(pod_ip())),
        SessionGuard::lenient(Some(pod_ip())),
    ] {
        let guard = guard.with_proc_root(proc.path().to_owned());
        assert_eq!(guard.check(&session(address, port)), Err(refusal.clone()));
    }
}

#[test]
fn production_refuses_what_it_cannot_compare() {
    let missing = PathBuf::from("/nonexistent");
    let nameless = SessionGuard::strict(None);
    let blind = SessionGuard::strict(Some(pod_ip())).with_proc_root(missing);

    assert_eq!(nameless.precondition(), Err(SessionRefusal::NoPodIp));
    assert_eq!(
        nameless.check(&session(Some(POD_IP), Some(40_000))),
        Err(SessionRefusal::NoPodIp)
    );
    assert_eq!(blind.precondition(), Ok(()));
    assert_eq!(
        blind.check(&session(Some(POD_IP), Some(40_000))),
        Err(SessionRefusal::NoProc)
    );
}

#[test]
fn development_skips_what_it_cannot_compare_with_a_warning() {
    let nameless = SessionGuard::lenient(None);
    let blind = SessionGuard::lenient(Some(pod_ip())).with_proc_root(PathBuf::from("/nonexistent"));
    let (recorder, _guard) = LogRecorder::install();

    assert_eq!(nameless.precondition(), Ok(()));
    assert_eq!(nameless.check(&session(Some("172.18.0.1"), None)), Ok(()));
    assert_eq!(blind.check(&session(Some(POD_IP), Some(1))), Ok(()));
    nameless.report_skipped();
    blind.report_skipped();
    SessionGuard::lenient(Some(pod_ip())).report_skipped();

    let lines = recorder.lines();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|line| line.level == Level::WARN));
    assert_eq!(lines[0].field("reason"), Some("POD_IP is not set"));
    assert_eq!(lines[1].field("reason"), Some("/proc is not readable"));
}

#[rstest]
#[case("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid")]
#[case("")]
#[case("0: 05002A0A:9C40")]
fn a_line_that_is_no_connection_is_skipped(#[case] text: &str) {
    assert_eq!(connection_of(text), None);
}

#[rstest]
#[case("0100007F", false)]
#[case("00000000000000000000000001000000", false)]
#[case("0000000000000000FFFF00000100007F", false)]
#[case("0100007E", true)]
#[case("000080FE00000000000000000000007F", true)]
fn a_connection_over_loopback_is_no_connection_to_the_database(
    #[case] remote: &str,
    #[case] counts: bool,
) {
    let text = line(40_000, remote, "01", 900);

    assert_eq!(connection_of(&text), counts.then_some((40_000, "900")));
}
