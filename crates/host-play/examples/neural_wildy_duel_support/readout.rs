//! Human-readable tick-by-tick `Neural Alice vs. Neural Bob` duel telemetry formatter.

use api::snapshot::WorldTile;
use host_play::lockstep_gym::{GymAction, Obs2196};

const DIR_LABELS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];

/// Snapshot of one agent's per-tick observable duel telemetry.
#[derive(Debug, Clone, Copy)]
pub struct AgentTickView {
    /// Current world tile (`(0, 0, 0)` if logged out cleanly).
    pub tile: WorldTile,
    /// Effective Hitpoints.
    pub hp: i32,
    /// Base Hitpoints (`68` for Alice, `88` for Bob).
    pub max_hp: i32,
    /// Effective Prayer points.
    pub prayer: i32,
    /// Special Attack energy percent (`0..=100`).
    pub sa_pct: i32,
    /// Whether the Special Attack bar (`varp 301`) is armed.
    pub sa_armed: bool,
    /// Active overhead protection label (`OFF`, `PMel`, `PMis`, `PMag`).
    pub overhead: &'static str,
    /// Active weapon style (`MSB`, `DLong`, `Mage`, `Unarm`).
    pub weapon_tag: &'static str,
    /// Whether Ultimate Strength (`+15%`) is active.
    pub ult_str: bool,
    /// Critic value estimate $V(s)$.
    pub value: f32,
    /// Chosen joint action on this tick.
    pub action: GymAction,
}

/// Extract an [`AgentTickView`] directly from [`Obs2196`], world tile, and `MlpPolicy` outputs.
pub fn extract_tick_view(
    obs: &Obs2196,
    tile: Option<WorldTile>,
    hp_eff: i32,
    max_hp: i32,
    value: f32,
    action: GymAction,
) -> AgentTickView {
    let f = obs.f32_slice();
    let overhead = if f[20] > 0.5 {
        "PMel"
    } else if f[21] > 0.5 {
        "PMis"
    } else if f[22] > 0.5 {
        "PMag"
    } else {
        "OFF"
    };
    let weapon_tag = if f[34] > 0.5 {
        "Mage"
    } else if f[33] > 0.5 {
        "MSB"
    } else if f[32] > 0.5 {
        "DLong"
    } else {
        "Unarm"
    };
    AgentTickView {
        tile: tile.unwrap_or_else(|| WorldTile::new(0, 0, 0)),
        hp: hp_eff.max(0),
        max_hp: max_hp.max(1),
        prayer: (f[2] * 99.0).round() as i32,
        sa_pct: (f[12] * 100.0).round() as i32,
        sa_armed: f[13] > 0.5,
        overhead,
        weapon_tag,
        ult_str: f[24] > 0.5,
        value,
        action,
    }
}

/// Format one gorgeous real-time 600ms tick duel line matching the dual-commentator readout spec.
pub fn format_duel_tick_line(
    tick: u32,
    alice: &AgentTickView,
    bob: &AgentTickView,
    prev_alice_hp: i32,
    prev_bob_weapon: &'static str,
) -> String {
    let dist = chebyshev_dist(alice.tile, bob.tile);
    let a_act = describe_action(alice.action, true);
    let b_act = describe_action(bob.action, false);
    let sa_star = if bob.sa_armed { "*" } else { " " };
    let b_weap = if bob.ult_str {
        format!("{}+Ult", bob.weapon_tag)
    } else {
        bob.weapon_tag.to_owned()
    };
    let mut callouts = String::new();
    if bob.weapon_tag != prev_bob_weapon {
        let off_pray = !is_overhead_matched(bob.weapon_tag, alice.overhead);
        if off_pray {
            callouts.push_str(&format!(
                " <<BOB SWAPS {}->{} [OFF-PRAYER!]>>",
                prev_bob_weapon, bob.weapon_tag
            ));
        } else {
            callouts.push_str(&format!(
                " <<BOB SWAPS {}->{}>>",
                prev_bob_weapon, bob.weapon_tag
            ));
        }
    }
    let dmg = prev_alice_hp - alice.hp;
    if dmg > 0 {
        callouts.push_str(&format!(" [-{dmg} HP!]"));
    }
    format!(
        "Tick {:02} | Alice ({:4},{:4}) HP={:02}/{:02} P={:02} {:<4} V_A={:+.2} [{:<28}] | Bob ({:4},{:4}) d={:2} {:<9} SA={:3}%{} V_B={:+.2} [{:<28}]{}",
        tick,
        alice.tile.x,
        alice.tile.z,
        alice.hp,
        alice.max_hp,
        alice.prayer,
        alice.overhead,
        alice.value,
        a_act,
        bob.tile.x,
        bob.tile.z,
        dist,
        b_weap,
        bob.sa_pct,
        sa_star,
        bob.value,
        b_act,
        callouts
    )
}

