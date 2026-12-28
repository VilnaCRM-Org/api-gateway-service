//! Asks a few replica brokers at once without a runtime of its own, and stops waiting as soon as
//! enough of them answered: the majority is what proves the epoch, so a broker that hangs must not
//! make the proof older.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll};

/// A question to one broker: its answer, or `None` when it has none to give.
pub(super) type Ask<T> = Pin<Box<dyn Future<Output = Option<T>> + Send>>;

/// The questions that were still open when enough answers had come. They are carried on, never
/// dropped, so that each reader closes its connections; their answers are discarded.
pub(super) type Late<T> = Vec<Ask<T>>;

/// Polls `asks` until `needed` of them answered or none is open; the answers come in the order in
/// which they arrived. The questions of `late` are carried on in the meantime and never waited
/// for. Returns the answers and every question that is still open.
pub(super) async fn first_answers<T>(
    asks: Vec<Ask<T>>,
    needed: usize,
    mut late: Late<T>,
) -> (Vec<T>, Late<T>) {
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
fn advance<T>(asks: &mut Vec<Ask<T>>, context: &mut Context<'_>) -> Vec<T> {
    let mut answers = Vec::new();
    asks.retain_mut(|ask| match ask.as_mut().poll(context) {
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
