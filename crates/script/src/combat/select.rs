//! Borrowed combat selection, danger lines and fact-derived combat formulas.
use super::frame::Frame;
use super::request::{ActorKind, ActorRef, CombatRequest, PvpRefusal, Target};
use super::tables::CombatTables;
use super::threats::{StyleObs, ThreatSet};
use crate::native::{PvpGlobals, WildernessLevels};
use api::game_data::{DragonfireKind, NpcAttackKind, NpcNameRow};
use api::snapshot::{NpcView, PlayerView, WorldTile};

mod pick;
mod protection;
use pick::actor_in_search_bounds;
pub use pick::{evidence_age, pick_target, single_way_attacker, single_way_blocker};
pub(crate) use protection::{active_protect, prayer_on, protect_fact, residual, style_from_mask};

/// Which source authorised STARTING a fight with a player. Reported on the
/// combat report, never re-derived (PVP-DESIGN-1026 §2.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum PvpSource {
    /// The request field (`pvp: true`) alone.
    Request,
    /// The global operator setting (`pvp.start_fights`) alone.
    Global,
    /// Both sources.
    Both,
}

impl PvpSource {
    /// The word scripts read (`pvpSource` in the `api.combat.fight` result).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Global => "global",
            Self::Both => "both",
        }
    }

    /// The wire code of the retained outcome page (0 is no source).
    pub const fn code(self) -> u8 {
        match self {
            Self::Request => 1,
            Self::Global => 2,
            Self::Both => 3,
        }
    }

    /// The source a wire code names; `None` for 0 and unknown codes.
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Request),
            2 => Some(Self::Global),
            3 => Some(Self::Both),
            _ => None,
        }
    }
}

/// The ONE authorization predicate. `Combat::begin` calls it exactly once, and
/// only when the request target is [`Target::Player`]. No other route calls it:
/// self-defence needs no opt-in (operator Q1, PVP-DESIGN-1026 §2.8).
pub const fn pvp_initiation_allowed(
    request: &CombatRequest,
    globals: PvpGlobals,
) -> Option<PvpSource> {
    match (request.pvp, globals.start_fights) {
        (true, true) => Some(PvpSource::Both),
        (true, false) => Some(PvpSource::Request),
        (false, true) => Some(PvpSource::Global),
        (false, false) => None,
    }
}

/// The attack label the content gave a player row: "Attack" (the Wilderness) or
/// "Fight" (a started duel). `None` means the row is a threat, never a target.
pub fn attack_label(actions: &[Option<String>]) -> Option<&'static str> {
    actions
        .iter()
        .flatten()
        .find_map(|action| match action.as_str() {
            "Attack" => Some("Attack"),
            "Fight" => Some("Fight"),
            _ => None,
        })
}

/// The content's own zone checks (`pvp_is_attackable`,
/// `skill_combat/scripts/pvp/pvp_combat.rs2:50-74`, `pvp_level_check` `:32-48`)
/// as the machine can evaluate them from one frame. Inside a duel pen the
/// arena rules replace the Wilderness rules. The single-way and duel-state
/// checks are not observable and are classified from server lines instead.
pub fn zone_gate(
    here: WorldTile,
    them: WorldTile,
    my_combat_level: i32,
    their_combat_level: i32,
    tables: &CombatTables,
    wilderness: Option<&dyn WildernessLevels>,
) -> Result<(), PvpRefusal> {
    if let Some(zones) = tables.selected().duel_zones() {
        if here.level == 0 {
            let inside = |x1: i32, z1: i32, x2: i32, z2: i32| {
                here.x >= x1 && here.x <= x2 && here.z >= z1 && here.z <= z2
            };
            if zones
                .pens
                .iter()
                .any(|pen| inside(pen.x1, pen.z1, pen.x2, pen.z2))
            {
                return Ok(());
            }
            let area = zones.challenge;
            if inside(area.x1, area.z1, area.x2, area.z2) {
                return Err(PvpRefusal::ChallengeArea);
            }
        }
    }
    let level = |tile: WorldTile| match wilderness {
        Some(levels) => levels.level(tile),
        None => 0,
    };
    let ours = level(here);
    if ours < 1 {
        return Err(PvpRefusal::OutsideWilderness);
    }
    let theirs = level(them);
    if theirs < 1 {
        return Err(PvpRefusal::OpponentOutside);
    }
    let wilderness_level = ours.min(theirs);
    let difference = my_combat_level.abs_diff(their_combat_level);
    if u32::try_from(wilderness_level).is_ok_and(|level| level < difference) {
        return Err(PvpRefusal::LevelRange {
            wilderness: u8::try_from(wilderness_level).unwrap_or(u8::MAX),
            difference: u8::try_from(difference).unwrap_or(u8::MAX),
        });
    }
    Ok(())
}

