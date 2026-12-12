//! Unit tests for lean [`RenderService`] head attachment, generation advance,
//! duplicate-slot and head-cap refusals, and drop retirement.

use api::identity::SlotKey;

use super::{RenderError, RenderRefusal, RenderService, RENDER_HEAD_CAP};

fn slot(n: u64) -> SlotKey {
    SlotKey::from_incarnation(n).expect("slot incarnation is non-zero")
}

#[test]
fn attach_retire_and_reattach_advances_generation_per_slot() {
    let service = RenderService::new();
    let s1 = slot(1);
    let mut lease_a = service.attach(s1).expect("first attach succeeds");
    let id_a = lease_a.identity();
    assert_eq!(id_a.slot(), s1);
    assert_eq!(id_a.generation().get(), 1);

    assert_eq!(
        service.attach(s1).unwrap_err(),
        RenderError::Refused(RenderRefusal::SlotAlreadyAttached)
    );

    service
        .retire(&mut lease_a)
        .expect("explicit retire succeeds");
    assert_eq!(
        service.retire(&mut lease_a).unwrap_err(),
        RenderError::StaleHead
    );

    let lease_b = service.attach(s1).expect("reattach after retire succeeds");
    assert_eq!(lease_b.identity().slot(), s1);
    assert_eq!(lease_b.identity().generation().get(), 2);
}

#[test]
fn drop_auto_retires_head_and_enforces_cap_and_service_ownership() {
    let service = RenderService::new();
    let other_service = RenderService::new();

    let mut leases = Vec::with_capacity(RENDER_HEAD_CAP);
    for i in 1..=(RENDER_HEAD_CAP as u64) {
        leases.push(service.attach(slot(i)).expect("attach within cap"));
    }

    assert_eq!(
        service
            .attach(slot((RENDER_HEAD_CAP as u64) + 1))
            .unwrap_err(),
        RenderError::Refused(RenderRefusal::HeadCap {
            cap: RENDER_HEAD_CAP,
        })
    );

    assert_eq!(
        other_service.retire(&mut leases[0]).unwrap_err(),
        RenderError::WrongService
    );

    let released = leases.pop().expect("at least one lease");
    let released_id = released.identity();
    drop(released);
    let replacement = service
        .attach(released_id.slot())
        .expect("dropping a lease frees its slot and cap seat");
    assert_eq!(replacement.identity().slot(), released_id.slot());
    assert!(replacement.identity().generation() > released_id.generation());
}