/// True when Alice's overhead protection prayer matches Bob's equipped weapon style.
pub fn is_overhead_matched(bob_weapon: &str, alice_overhead: &str) -> bool {
    matches!(
        (bob_weapon, alice_overhead),
        ("DLong", "PMel") | ("MSB", "PMis") | ("Mage", "PMag")
    )
}

/// Chebyshev tile distance between two [`WorldTile`]s.
pub const fn chebyshev_dist(a: WorldTile, b: WorldTile) -> i32 {
    let dx = (a.x - b.x).abs();
    let dz = (a.z - b.z).abs();
    if dx > dz {
        dx
    } else {
        dz
    }
}

fn describe_action(act: GymAction, is_alice: bool) -> String {
    let mut parts: Vec<&'static str> = Vec::with_capacity(4);
    if let Some(p) = describe_pray(act.pray_op) {
        parts.push(p);
    }
    if let Some(c) = describe_consume(act.consume_op) {
        parts.push(c);
    }
    if let Some(k) = describe_combat(act.combat_op, is_alice) {
        parts.push(k);
    }
    if !matches!(act.consume_op, 3 | 4) && !matches!(act.combat_op, 1..=10 | 14..=16) {
        if let Some(m) = describe_move(act.move_op) {
            parts.push(m);
        }
    }
    if parts.is_empty() {
        "Hold".to_owned()
    } else {
        parts.join(" + ")
    }
}

fn describe_move(move_op: u8) -> Option<&'static str> {
    const WALK: [&str; 8] = [
        "Walk N", "Walk NE", "Walk E", "Walk SE", "Walk S", "Walk SW", "Walk W", "Walk NW",
    ];
    const RUN: [&str; 8] = [
        "Run N", "Run NE", "Run E", "Run SE", "Run S", "Run SW", "Run W", "Run NW",
    ];
    let _ = DIR_LABELS;
    match move_op {
        1..=8 => Some(WALK[usize::from(move_op - 1)]),
        9..=16 => Some(RUN[usize::from(move_op - 9)]),
        17 => Some("Retreat Ditch"),
        _ => None,
    }
}

fn describe_consume(consume_op: u8) -> Option<&'static str> {
    match consume_op {
        1 => Some("Eat Food"),
        2 => Some("Combo Eat"),
        3 => Some("Sip PrayPot"),
        4 => Some("Sip Boost"),
        _ => None,
    }
}

fn describe_pray(pray_op: u8) -> Option<&'static str> {
    match pray_op {
        1 => Some("ProtMelee"),
        2 => Some("ProtMissiles"),
        3 => Some("ProtMagic"),
        4 => Some("Prots OFF"),
        5 => Some("ProtItem"),
        6 => Some("UltStr+15%"),
        _ => None,
    }
}

fn describe_combat(combat_op: u8, is_alice: bool) -> Option<&'static str> {
    match combat_op {
        1..=4 => Some(if is_alice {
            "Punch Bob"
        } else {
            "Attack Alice"
        }),
        5..=10 => Some("Box NPC"),
        11 => Some("SWAP->DLong"),
        12 => Some("SWAP->MSB"),
        13 => Some("SPEC-SWAP+ARM"),
        14 => Some("Cast Tele"),
        15 => Some("Rub Glory"),
        16 => Some("Clean Logout!"),
        _ => None,
    }
}
