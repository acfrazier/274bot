use super::*;

pub(super) fn capture_live(frame: &Frame<'_>, threats: &ThreatSet, input: &mut RiskInput) {
    for threat in threats.iter(frame.tick) {
        let index = usize::from(input.live_len);
        if index >= input.live.len() {
            input.set_overflow(true);
            break;
        }
        let max_hit = match threat.max_hit_est() {
            Some(value) => value,
            None => {
                input.set_missing_facts(true);
                0
            }
        };
        if threat.rate == 0 {
            input.set_missing_facts(true);
        }
        let family = threat.projectile_family();
        let has_due = family != ProjectileFamily::Unknown || threat.due_tick != 0;
        let due_tick = if has_due {
            if threat.due_tick == u16::MAX {
                input.set_overflow(true);
                u16::MAX
            } else {
                threat.due_tick
            }
        } else {
            if frame.tick >= u16::MAX - 3 {
                // `Threat` uses zero for both no impact and a wrapped impact
                // without exposing its private due bit; do not silently omit it.
                input.set_overflow(true);
            }
            u16::MAX
        };
        input.live[index] = LiveRow {
            actor: threat.actor,
            ident: threat.ident,
            max_hit,
            rate: threat.rate,
            due_tick,
        };
        input.live_len += 1;
    }
}
