use super::ReadinessGate;

#[test]
fn a_new_gate_is_ready_and_does_not_shed() {
    let gate = ReadinessGate::default();

    assert!(gate.is_ready());
    assert!(!*gate.shedding().borrow());
}

#[test]
fn a_pod_that_is_not_ready_sheds_until_it_is_ready_again() {
    let gate = ReadinessGate::new();
    let shedding = gate.shedding();

    gate.set_ready(false);
    assert!(!gate.is_ready());
    assert!(*shedding.borrow());

    gate.set_ready(true);
    assert!(gate.is_ready());
    assert!(!*shedding.borrow());
}

#[tokio::test]
async fn a_receiver_is_woken_when_the_pod_starts_to_shed() {
    let gate = ReadinessGate::new();
    let mut shedding = gate.shedding();

    gate.set_ready(false);

    assert!(shedding.wait_for(|shedding| *shedding).await.is_ok());
}

#[test]
fn a_draining_pod_is_not_ready_and_sheds() {
    let gate = ReadinessGate::new();
    let shedding = gate.shedding();

    gate.begin_drain();

    assert!(gate.is_draining());
    assert!(!gate.is_ready());
    assert!(*shedding.borrow());
}

#[test]
fn the_peer_comparison_cannot_make_a_draining_pod_ready_again() {
    let gate = ReadinessGate::new();
    let shedding = gate.shedding();
    gate.begin_drain();

    gate.set_ready(true);

    assert!(!gate.is_ready());
    assert!(*shedding.borrow());
}

#[test]
fn draining_twice_changes_nothing() {
    let gate = ReadinessGate::new();

    gate.begin_drain();
    gate.begin_drain();

    assert!(gate.is_draining());
    assert!(!gate.is_ready());
}

#[test]
fn a_gate_that_never_drained_is_not_draining() {
    assert!(!ReadinessGate::new().is_draining());
}
