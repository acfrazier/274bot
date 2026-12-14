//! Human-readable tick-by-tick `Neural Alice vs. Neural Bob` duel telemetry formatter
//! supporting both asymmetric `escape` and symmetric `deathmatch` Pure Hybrid scenarios.

use api::snapshot::WorldTile;
use host_play::lockstep_gym::{GymAction, Obs2196};

/// Role of a duel participant for context-accurate action descriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorRole {
    /// Asymmetric `escape` prey slot (Alice).
    EscapeAlicePrey,
    /// Asymmetric `escape` PKer slot (Bob).
    EscapeBobPker,
    /// Symmetric `deathmatch` Pure Hybrid slot A (Alice).
    DeathmatchAlice,
    /// Symmetric `deathmatch` Pure Hybrid slot B (Bob).
    DeathmatchBob,
}

/// Inputs used to materialize one [`AgentTickView`].
#[derive(Clone, Copy)]
pub struct TickViewSource<'a> {
    /// Encoded `2,196`-byte observation.
    pub obs: &'a Obs2196,
    /// Current world tile (`None` if logged out).
    pub tile: Option<WorldTile>,
    /// Worn right-hand item ID (`slot == 3`), if any.
    pub worn_right_hand: Option<i32>,
    /// Effective Hitpoints.
    pub hp_eff: i32,
    /// Base Hitpoints (`68` for escape prey, `88` for Pure Hybrid).
    pub max_hp: i32,
}

/// Previous-tick state for symmetric `deathmatch` swap and damage callouts.
#[derive(Clone, Copy)]
pub struct PrevPairState {
    /// Previous Alice effective HP.
    pub alice_hp: i32,
    /// Previous Bob effective HP.
    pub bob_hp: i32,
    /// Previous Alice equipped weapon tag.
    pub alice_weapon: &'static str,
    /// Previous Bob equipped weapon tag.
    pub bob_weapon: &'static str,
}

/// Snapshot of one agent's per-tick observable duel telemetry.
#[derive(Debug, Clone, Copy)]
pub struct AgentTickView {
    /// Current world tile (`(0, 0, 0)` if logged out cleanly).
    pub tile: WorldTile,
    /// Effective Hitpoints.
    pub hp: i32,
    /// Base Hitpoints.
    pub max_hp: i32,
    /// Effective Prayer points.
    pub prayer: i32,
    /// Special Attack energy percent (`0..=100`).
    pub sa_pct: i32,
    /// Whether the Special Attack bar (`varp 301`) is armed.
    pub sa_armed: bool,
    /// Active overhead protection label (`OFF`, `PMel`, `PMis`, `PMag`).
    pub overhead: &'static str,
    /// Active weapon tag (`MSB`, `DDS`, `Scim`, `DLong`, `Mage`, `Unarm`).
    pub weapon_tag: &'static str,
    /// Whether Ultimate Strength (`+15%`) is active.
    pub ult_str: bool,
    /// Critic value estimate $V(s)$.
    pub value: f32,
    /// Chosen joint action on this tick.
    pub action: GymAction,
}

/// Extract an [`AgentTickView`] from [`TickViewSource`] and policy outputs.
pub fn extract_tick_view(src: TickViewSource<'_>, value: f32, action: GymAction) -> AgentTickView {
    let f = src.obs.f32_slice();
    let overhead = decode_overhead_tag(f);
    let weapon_tag = resolve_weapon_tag(src.worn_right_hand, f);
    AgentTickView {
        tile: src.tile.unwrap_or_else(|| WorldTile::new(0, 0, 0)),
        hp: src.hp_eff.max(0),
        max_hp: src.max_hp.max(1),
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

fn decode_overhead_tag(f: &[f32]) -> &'static str {
    if f[20] > 0.5 {
        "PMel"
    } else if f[21] > 0.5 {
        "PMis"
    } else if f[22] > 0.5 {
        "PMag"
    } else {
        "OFF"
    }
}

fn resolve_weapon_tag(worn_right_hand: Option<i32>, f: &[f32]) -> &'static str {
    match worn_right_hand {
        Some(861) => return "MSB",
        Some(1215) => return "DDS",
        Some(1333) => return "Scim",
        Some(1305) => return "DLong",
        Some(1387) => return "Staff",
        _ => {}
    }
    if f[34] > 0.5 {
        "Mage"
    } else if f[33] > 0.5 {
        "MSB"
    } else if (f[37] - 0.25).abs() < 0.01 {
        "DDS"
    } else if f[32] > 0.5 {
        "Scim"
    } else {
        "Unarm"
    }
}

