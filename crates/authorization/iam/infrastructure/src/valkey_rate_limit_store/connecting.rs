//! Opening the connection of the store, apart from the calls that wait for it.
//!
//! A call without a cached connection joins the one attempt that runs in a task of its own, or
//! starts it. The application drops a call after `RATE_LIMIT_STORE_TIMEOUT`, which is shorter than
//! opening a connection can take; the attempt runs on, caches what it opens, and a later call
//! finds it. An attempt that has ended is forgotten, so the call after a failed one tries again.
//!
//! The task and the timer are those of `hyper-util`, and the waiting calls are woken by their
//! wakers: the infrastructure layer has no direct dependency on an async runtime.

use std::future::poll_fn;
use std::io::{Error, ErrorKind};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use hyper::rt::{Executor as _, Timer as _};
use hyper_util::rt::{TokioExecutor, TokioTimer};
use redis::{RedisError, RedisResult};

use super::ConnectionSlot;

/// The longest one attempt may take as a whole, above the connect and response timeouts of the
/// connection, so that an attempt which never finishes cannot keep later calls from trying again.
/// It also bounds how long the task of an attempt outlives a store that is dropped.
const ATTEMPT_LIMIT: Duration = Duration::from_secs(5);

/// The longest a call that nobody drops waits for an attempt. It only backs up the wake-up of the
/// attempt, and is above [`ATTEMPT_LIMIT`] so that the attempt ends first.
const WAIT_LIMIT: Duration = Duration::from_secs(6);

/// What an attempt gave: the connection with its generation, or the error that every call which
/// waited for it shares.
pub(super) type Opened<C> = Result<(u64, C), Arc<RedisError>>;

/// How far an attempt is.
enum Progress<C> {
    /// It runs, and these calls wait for it.
    Running(Vec<Waker>),
    Ended(Opened<C>),
}

/// One attempt as the calls that wait for it share it.
struct Attempt<C>(Mutex<Progress<C>>);

impl<C: Clone> Attempt<C> {
    fn progress(&self) -> MutexGuard<'_, Progress<C>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The outcome once the attempt has ended; until then the caller is woken when it does.
    fn poll(&self, context: &Context<'_>) -> Poll<Opened<C>> {
        match &mut *self.progress() {
            Progress::Running(waiting) => {
                waiting.push(context.waker().clone());
                Poll::Pending
            }
            Progress::Ended(opened) => Poll::Ready(opened.clone()),
        }
    }
}

/// The cached connection and the attempt that is opening one.
pub(super) struct Connecting<C> {
    /// Read without a lock by every call that finds a connection cached.
    pub(super) slot: ConnectionSlot<C>,
    /// The attempt that runs now. Its lock is never held across an await.
    current: Mutex<Option<Arc<Attempt<C>>>>,
}

impl<C: Clone + Send + Sync + 'static> Connecting<C> {
    pub(super) fn empty() -> Self {
        Self {
            slot: ConnectionSlot::empty(),
            current: Mutex::new(None),
        }
    }

    /// The cached connection, or the outcome of the attempt that runs now; `open` is called only
    /// when this call has to start one.
    pub(super) async fn connected<F>(self: &Arc<Self>, open: impl FnOnce() -> F) -> Opened<C>
    where
        F: Future<Output = RedisResult<C>> + Send + 'static,
    {
        if let Some(cached) = self.slot.cached() {
            return Ok(cached);
        }
        let attempt = self.join(open);
        within(WAIT_LIMIT, poll_fn(|context| attempt.poll(context)))
            .await
            .and_then(std::convert::identity)
    }

    /// The attempt to wait for: the one that runs, else a new one. A connection that was cached
    /// since the caller looked is answered as an attempt that has ended.
    fn join<F>(self: &Arc<Self>, open: impl FnOnce() -> F) -> Arc<Attempt<C>>
    where
        F: Future<Output = RedisResult<C>> + Send + 'static,
    {
        let mut current = self.current();
        if let Some(cached) = self.slot.cached() {
            return Arc::new(Attempt(Mutex::new(Progress::Ended(Ok(cached)))));
        }
        if let Some(running) = current.as_ref() {
            return Arc::clone(running);
        }
        let attempt = Arc::new(Attempt(Mutex::new(Progress::Running(Vec::new()))));
        *current = Some(Arc::clone(&attempt));
        drop(current);
        let ending = Ending {
            connecting: Arc::clone(self),
            attempt: Arc::clone(&attempt),
        };
        TokioExecutor::new().execute(run(ending, open()));
        attempt
    }

    /// Ends `attempt` if it still runs: caches its connection, forgets it and returns the calls
    /// to wake. All under the lock of the current attempt, so no call can start a second one in
    /// between.
    fn publish(&self, attempt: &Attempt<C>, opened: Result<C, Arc<RedisError>>) -> Vec<Waker> {
        let mut current = self.current();
        let mut progress = attempt.progress();
        let Progress::Running(waiting) = &mut *progress else {
            return Vec::new();
        };
        let waiting = std::mem::take(waiting);
        let opened = opened.map(|connection| (self.slot.store(connection.clone()), connection));
        *progress = Progress::Ended(opened);
        drop(progress);
        *current = None;
        drop(current);
        waiting
    }

    fn current(&self) -> MutexGuard<'_, Option<Arc<Attempt<C>>>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Held by the task of an attempt. When the task ends without an outcome, because it panicked or
/// the runtime stopped it, dropping this ends the attempt with an error.
struct Ending<C: Clone + Send + Sync + 'static> {
    connecting: Arc<Connecting<C>>,
    attempt: Arc<Attempt<C>>,
}

impl<C: Clone + Send + Sync + 'static> Ending<C> {
    /// The first outcome of the attempt counts; a later one changes nothing.
    fn end(&self, opened: Result<C, Arc<RedisError>>) {
        let waiting = self.connecting.publish(&self.attempt, opened);
        waiting.into_iter().for_each(Waker::wake);
    }
}

impl<C: Clone + Send + Sync + 'static> Drop for Ending<C> {
    fn drop(&mut self) {
        self.end(Err(failed(ErrorKind::Other, "ended without an answer")));
    }
}

/// The task of one attempt.
async fn run<C, F>(ending: Ending<C>, open: F)
where
    C: Clone + Send + Sync + 'static,
    F: Future<Output = RedisResult<C>> + Send,
{
    let opened = within(ATTEMPT_LIMIT, open)
        .await
        .and_then(|fresh| fresh.map_err(Arc::new));
    ending.end(opened);
}

/// What `work` gives, unless it takes longer than `limit`.
async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> Result<T, Arc<RedisError>> {
    let mut work = pin!(work);
    let mut limit = TokioTimer::new().sleep(limit);
    poll_fn(|context| {
        if let Poll::Ready(done) = work.as_mut().poll(context) {
            return Poll::Ready(Ok(done));
        }
        let elapsed = limit.as_mut().poll(context);
        elapsed.map(|()| Err(failed(ErrorKind::TimedOut, "passed its limit")))
    })
    .await
}

/// The error of an attempt that gave no answer of its own.
fn failed(kind: ErrorKind, what: &str) -> Arc<RedisError> {
    let text = format!("the attempt to open a connection {what}");
    Arc::new(RedisError::from(Error::new(kind, text)))
}

#[cfg(test)]
mod tests;
