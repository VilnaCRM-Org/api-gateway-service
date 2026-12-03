use std::sync::Arc;

use super::*;

const LIFETIME: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_secs(2);

/// A clock that moves only when the test moves it.
#[derive(Debug, Clone)]
struct ManualClock(Arc<Mutex<SystemTime>>);

impl ManualClock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(SystemTime::UNIX_EPOCH)))
    }

    fn advance(&self, by: Duration) {
        let mut now = self.0.lock().unwrap();
        *now = now.checked_add(by).unwrap();
    }

    fn rewind(&self, by: Duration) {
        let mut now = self.0.lock().unwrap();
        *now = now.checked_sub(by).unwrap();
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.0.lock().unwrap()
    }
}

fn retirement() -> (ManualClock, Retirement<ManualClock>) {
    let clock = ManualClock::new();
    clock.advance(Duration::from_hours(1));
    (clock.clone(), Retirement::new(clock, LIFETIME, PAUSE))
}

#[test]
fn a_connection_younger_than_its_lifetime_goes_back_to_the_pool() {
    let (_clock, retirement) = retirement();

    assert!(!retirement.retires(Duration::ZERO));
    assert!(!retirement.retires(LIFETIME.checked_sub(Duration::from_millis(1)).unwrap()));
}

#[test]
fn a_connection_that_reached_its_lifetime_retires() {
    let (_clock, retirement) = retirement();

    assert!(retirement.retires(LIFETIME));
}

#[test]
fn a_second_connection_waits_while_the_first_is_being_replaced() {
    let (clock, retirement) = retirement();
    assert!(retirement.retires(LIFETIME));

    clock.advance(PAUSE.checked_sub(Duration::from_millis(1)).unwrap());

    assert!(!retirement.retires(LIFETIME.saturating_mul(2)));
}

#[test]
fn the_next_connection_retires_once_the_replacement_is_open() {
    let (_clock, retirement) = retirement();
    assert!(retirement.retires(LIFETIME));

    retirement.connected();

    assert!(retirement.retires(LIFETIME));
}

#[test]
fn the_next_connection_retires_after_the_pause_when_nothing_was_opened() {
    let (clock, retirement) = retirement();
    assert!(retirement.retires(LIFETIME));

    clock.advance(PAUSE);

    assert!(retirement.retires(LIFETIME));
    assert!(!retirement.retires(LIFETIME));
}

#[test]
fn a_clock_that_stepped_back_ends_the_pause() {
    let (clock, retirement) = retirement();
    assert!(retirement.retires(LIFETIME));

    clock.rewind(Duration::from_secs(1));

    assert!(retirement.retires(LIFETIME));
}

#[test]
fn an_opened_connection_without_a_retirement_changes_nothing() {
    let (_clock, retirement) = retirement();

    retirement.connected();

    assert!(!retirement.retires(Duration::ZERO));
    assert!(retirement.retires(LIFETIME));
}

#[test]
fn no_connection_is_awaited_before_a_retirement() {
    let (_clock, retirement) = retirement();
    assert!(!retirement.retires(Duration::ZERO));

    assert!(!retirement.awaits_replacement());
}

#[test]
fn a_retirement_awaits_its_replacement_until_a_connection_is_opened() {
    let (clock, retirement) = retirement();
    assert!(retirement.retires(LIFETIME));
    clock.advance(PAUSE.saturating_mul(2));
    assert!(retirement.awaits_replacement());

    retirement.connected();

    assert!(!retirement.awaits_replacement());
}
