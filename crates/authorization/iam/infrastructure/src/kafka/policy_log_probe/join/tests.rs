use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::Instant;

use super::{Ask, first_answers};

fn after(millis: u64, answer: Option<u32>) -> Ask<u32> {
    Box::pin(async move {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        answer
    })
}

fn hangs() -> Ask<u32> {
    Box::pin(std::future::pending())
}

#[tokio::test(start_paused = true)]
async fn enough_answers_end_the_wait_and_the_open_question_is_handed_back() {
    let started = Instant::now();

    let (answers, late) = first_answers(
        vec![after(300, Some(1)), hangs(), after(100, Some(3))],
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
        vec![after(100, None), after(200, Some(2)), after(400, Some(3))],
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
    let (answers, late) =
        first_answers(vec![after(100, None), after(200, Some(2))], 2, Vec::new()).await;

    assert_eq!(answers, vec![2]);
    assert!(late.is_empty());
}

#[tokio::test]
async fn nothing_to_ask_is_no_answer() {
    let (answers, late) = first_answers(Vec::<Ask<u32>>::new(), 2, Vec::new()).await;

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

    let (answers, late) = first_answers(vec![after(100, Some(1))], 1, vec![closing, hangs()]).await;

    assert_eq!(answers, vec![1]);
    assert_eq!(late.len(), 1);
    assert!(finished.load(Ordering::SeqCst));
    assert_eq!(started.elapsed(), Duration::from_millis(100));
}
