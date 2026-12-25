//! `PgLeaseLeadership` (FR-6 of #23): the replica that holds the lease leads every batch until it
//! loses the lease, a second replica stays a follower meanwhile, and a lease that ends with its
//! connection passes to the other replica at its next batch.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use iam_domain::{LeaderBatch, Leadership, SingletonLeadership, SingletonTask};
use iam_infrastructure::{PgLeaseLeadership, SessionGuard};
use shared_infrastructure::persistence::MIGRATOR;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use test_support::log::LogRecorder;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tracing::Level;

const TASK: SingletonTask = SingletonTask::new("test-sticky", 7_201);
const LEASE: i64 = 7_202;

fn lease_over(pool: PgPool) -> PgLeaseLeadership {
    PgLeaseLeadership::new(pool, LEASE, SessionGuard::lenient(None))
}

async fn led(leadership: &PgLeaseLeadership) -> Box<dyn LeaderBatch> {
    match leadership.begin(&TASK).await.unwrap() {
        Leadership::Leader(batch) => batch,
        Leadership::Follower => panic!("the batch must be led"),
    }
}

async fn follows(leadership: &PgLeaseLeadership) -> bool {
    matches!(leadership.begin(&TASK).await.unwrap(), Leadership::Follower)
}

/// Ends the backend that holds the session lock `LEASE` in the database of the test, as a lost
/// connection would; `pg_locks` lists the locks of every database.
async fn terminate_lease_backend(pool: &PgPool) {
    let ended: bool = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_locks
        WHERE locktype = 'advisory' AND objid = $1::bigint::oid AND objsubid = 1 AND granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .bind(LEASE)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(ended);
}

