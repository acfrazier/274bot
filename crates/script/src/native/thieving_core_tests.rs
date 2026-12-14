use super::*;

fn idle_obs(tick: u64) -> Observation {
    Observation {
        tick,
        stun_ticks: STANDARD_STUN_TICKS,
        effective_thieving: Some(40),
        required_level: Some(1),
        experience: Some(1000),
        inventory_used: Some(1),
        target_count: Some(0),
        inventory_ready: true,
        chat: ChatEvidence::default(),
        chat_dialog_open: false,
        chat_dialog_fingerprint: None,
    }
}

#[test]
fn active_stuns_refresh_deadline_while_inactivity_still_expires() {
    let mut core = ThieveCore::new(
        Duration::ZERO,
        Duration::from_secs(60),
        Some(1),
        None,
        false,
        0,
    )
    .expect("core constructs");

    let mut stun = idle_obs(10);
    stun.chat.stunned = true;
    assert_eq!(core.poll(Duration::from_secs(50), stun), Decision::Stunned);

    let after_stun = idle_obs(20);
    assert_eq!(
        core.poll(Duration::from_secs(90), after_stun),
        Decision::Dispatch
    );

    assert_eq!(
        core.poll(Duration::from_secs(110), after_stun),
        Decision::Failed(Failure::Deadline)
    );
}
