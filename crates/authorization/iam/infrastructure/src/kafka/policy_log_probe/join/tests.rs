use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::Instant;

use super::{Ask, Asks, hangs};

/// How long the answers may take. Every test that asks somebody stops the clock, so a wait that
/// misses its end fails at once instead of hanging.
const BOUND: Duration = Duration::from_secs(60);

async fn first_answers(asks: Asks<u32>, needed: usize, late: Asks<u32>) -> (Vec<u32>, Asks<u32>) {
    tokio::time::timeout(BOUND, super::first_answers(asks, needed, late))
        .await
        .expect("the wait for the answers ends")
}

fn after(millis: u64, answer: Option<u32>) -> Ask<u32> {
    Box::pin(async move {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        answer
    })
}

fn silent() -> Ask<u32> {
    Box::pin(std::future::pending())
}

/// Every question goes to a broker of its own.
fn numbered(asks: Vec<Ask<u32>>) -> Asks<u32> {
    (0..).zip(asks).collect()
}

#[tokio::test(start_paused = true)]
async fn enough_answers_end_the_wait_and_the_open_question_is_handed_back() {
    let started = Instant::now();

    let (answers, late) = first_answers(
        numbered(vec![after(300, Some(1)), silent(), after(100, Some(3))]),
        2,
        Vec::new(),
    )
    .await;

    assert_eq!(answers, vec![3, 1]);
    assert_eq!(late.len(), 1);
    assert_eq!(started.elapsed(), Duration::from_millis(300));
}

#[tokio::test(start_paused = true)]
async fn a_broker_without_an_answer_does_not_count_and_the_next_one_is_awaited() {
    let started = Instant::now();

    let (answers, late) = first_answers(
        numbered(vec![
            after(100, None),
            after(200, Some(2)),
            after(400, Some(3)),
        ]),
        2,
        Vec::new(),
    )
    .await;

    assert_eq!(answers, vec![2, 3]);
    assert!(late.is_empty());
    assert_eq!(started.elapsed(), Duration::from_millis(400));
}

#[tokio::test(start_paused = true)]
async fn too_few_answers_are_returned_once_no_question_is_open() {
    let (answers, late) = first_answers(
        numbered(vec![after(100, None), after(200, Some(2))]),
        2,
        Vec::new(),
    )
    .await;

    assert_eq!(answers, vec![2]);
    assert!(late.is_empty());
}

#[tokio::test(start_paused = true)]
async fn nothing_to_ask_is_no_answer() {
    let (answers, late) = first_answers(Vec::new(), 2, Vec::new()).await;

    assert_eq!(answers, Vec::<u32>::new());
    assert!(late.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_late_question_is_carried_on_but_neither_counted_nor_awaited() {
    let finished = Arc::new(AtomicBool::new(false));
    let mark = Arc::clone(&finished);
    let closing: Ask<u32> = Box::pin(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        mark.store(true, Ordering::SeqCst);
        Some(9)
    });
    let started = Instant::now();

    let (answers, late) = first_answers(
        numbered(vec![after(100, Some(1))]),
        1,
        numbered(vec![closing, silent()]),
    )
    .await;

    assert_eq!(answers, vec![1]);
    assert_eq!(late.len(), 1);
    assert!(finished.load(Ordering::SeqCst));
    assert_eq!(started.elapsed(), Duration::from_millis(100));
}

#[test]
fn a_broker_hangs_once_two_of_its_questions_are_open() {
    let one: Asks<u32> = vec![(1, silent()), (2, silent())];
    let two: Asks<u32> = vec![(1, silent()), (2, silent()), (1, silent())];

    assert!(!hangs(&one, 1));
    assert!(hangs(&two, 1));
    assert!(!hangs(&two, 2));
}