/// Waits until the server dropped the lease of the terminated backend.
async fn lease_freed(pool: &PgPool) {
    let freed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let held: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks
                WHERE locktype = 'advisory' AND objid = $1::bigint::oid AND objsubid = 1
                    AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
            )
            .bind(LEASE)
            .fetch_one(pool)
            .await
            .unwrap();
            if !held {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(freed.is_ok(), "the lease was never freed");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_holder_of_the_lease_leads_every_batch_and_the_other_replica_never_does(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool);

    for _ in 0..20 {
        led(&first).await.commit().await.unwrap();
        assert!(follows(&second).await);
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_released_lease_passes_to_the_other_replica_at_its_next_batch(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();
    assert!(follows(&second).await);

    first.release_lease().await.unwrap();
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
    assert!(follows(&first).await);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn releasing_a_lease_that_was_never_taken_does_nothing(pool: PgPool) {
    let leadership = lease_over(pool);

    leadership.release_lease().await.unwrap();

    led(&leadership).await.rollback().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_dropped_leadership_frees_the_lease(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();

    drop(first);
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_lease_ended_by_the_server_ends_the_leadership_at_the_next_batch(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();

    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;

    assert!(follows(&first).await);
    led(&second).await.commit().await.unwrap();
    assert!(follows(&first).await);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_follower_whose_lease_connection_ended_connects_again(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();
    assert!(follows(&second).await);
    let backend: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_stat_activity
        WHERE datname = current_database() AND pid <> pg_backend_pid()
            AND pid NOT IN (SELECT pid FROM pg_locks WHERE locktype = 'advisory')
            AND query LIKE 'SELECT pg_try_advisory_lock%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let ended: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(backend)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(ended);

    assert!(second.begin(&TASK).await.is_err());
    first.release_lease().await.unwrap();
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_batch_of_the_previous_holder_that_still_runs_makes_the_new_holder_skip(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool.clone());
    let running = led(&first).await;
    first.release_lease().await.unwrap();
    lease_freed(&pool).await;

    assert!(follows(&second).await);

    running.commit().await.unwrap();
    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_database_that_cannot_be_reached_fails_the_batch(pool: PgPool) {
    let options = (*pool.connect_options()).clone().port(1);
    let unreachable = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy_with(options);
    let leadership = lease_over(unreachable);

    assert!(leadership.begin(&TASK).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_lease_given_up_through_the_port_passes_to_the_other_replica(pool: PgPool) {
    let first = lease_over(pool.clone());
    let second = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();

    SingletonLeadership::release(&first).await;
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn giving_up_a_lease_whose_connection_the_server_ended_still_frees_the_slot(pool: PgPool) {
    let first = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();
    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;

    SingletonLeadership::release(&first).await;

    led(&first).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn taking_and_losing_the_lease_are_logged_with_its_key(pool: PgPool) {
    let (recorder, _guard) = LogRecorder::install();
    let first = lease_over(pool.clone());
    led(&first).await.commit().await.unwrap();
    led(&first).await.commit().await.unwrap();

    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;
    assert!(follows(&first).await);

    let lease_lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .filter(|line| line.message.contains("singleton lease"))
        .collect();
    let messages: Vec<_> = lease_lines
        .iter()
        .map(|line| line.message.as_str())
        .collect();
    assert_eq!(
        messages,
        [
            "the session of the singleton lease is not checked against this process",
            "this replica took the singleton lease",
            "this replica lost the singleton lease",
        ]
    );
    assert_eq!(lease_lines[0].level, Level::WARN);
    assert_eq!(lease_lines[1].level, Level::INFO);
    assert_eq!(lease_lines[2].level, Level::WARN);
    let key = LEASE.to_string();
    assert!(
        lease_lines
            .iter()
            .skip(1)
            .all(|line| line.field("lease_key") == Some(key.as_str()))
    );
}

/// A pool to the server itself, past any published port, and the address the server sees it from.
async fn direct(pool: &PgPool) -> (PgPool, IpAddr) {
    let (address, port): (String, i32) =
        sqlx::query_as("SELECT host(inet_server_addr()), inet_server_port()")
            .fetch_one(pool)
            .await
            .unwrap();
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .host(&address)
        .port(u16::try_from(port).unwrap());
    let direct = PgPoolOptions::new().connect_with(options).await.unwrap();
    let client: String = sqlx::query_scalar("SELECT host(inet_client_addr())")
        .fetch_one(&direct)
        .await
        .unwrap();
    (direct, client.parse().unwrap())
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_direct_session_from_the_pod_address_leads_with_the_guard_of_production(pool: PgPool) {
    let (direct, address) = direct(&pool).await;
    let replica = PgLeaseLeadership::new(direct, LEASE, SessionGuard::strict(Some(address)));

    for _batch in 0..3 {
        led(&replica).await.commit().await.unwrap();
    }

    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;
    assert!(follows(&replica).await);
    led(&replica).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_session_that_the_server_sees_from_another_address_never_leads(pool: PgPool) {
    let (direct, _address) = direct(&pool).await;
    let elsewhere = SessionGuard::strict(Some(IpAddr::from([192, 0, 2, 1])));
    let replica = PgLeaseLeadership::new(direct, LEASE, elsewhere);
    let (recorder, _guard) = LogRecorder::install();

    assert!(follows(&replica).await);
    assert!(follows(&replica).await);

    lease_freed(&pool).await;
    let errors: Vec<_> = recorder
        .lines()
        .into_iter()
        .filter(|line| line.level == Level::ERROR)
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].message,
        "this replica does not take the singleton lease: it needs a direct database session"
    );
    assert!(errors[0].field("reason").unwrap().contains("POD_IP"));
    led(&lease_over(pool)).await.commit().await.unwrap();
}

/// The function stands in for a transaction pooler: the statement after the lock meets a session
/// with the marker of another client.
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_session_that_changes_after_the_lock_frees_the_lease_and_never_leads(pool: PgPool) {
    for statement in [
        "CREATE SCHEMA pooler",
        "CREATE FUNCTION pooler.pg_try_advisory_lock(key bigint) RETURNS boolean LANGUAGE sql AS $$
             SELECT set_config('iam.lease_marker', 'another client', false) IS NOT NULL
                 AND pg_catalog.pg_try_advisory_lock(key) $$",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .options([("search_path", "pooler,pg_catalog,public")]);
    let pooled = PgPoolOptions::new().connect_with(options).await.unwrap();
    let replica = lease_over(pooled);
    let (recorder, _guard) = LogRecorder::install();

    assert!(follows(&replica).await);

    let levels: Vec<Level> = recorder.lines().iter().map(|line| line.level).collect();
    assert_eq!(
        levels
            .iter()
            .filter(|&&level| level == Level::ERROR)
            .count(),
        1
    );
    assert!(!levels.contains(&Level::WARN));
    led(&lease_over(pool)).await.commit().await.unwrap();
}

#[tokio::test]
async fn production_without_the_pod_address_never_leads_and_opens_no_connection() {
    let unreachable = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://nobody:none@127.0.0.1:1/none")
        .unwrap();
    let replica = PgLeaseLeadership::new(unreachable, LEASE, SessionGuard::strict(None));
    let (recorder, _guard) = LogRecorder::install();

    assert!(follows(&replica).await);

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0]
            .field("reason")
            .unwrap()
            .starts_with("POD_IP is not set")
    );
}

/// A proxy between a pool and the server. Dropping it closes every connection.
struct Proxy {
    relay: Relay,
    _accepting: JoinSet<()>,
}

impl Proxy {
    #[expect(
        clippy::disallowed_methods,
        reason = "the test owns the proxy that breaks its connections"
    )]
    async fn before(pool: &PgPool) -> (PgPool, Self) {
        let options = pool.connect_options().as_ref().clone();
        let relay = Relay {
            server: (options.get_host().to_owned(), options.get_port()),
            cut: watch::Sender::new(()),
            closed: Arc::new(Semaphore::new(0)),
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut accepting = JoinSet::new();
        accepting.spawn(relay.clone().accept(listener));
        let options = options.host("127.0.0.1").port(port);
        let proxied = PgPoolOptions::new().connect_with(options).await.unwrap();
        let proxy = Self {
            relay,
            _accepting: accepting,
        };
        (proxied, proxy)
    }

    /// Closes the `open` connections on the side of the pool only: the server keeps their sessions
    /// and locks until the proxy is dropped. Later connections pass.
    async fn cut(&self, open: u32) {
        self.relay.cut.send(()).unwrap();
        tokio::time::timeout(
            Duration::from_secs(10),
            self.relay.closed.acquire_many(open),
        )
        .await
        .unwrap()
        .unwrap()
        .forget();
    }
}

/// What the proxy does with its connections.
#[derive(Clone)]
struct Relay {
    server: (String, u16),
    cut: watch::Sender<()>,
    closed: Arc<Semaphore>,
}

impl Relay {
    /// Serves every connection; the end of this future ends them all.
    async fn accept(self, listener: TcpListener) {
        let mut connections = JoinSet::new();
        while let Ok((client, _peer)) = listener.accept().await {
            connections.spawn(self.clone().copy(client));
        }
    }

    /// Copies between the pool and the server until the pool leaves or the first cut; then it
    /// closes the side of the pool and keeps the side of the server open.
    #[expect(
        clippy::disallowed_methods,
        reason = "the test owns the proxy that breaks its connections"
    )]
    async fn copy(self, mut client: TcpStream) {
        let mut cut = self.cut.subscribe();
        let mut backend = TcpStream::connect(&self.server).await.unwrap();
        tokio::select! {
            _copied = copy_bidirectional(&mut client, &mut backend) => return,
            _cut = cut.changed() => drop(client),
        }
        self.closed.add_permits(1);
        std::future::pending::<()>().await;
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_broken_lease_connection_ends_the_leadership_while_the_server_still_holds_the_lock(
    pool: PgPool,
) {
    let (proxied, proxy) = Proxy::before(&pool).await;
    let replica = lease_over(proxied);
    led(&replica).await.commit().await.unwrap();
    let (recorder, _guard) = LogRecorder::install();

    // The connection of the lease and the one of the batch.
    proxy.cut(2).await;

    assert!(follows(&replica).await);
    assert!(
        recorder
            .lines()
            .iter()
            .any(|line| line.message == "this replica lost the singleton lease")
    );
    // The backend of the broken connection still has the lock, so nobody leads yet.
    let other = lease_over(pool.clone());
    assert!(follows(&other).await);
    drop(proxy);
    lease_freed(&pool).await;
    led(&other).await.commit().await.unwrap();
}