/// Format one asymmetric `escape` real-time 600ms tick duel line.
pub fn format_duel_tick_line(
    tick: u32,
    alice: &AgentTickView,
    bob: &AgentTickView,
    prev_alice_hp: i32,
    prev_bob_weapon: &'static str,
) -> String {
    let dist = chebyshev_dist(alice.tile, bob.tile);
    let a_act = describe_action(alice.action, ActorRole::EscapeAlicePrey);
    let b_act = describe_action(bob.action, ActorRole::EscapeBobPker);
    let sa_star = if bob.sa_armed { "*" } else { " " };
    let b_weap = weapon_with_ult(bob);
    let mut callouts = String::new();
    append_swap_callout(
        &mut callouts,
        "BOB",
        prev_bob_weapon,
        bob.weapon_tag,
        alice.overhead,
    );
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

/// Format one symmetric `deathmatch` real-time 600ms Pure Hybrid tick line.
pub fn format_deathmatch_tick_line(
    tick: u32,
    alice: &AgentTickView,
    bob: &AgentTickView,
    prev: PrevPairState,
) -> String {
    let dist = chebyshev_dist(alice.tile, bob.tile);
    let a_side = format_hybrid_side("Alice", alice, ActorRole::DeathmatchAlice);
    let b_side = format_hybrid_side("Bob", bob, ActorRole::DeathmatchBob);
    let mut callouts = String::new();
    append_swap_callout(
        &mut callouts,
        "ALICE",
        prev.alice_weapon,
        alice.weapon_tag,
        bob.overhead,
    );
    append_swap_callout(
        &mut callouts,
        "BOB",
        prev.bob_weapon,
        bob.weapon_tag,
        alice.overhead,
    );
    append_hp_drop_callout(&mut callouts, "Alice", prev.alice_hp, alice.hp);
    append_hp_drop_callout(&mut callouts, "Bob", prev.bob_hp, bob.hp);
    format!("Tick {tick:02} d={dist:2} | {a_side} | {b_side}{callouts}")
}

fn format_hybrid_side(label: &str, view: &AgentTickView, role: ActorRole) -> String {
    let act = describe_action(view.action, role);
    let sa_star = if view.sa_armed { "*" } else { " " };
    let weap = weapon_with_ult(view);
    format!(
        "{label} ({:4},{:4}) HP={:02}/{:02} P={:02} {:<4} {:<8} SA={:3}%{} V={:+.2} [{:<26}]",
        view.tile.x,
        view.tile.z,
        view.hp,
        view.max_hp,
        view.prayer,
        view.overhead,
        weap,
        view.sa_pct,
        sa_star,
        view.value,
        act
    )
}

fn weapon_with_ult(view: &AgentTickView) -> String {
    if view.ult_str {
        format!("{}+Ult", view.weapon_tag)
    } else {
        view.weapon_tag.to_owned()
    }
}

fn append_swap_callout(
    out: &mut String,
    who: &str,
    prev_weap: &str,
    cur_weap: &str,
    opp_overhead: &str,
) {
    if cur_weap == prev_weap {
        return;
    }
    if !is_overhead_matched(cur_weap, opp_overhead) {
        out.push_str(&format!(
            " <<{who} SWAPS {prev_weap}->{cur_weap} [OFF-PRAYER!]>>"
        ));
    } else {
        out.push_str(&format!(" <<{who} SWAPS {prev_weap}->{cur_weap}>>"));
    }
}

fn append_hp_drop_callout(out: &mut String, who: &str, prev_hp: i32, cur_hp: i32) {
    let dmg = prev_hp - cur_hp;
    if dmg > 0 {
        out.push_str(&format!(" [{who} -{dmg} HP!]"));
    }
}

/// True when `defender_overhead` protects against `attacker_weapon`'s combat style.
pub fn is_overhead_matched(attacker_weapon: &str, defender_overhead: &str) -> bool {
    matches!(
        (attacker_weapon, defender_overhead),
        ("DDS" | "Scim" | "DLong", "PMel") | ("MSB", "PMis") | ("Mage", "PMag")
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

fn describe_action(act: GymAction, role: ActorRole) -> String {
    let mut parts: Vec<&'static str> = Vec::with_capacity(5);
    if let Some(e) = describe_equip(act.equip_op, role) {
        parts.push(e);
    }
    if let Some(p) = describe_pray(act.pray_op) {
        parts.push(p);
    }
    if let Some(c) = describe_consume(act.consume_op) {
        parts.push(c);
    }
    if let Some(k) = describe_combat(act.combat_op, role) {
        parts.push(k);
    }
    if !matches!(act.consume_op, 3 | 4) && act.combat_op == 0 {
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

fn describe_equip(equip_op: u8, role: ActorRole) -> Option<&'static str> {
    match equip_op {
        1 => Some(melee_swap_label(role)),
        2 => Some("SWAP->MSB"),
        3 => Some("SWAP->Staff"),
        4 => Some("SPEC-SWAP+ARM"),
        _ => None,
    }
}

fn describe_combat(combat_op: u8, role: ActorRole) -> Option<&'static str> {
    const TAIL_OPS: [&str; 5] = [
        "Cast Wave/God",
        "Cast Entangle",
        "Cast Tele",
        "Rub Glory",
        "Clean Logout!",
    ];
    match combat_op {
        1..=4 => Some(attack_player_label(role)),
        5..=10 => Some("Box NPC"),
        11..=15 => Some(TAIL_OPS[usize::from(combat_op - 11)]),
        _ => None,
    }
}

const fn attack_player_label(role: ActorRole) -> &'static str {
    match role {
        ActorRole::EscapeAlicePrey => "Punch Bob",
        ActorRole::DeathmatchAlice => "Attack Bob",
        ActorRole::EscapeBobPker | ActorRole::DeathmatchBob => "Attack Alice",
    }
}

const fn melee_swap_label(role: ActorRole) -> &'static str {
    match role {
        ActorRole::EscapeAlicePrey | ActorRole::EscapeBobPker => "SWAP->DLong",
        ActorRole::DeathmatchAlice | ActorRole::DeathmatchBob => "SWAP->Scim",
    }
}