/// The ONE candidate predicate: the attack label and the zone gate. It has no
/// opt-in input (operator Q1): it is the same for a fight we start and for a
/// fight we only answer. Returns the label the attack row must carry.
pub fn player_candidate(
    row: &PlayerView,
    frame: &Frame<'_>,
    tables: &CombatTables,
) -> Result<&'static str, PvpRefusal> {
    let label = attack_label(&row.actor.actions).ok_or(PvpRefusal::NoAttackOp)?;
    zone_gate(
        frame.here,
        row.network,
        frame.local.player.combat_level,
        row.combat_level,
        tables,
        frame.wilderness,
    )?;
    Ok(label)
}

/// The refusal `begin` reports for a request that starts a fight with `name`.
/// Where WE stand comes first: outside every PvP zone the reason is the zone
/// (a real player row there carries no attack op at all, and "no attack op"
/// would hide why). Then the candidate check on the named row when it is on
/// this frame; a row not yet seen is no refusal (the machine searches for it).
pub fn begin_refusal(name: &str, frame: &Frame<'_>, tables: &CombatTables) -> Option<PvpRefusal> {
    let level = frame.local.player.combat_level;
    let here = zone_gate(
        frame.here,
        frame.here,
        level,
        level,
        tables,
        frame.wilderness,
    )
    .err();
    if here.is_some() {
        return here;
    }
    frame
        .players
        .iter()
        .find(|row| row.actor.name.as_deref() == Some(name))
        .and_then(|row| player_candidate(row, frame, tables).err())
}

/// The eleven kill statements the server sends the killer
/// (`skill_combat/scripts/pvp/pvp_combat.rs2:201-212`), each as the text
/// before and after `<displayname>`.
const KILL_LINES: [(&str, &str); 11] = [
    ("You have defeated ", "."),
    ("", " was no match for you."),
    ("With a crushing blow you finish ", "."),
    ("Can anyone defeat you? Certainly not ", "."),
    ("", " regrets the day they met you in combat."),
    ("It's all over for ", "."),
    ("", " didn't stand a chance against you."),
    ("A humiliating defeat for ", "."),
    ("", " falls before your might."),
    ("", " has won a free ticket to Lumbridge."),
    ("You were clearly a better fighter than ", "."),
];

/// Whether `line` is a server kill statement naming `name`.
pub fn is_kill_line(line: &str, name: &str) -> bool {
    KILL_LINES
        .iter()
        .any(|(head, tail)| kill_line_matches(line, head, tail, name))
}

