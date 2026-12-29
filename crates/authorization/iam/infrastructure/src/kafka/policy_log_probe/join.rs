//! Asks a few replica brokers at once without a runtime of its own, and stops waiting as soon as
//! enough of them answered: the majority is what proves the epoch, so a broker that hangs must not
//! make the proof older.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll};

/// A question to one broker: its answer, or `None` when it has none to give.
pub(super) type Ask<T> = Pin<Box<dyn Future<Output = Option<T>> + Send>>;

/// Questions, each with the broker it goes to.
pub(super) type Asks<T> = Vec<(i32, Ask<T>)>;

/// How many late questions one broker may have. The slowest of the brokers often has one open for
/// a moment when the next probe starts, which must not cost that probe its answer; a broker with
/// two hangs and is not asked again until one of them has ended.
const MAX_LATE: usize = 2;

/// Whether `broker` has so many questions of `late` open that it is not asked again.
pub(super) fn hangs<T>(late: &Asks<T>, broker: i32) -> bool {
    late.iter().filter(|(asked, _ask)| *asked == broker).count() >= MAX_LATE
}

/// Polls `asks` until `needed` of them answered or none is open; the answers come in the order in
/// which they arrived. The questions of `late`, which were still open when an earlier probe had
/// enough answers, are carried on in the meantime, so that each reader closes its connections;
/// they are never waited for and their answers are discarded. Returns the answers and every
/// question that is still open.
pub(super) async fn first_answers<T>(
    asks: Asks<T>,
    needed: usize,
    mut late: Asks<T>,
) -> (Vec<T>, Asks<T>) {
    let mut open = asks;
    let mut answers = Vec::new();
    poll_fn(|context| {
        let _discarded = advance(&mut late, context);
        answers.extend(advance(&mut open, context));
        if answers.len() >= needed || open.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    late.append(&mut open);
    (answers, late)
}

/// Polls every question once, removes the finished ones and returns their answers.
fn advance<T>(asks: &mut Asks<T>, context: &mut Context<'_>) -> Vec<T> {
    let mut answers = Vec::new();
    asks.retain_mut(|(_broker, ask)| match ask.as_mut().poll(context) {
        Poll::Ready(answer) => {
            answers.extend(answer);
            false
        }
        Poll::Pending => true,
    });
    answers
}

#[cfg(test)]
mod tests;