/// Whether `line` is `head`, then `name`, then `tail`.
fn kill_line_matches(line: &str, head: &str, tail: &str, name: &str) -> bool {
    line.strip_prefix(head)
        .and_then(|rest| rest.strip_suffix(tail))
        == Some(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lines {
    pub emergency: i32,
    pub eat: i32,
    /// The strict `hp > drink_gate` survival threshold for a three-tick potion lock.
    pub drink_gate: i32,
}

impl Lines {
    /// Raise every line by one poison fire's damage. One fire can land on
    /// any accessible tick, so a bot at a raised line can fall to the base
    /// line before its next decision.
    pub fn with_poison(self, poison_fire: i32) -> Lines {
        Lines {
            emergency: self.emergency.saturating_add(poison_fire),
            eat: self.eat.saturating_add(poison_fire),
            drink_gate: self.drink_gate.saturating_add(poison_fire),
        }
    }
}

/// Derived food/emergency/drink thresholds. Unknown danger uses the same
/// conservative half-max threshold for all three, never a fabricated zero.
pub fn lines(danger: Option<i32>, hp_max: i32) -> Lines {
    let half = hp_max.max(0).saturating_add(1) / 2;
    match danger {
        Some(danger) => {
            let danger = danger.max(0);
            Lines {
                emergency: danger.saturating_add(1),
                eat: danger.saturating_mul(2).saturating_add(1),
                drink_gate: danger.saturating_mul(3).saturating_add(1),
            }
        }
        None => Lines {
            emergency: half,
            eat: half,
            drink_gate: half,
        },
    }
}

/// A durable NPC's hitpoints earn melee offensive prayers/boosts.
fn durable_npc(npc_type: i32, tables: &CombatTables) -> bool {
    tables.npc(npc_type).is_some_and(|row| row.hitpoints >= 40)
}

/// A request earns melee offensive prayers/boosts when it engages a player, a
/// sufficiently durable NPC, or the Path explicitly packed a relevant boost.
pub fn offensives_worth(
    engaged: Option<ActorRef>,
    npc_type: i32,
    tables: &CombatTables,
    carries_boost: bool,
) -> bool {
    carries_boost
        || engaged.is_some_and(|actor| actor.kind == ActorKind::Player)
        || durable_npc(npc_type, tables)
}

/// Worth resolved from the request's own NPC target before any actor is in
/// range. Choosing a durable type is a decision to boost, so the opening Prep
/// batch can wear and drink together even while the target is out of reach.
pub fn requested_worth(request: &CombatRequest, tables: &CombatTables) -> bool {
    match &request.target {
        Target::Npc { types, .. } => types.iter().any(|ty| durable_npc(*ty, tables)),
        Target::ExactNpc { npc_type, .. } => durable_npc(*npc_type, tables),
        _ => false,
    }
}

/// G4b's FNV-1a identity hash, computed directly over a borrowed player name.
pub mod ident {
    #[inline]
    pub const fn fnv1a(name: &str) -> i32 {
        let bytes = name.as_bytes();
        let mut hash = 0x811c_9dc5_u32;
        let mut index = 0;
        while index < bytes.len() {
            hash ^= bytes[index] as u32;
            hash = hash.wrapping_mul(0x0100_0193);
            index += 1;
        }
        hash as i32
    }
}

/// Generated, fact-driven maximum hit for an NPC's main attack event.
pub mod facts {
    use super::{DragonfireKind, NpcAttackKind, NpcNameRow, StyleObs};

    /// The maximum of one attack event, including a forced multi-roll total.
    /// Missing inputs stay unknown instead of becoming an invented zero.
    pub fn npc_max_hit(row: &NpcNameRow) -> Option<u8> {
        if let Some(forced) = row.forced_max_hit {
            return to_hit(forced);
        }
        if row.bespoke {
            return None;
        }
        let main = match row.attack_kind {
            Some(NpcAttackKind::Ranged) => stat_max(row.ranged, row.rangebonus),
            Some(NpcAttackKind::Magic) => None,
            Some(NpcAttackKind::Mixed) | None => stat_max(row.strength, row.strengthbonus),
        }?;
        u8::try_from(main).ok()
    }

    /// Maximum hit for a live animation/spot-animation style. `forced_max_hit`
    /// is the total of that one fact-described special event, not an extra roll.
    pub fn npc_style_max_hit(row: &NpcNameRow, style: StyleObs) -> Option<i32> {
        if let Some(forced) = row.forced_max_hit {
            return (forced >= 0).then_some(forced);
        }
        if row.bespoke {
            return None;
        }
        match style {
            StyleObs::Melee => stat_max(row.strength, row.strengthbonus),
            StyleObs::Ranged => stat_max(row.ranged, row.rangebonus),
            StyleObs::Magic | StyleObs::Unknown | StyleObs::Dragonfire => None,
        }
    }

    /// Unreduced dragon breath maximum by content-derived dragon kind.
    pub fn dragonfire_max(kind: DragonfireKind) -> Option<i32> {
        match kind {
            DragonfireKind::Elvarg => Some(70),
            DragonfireKind::Chromatic | DragonfireKind::Metal => Some(50),
            DragonfireKind::Other => None,
        }
    }

    /// The defences that reduce dragon breath.
    #[derive(Clone, Copy)]
    pub struct BreathDefence {
        pub shield: bool,
        pub antifire: bool,
        pub protect_magic: bool,
    }

    /// Dragon breath after the shield, antifire and Protect from Magic branches
    /// of the three observed scripts. The King Black Dragon stays Unknown.
    pub fn dragonfire_residual(kind: DragonfireKind, defence: BreathDefence) -> Option<i32> {
        let value = match kind {
            DragonfireKind::Elvarg => elvarg_breath(defence),
            DragonfireKind::Chromatic => chromatic_breath(defence),
            DragonfireKind::Metal => metal_breath(defence),
            DragonfireKind::Other => return None,
        };
        Some(value.max(0))
    }

    fn elvarg_breath(defence: BreathDefence) -> i32 {
        let BreathDefence {
            shield,
            antifire,
            protect_magic,
        } = defence;
        (if shield { 10 } else { 70 })
            - if shield {
                3 * i32::from(antifire)
            } else {
                15 * i32::from(antifire)
            }
            - if shield {
                3 * i32::from(protect_magic)
            } else {
                15 * i32::from(protect_magic)
            }
    }

    fn chromatic_breath(defence: BreathDefence) -> i32 {
        let BreathDefence {
            shield,
            antifire,
            protect_magic,
        } = defence;
        if shield {
            if antifire {
                0
            } else {
                5
            }
        } else if antifire && protect_magic {
            0
        } else if antifire {
            35
        } else if protect_magic {
            10
        } else {
            50
        }
    }

    fn metal_breath(defence: BreathDefence) -> i32 {
        let BreathDefence {
            shield, antifire, ..
        } = defence;
        if shield {
            if antifire {
                0
            } else {
                5
            }
        } else if antifire {
            35
        } else {
            50
        }
    }

    /// Player hit 9 under a matching protect implies at least max hit 15.
    #[inline]
    pub fn player_max_hit_floor(hit: i32, matching_protect: bool) -> Option<u8> {
        if hit < 0 {
            return None;
        }
        let maximum = if matching_protect {
            hit.saturating_mul(5).saturating_add(2) / 3
        } else {
            hit
        };
        u8::try_from(maximum).ok()
    }

    /// The greatest hit the shared melee and ranged formulas give the stats of
    /// a row whose bespoke attack handler only adds a ranged branch of the same
    /// formulas. The Rock golem is that row: its handler throws a stone for
    /// `~combat_maxhit(npc_stat(ranged))` and otherwise takes the default melee
    /// attack (`macro_event_rock_golem.rs2:24-68`). A forced total still wins.
    pub fn golem_max_hit(row: &NpcNameRow) -> Option<i32> {
        if row.forced_max_hit.is_some() {
            return None;
        }
        [
            stat_max(row.strength, row.strengthbonus),
            stat_max(row.ranged, row.rangebonus),
        ]
        .into_iter()
        .flatten()
        .max()
    }

    pub(super) fn stat_max(stat: Option<i32>, bonus: Option<i32>) -> Option<i32> {
        let stat = i64::from(stat?);
        let bonus = i64::from(bonus?);
        if stat < 0 {
            return None;
        }
        let hit = ((stat + 9) * (bonus + 64) + 320) / 640;
        i32::try_from(hit).ok().map(|value| value.max(0))
    }

    fn to_hit(value: i32) -> Option<u8> {
        if value < 0 {
            return None;
        }
        u8::try_from(value).ok()
    }
}

/// Return true only for the observed auto-retaliate-on encoding. Missing or
/// non-boolean varp values remain unknown for G4b's fail-closed decision.
pub fn retaliate(frame: &Frame<'_>) -> Option<bool> {
    frame
        .varps
        .iter()
        .find(|row| row.index == super::OPTION_NODEF)
        .and_then(|row| match row.value {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        })
}

/// Existing HuntFighter rule re-expressed over the borrowed snapshot actor.
pub fn taken_by_another(npc: &NpcView, engaged: Option<ActorRef>, local_slot: usize) -> bool {
    if engaged
        .is_some_and(|actor| actor.kind == ActorKind::Npc && usize::from(actor.index) == npc.index)
    {
        return false;
    }
    let targets_me = npc
        .target
        .is_some_and(|target| target.kind == ActorKind::Player && target.index == local_slot);
    let targets_another = npc
        .target
        .is_some_and(|target| target.kind == ActorKind::Player && target.index != local_slot);
    targets_another || (npc.in_combat && !targets_me)
}

/// Literal action eligibility. A facing actor without an attack option is
/// still a threat, but it is never selected or emitted as a combat target. An
/// npc needs "Attack"; a player needs the label the content gave it ("Attack"
/// in the Wilderness, "Fight" in a duel). The zone gate is the candidate
/// predicate's ([`player_candidate`]), not this one's.
pub fn actor_attackable(frame: &Frame<'_>, actor: ActorRef) -> bool {
    match actor.kind {
        ActorKind::Npc => frame
            .npcs
            .iter()
            .find(|row| row.index == usize::from(actor.index))
            .is_some_and(|row| has_attack(&row.actions)),
        ActorKind::Player => frame
            .players
            .iter()
            .find(|row| row.index == usize::from(actor.index))
            .is_some_and(|row| attack_label(&row.actor.actions).is_some()),
    }
}

fn has_attack(actions: &[Option<String>]) -> bool {
    actions
        .iter()
        .any(|action| action.as_deref() == Some("Attack"))
}

/// True when the local player's network tile is within the stand's walk radius.
pub fn stand_reached(stand: api::WorldTile, local: &api::snapshot::LocalPlayerView) -> bool {
    tile_distance(local.player.network, stand) <= 1
}

/// True while an authored stand is still to be reached. A fight with a stand
/// picks no target until the network tile is within one tile of it.
pub fn stand_pending(request: &CombatRequest, frame: &Frame<'_>) -> bool {
    request
        .stand
        .is_some_and(|stand| !stand_reached(stand, frame.local))
}

#[inline]
fn npc_actor(npc: &NpcView) -> Option<ActorRef> {
    Some(ActorRef {
        kind: ActorKind::Npc,
        index: u16::try_from(npc.index).ok()?,
    })
}

#[inline]
fn player_actor(player: &api::snapshot::PlayerView) -> Option<ActorRef> {
    Some(ActorRef {
        kind: ActorKind::Player,
        index: u16::try_from(player.index).ok()?,
    })
}

/// `Target::Attacker` remains a threat-based request; this helper distinguishes
/// a live aggressor that cannot be attacked from an observed empty target set.
pub fn has_unattackable_allowed(
    request: &CombatRequest,
    frame: &Frame<'_>,
    threats: &ThreatSet,
) -> bool {
    let Target::Attacker { npcs, players } = &request.target else {
        return false;
    };
    threats.iter(frame.tick).any(|threat| {
        let allowed = match threat.actor.kind {
            ActorKind::Npc => *npcs,
            ActorKind::Player => *players,
        };
        allowed
            && actor_in_search_bounds(frame, threat.actor, request.search_bounds.as_deref())
            && !actor_attackable(frame, threat.actor)
    })
}

fn corpse(npc: &NpcView) -> bool {
    npc.total_health > 0 && npc.health == 0 && npc.in_combat && npc.target.is_none()
}

fn tile_distance(a: api::WorldTile, b: api::WorldTile) -> u32 {
    if a.level != b.level {
        return u32::MAX;
    }
    a.x.abs_diff(b.x).max(a.z.abs_diff(b.z))
}

fn health_rank(npc: &NpcView) -> u64 {
    if npc.total_health > 0 && npc.health >= 0 {
        u64::try_from(npc.health).unwrap_or(u64::MAX) * (u64::from(u32::MAX) + 1)
            / u64::try_from(npc.total_health).unwrap_or(1).max(1)
    } else {
        u64::MAX
    }
}
