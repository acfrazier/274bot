//! Player-side marks that an attack on the local player leaves in the snapshot.
//!
//! Most attack handlers in the pinned content send at least one of these in
//! the cycle that they close the player's chat, because the engine writes
//! `PLAYER_INFO` (animation, spot animation, hitmarks) and the zone update
//! (projectiles) before it flushes the interface packets
//! (`World.ts:1105-1123`):
//!
//! - melee: the defend animation (`npc_combat.rs2:70`), then `if_close` and the
//!   hit (`npc_combat_melee.rs2:36-47`). A melee NPC on the default handler at
//!   0 hitpoints sends the animation and no hit
//!   (`npc_combat_melee.rs2:40-43`);
//! - ranged: `if_close`, the defend animation and a projectile
//!   (`npc_combat_ranged.rs2:38,48,52`). The hit follows after the flight;
//! - magic: `if_close`, then a spot animation on the player for a hit or a
//!   splash (`npc_combat_magic.rs2:92,109,119,149,159`). A splash queues no hit;
//! - a breath that is launched from range: `if_close`, a projectile and a
//!   delayed hit (`metal_dragon.rs2:36-70`);
//! - poison: `if_close` and a poison hitmark (`poison.rs2:36-40`).
//!
//! Only the projectile tells an attack by itself. A hitmark, an animation and
//! a spot animation can all come from a script that has nothing to do with an
//! attack. An NPC attack and a script's own damage use the same `damage_self`
//! (`npc_combat.rs2:346-355`, `damage.rs2:1-12`), so the hit carries no
//! source. A script's own climb, fall or teleport plays an animation or a
//! spot animation on the player (`quest_zombiequeen.rs2:395-406,530-556,
//! 1002-1035`). The marks therefore count as an attack only with a second
//! fact that content effects do not supply ([`AttackMarks::attack_landed`]):
//!
//! - an actor that targets the player plays a primary animation
//!   ([`AttackActor::attacks`]). The NPC attack animation is played in the
//!   cycle of the hit (`npc_combat.rs2:71`), the cast animation in the cycle
//!   of a spell (`npc_combat_magic.rs2:92-96`); a close-range dragon breath
//!   plays only an NPC animation and an NPC spot animation and sends no
//!   player mark (`elvarg.rs2:68-81`);
//! - an NPC that targets the player stands within melee reach of it and is not
//!   the conversation partner ([`AttackActor::attacks`]). A melee NPC acts on
//!   its target only from operable distance (`Npc.ts:944`), and the content
//!   itself tells a combatant from a conversation partner by the NPC's mode
//!   (`chat.rs2:330`: only an NPC that is not in `opplayer2` or `applayer2`
//!   is put into `playerfaceclose`). The client sees the facing, not the
//!   mode, so the partner is the one actor that is excluded. This covers a
//!   swing whose defend animation the player discards while an animation
//!   plays or is protected (`Player.ts:1922-1932`) and whose own animation is
//!   `null` (`misc_people.rs2:138-152`), and a handler that sends neither,
//!   such as the shadow spider (`shadow_spider.rs2:1-20`);
//! - a fight was already going on: an observation of the dialogue (its start
//!   included) showed an attacking actor while the health-bar window was
//!   raised ([`AttackMarks::fight_going`]). A window that an earlier fight
//!   left raised, with nothing attacking in view, is no fight: the monster is
//!   dead.
//!
//! A script's own damage (`damage_self`: the desert heat in
//! `desert_heat.rs2:118`, a failed search in `quest_zombiequeen.rs2:850-853`,
//! a guard's cuff in `camp_guard.rs2:110-112`), its own animation and a
//! poison tick (`poison.rs2:32-40`) leave none of these, so with no such actor
//! in view they do not count. A ranged or magic attacker that stands apart,
//! with its animation over and no projectile alive at the poll, is the one
//! attack that is not seen.

use std::num::NonZeroU64;

/// The local player's attack marks at one observation, packed in a non-zero
/// `u64`: the low 32 bits fold the newest hitmark stamp (every kind, poison
/// included), the local animation serial and the local spot animation stamp;
/// the high 32 bits hold the newest start cycle of a projectile that targets
/// the local player (0 when none is live). The packing is also the wire form
/// (`local_attack_marks`), where 0 reads as "no observation".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackMarks(NonZeroU64);

impl AttackMarks {
    /// Build the marks from their four sources.
    ///
    /// - `hit_stamp`: the largest expiry cycle of the four hitmark slots. The
    ///   client stamps a new hit `loop_cycle + 70`, so a later hit always has a
    ///   larger stamp and an expired slot keeps its old one.
    /// - `animation_serial`: the reception serial of the newest local
    ///   animation instruction. A repeated instruction with the same sequence
    ///   still moves it.
    /// - `spot_stamp`: the packet cycle of the newest local spot animation.
    /// - `projectile_start`: the newest start cycle among live projectiles that
    ///   target the local player, or 0. A live projectile leaves the client's
    ///   list when it lands, so only a start later than the baseline counts.
    pub fn new(
        hit_stamp: i32,
        animation_serial: u32,
        spot_stamp: i32,
        projectile_start: i32,
    ) -> Self {
        let mut fold: u32 = 0x811c_9dc5;
        for word in [hit_stamp as u32, animation_serial, spot_stamp as u32] {
            for byte in word.to_le_bytes() {
                fold = (fold ^ u32::from(byte)).wrapping_mul(0x0100_0193);
            }
        }
        let events = u64::from(fold.max(1));
        let start = u64::from(projectile_start.max(0) as u32) << 32;
        Self(NonZeroU64::new(start | events).expect("the folded events are at least 1"))
    }

    /// Read the packed wire form. `0` is the wire's "no observation".
    pub fn from_wire(raw: u64) -> Option<Self> {
        NonZeroU64::new(raw).map(Self)
    }

    /// The packed wire form, never zero.
    pub fn to_wire(self) -> u64 {
        self.0.get()
    }

    fn events(self) -> u32 {
        self.0.get() as u32
    }

    fn projectile_start(self) -> u32 {
        (self.0.get() >> 32) as u32
    }

    /// Whether a mark landed after `baseline`: a hit, an animation, a spot
    /// animation, or a projectile that started later than any the baseline
    /// saw. Reads of the same state are equal.
    pub fn after(self, baseline: Self) -> bool {
        self.events() != baseline.events() || self.projectile_start() > baseline.projectile_start()
    }

    /// Whether a projectile that targets the local player started later than
    /// any that the baseline saw.
    fn projectile_after(self, baseline: Self) -> bool {
        self.projectile_start() > baseline.projectile_start()
    }

    /// Whether an attack landed on the local player after `baseline`, the
    /// marks of the start of a dialogue. This is the one rule for the Quester
    /// and the compat dialog.
    ///
    /// A projectile after the baseline is an attack: the handlers above (ranged,
    /// magic, breath) are the ones that aim a projectile at the player. A hit,
    /// an animation or a spot animation is
    /// one only with `fight_going` (see [`AttackMarks::fight_going`]) or with
    /// `attacker`, an actor that [`AttackActor::attacks`]: a script's own
    /// damage sends a hitmark, and a script's own climb, fall or teleport
    /// plays an animation or a spot animation on the player, so none of them
    /// tells an attack by itself. With no baseline or no marks the answer is
    /// `true`: the caller then keeps its other evidence rule.
    pub fn attack_landed(
        baseline: Option<Self>,
        now: Option<Self>,
        fight_going: bool,
        attacker: bool,
    ) -> bool {
        let (Some(baseline), Some(now)) = (baseline, now) else {
            return true;
        };
        now.projectile_after(baseline)
            || (now.events() != baseline.events() && (fight_going || attacker))
    }

    /// Whether a fight is going on, after one more observation of a dialogue
    /// (call it with `was_going` false at the start): it was, or the
    /// health-bar window is raised now and an actor attacks the player. A
    /// player who hits back discards the defend animation of the next hit
    /// (`Player.ts:1922-1932`), and the attacker's animation can be over at
    /// the poll, so in a fight that was seen a hit is all the evidence there
    /// is. A raised window alone is not a fight: it outlives the monster that
    /// raised it by 300 client cycles, and a script's own damage in that time
    /// would count.
    pub fn fight_going(was_going: bool, in_combat: bool, attacker: bool) -> bool {
        was_going || (in_combat && attacker)
    }
}

/// What the rule reads from one visible NPC or player. The callers map their
/// own rows to it: the Quester from `NpcView` and `PlayerView`, the compat
/// dialog from its posted scene rows.
#[derive(Debug, Clone, Copy)]
pub struct AttackActor {
    /// The actor faces the local player (its `target` is the local player).
    pub targets_local_player: bool,
    /// The actor's primary animation id, -1 for none. A walking actor has none.
    pub animation: i32,
    /// Chebyshev distance from the actor's south-west tile to the player.
    pub distance: i32,
    /// The actor's footprint in tiles; 0 or 1 for a small one.
    pub size: i32,
    /// The actor is the NPC that the dialogue talks to.
    pub partner: bool,
}

impl AttackActor {
    /// Whether the actor shows that it attacks the local player: it targets
    /// the player and plays an animation, or stands within melee reach of the
    /// player and is not the conversation partner (see the module docs).
    pub fn attacks(self) -> bool {
        self.targets_local_player
            && (self.animation != -1 || (!self.partner && self.distance <= self.size.max(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::{AttackActor, AttackMarks};

    #[test]
    fn equal_state_has_no_mark_after_the_baseline() {
        let marks = AttackMarks::new(900, 4, 700, 0);
        assert!(!marks.after(marks));
        assert!(!AttackMarks::new(900, 4, 700, 0).after(marks));
    }

    #[test]
    fn each_source_moves_the_marks() {
        let base = AttackMarks::new(900, 4, 700, 5000);
        assert!(AttackMarks::new(1100, 4, 700, 5000).after(base), "a hit");
        assert!(
            AttackMarks::new(900, 5, 700, 5000).after(base),
            "an animation"
        );
        assert!(
            AttackMarks::new(900, 4, 1500, 5000).after(base),
            "a spot animation"
        );
        assert!(
            AttackMarks::new(900, 4, 700, 5400).after(base),
            "a projectile"
        );
    }

    #[test]
    fn an_expired_projectile_is_not_a_mark() {
        let base = AttackMarks::new(900, 4, 700, 5000);
        assert!(!AttackMarks::new(900, 4, 700, 0).after(base));
        assert!(!AttackMarks::new(900, 4, 700, 4000).after(base));
    }

    #[test]
    fn the_wire_form_is_never_zero_and_round_trips() {
        let marks = AttackMarks::new(0, 0, 0, 0);
        assert_ne!(marks.to_wire(), 0);
        assert_eq!(AttackMarks::from_wire(marks.to_wire()), Some(marks));
        assert_eq!(AttackMarks::from_wire(0), None);
    }

    fn actor(targets_local_player: bool, animation: i32, distance: i32) -> AttackActor {
        AttackActor {
            targets_local_player,
            animation,
            distance,
            size: 1,
            partner: false,
        }
    }

    #[test]
    fn an_actor_attacks_when_it_plays_an_animation_or_stands_beside_the_player() {
        // The NPC attack animation (`npc_combat.rs2:71`), at any distance.
        assert!(actor(true, 390, 3).attacks());
        // No animation and beside the player: a swing whose animation is
        // `null`, or the shadow spider (`shadow_spider.rs2:1-20`).
        assert!(actor(true, -1, 1).attacks());
        // Facing from afar with no animation is a hunter on its way.
        assert!(!actor(true, -1, 2).attacks());
        // An actor that faces someone else attacks nobody here.
        assert!(!actor(false, 390, 1).attacks());
        // A large NPC stands beside the player at its footprint.
        let large = AttackActor {
            size: 3,
            ..actor(true, -1, 3)
        };
        assert!(large.attacks());
        assert!(!AttackActor {
            distance: 4,
            ..large
        }
        .attacks());
    }

    #[test]
    fn the_conversation_partner_attacks_only_by_animating() {
        let partner = AttackActor {
            partner: true,
            ..actor(true, -1, 1)
        };
        assert!(!partner.attacks(), "the partner faces and stands beside");
        assert!(AttackActor {
            animation: 390,
            ..partner
        }
        .attacks());
    }

    #[test]
    fn only_a_projectile_is_an_attack_without_a_second_fact() {
        let base = Some(AttackMarks::new(900, 4, 700, 5000));
        let hit = Some(AttackMarks::new(1100, 4, 700, 5000));
        let animation = Some(AttackMarks::new(900, 5, 700, 5000));
        let spot = Some(AttackMarks::new(900, 4, 1500, 5000));
        let projectile = Some(AttackMarks::new(900, 4, 700, 5400));
        // A script's own damage, a zero hit and a poison tick: a hitmark only.
        // A script's own climb or fall: an animation or a spot animation only.
        for marks in [hit, animation, spot] {
            assert!(!AttackMarks::attack_landed(base, marks, false, false));
            // The same mark with an attacking actor, or in a fight that was seen.
            assert!(AttackMarks::attack_landed(base, marks, false, true));
            assert!(AttackMarks::attack_landed(base, marks, true, false));
        }
        // A projectile needs neither.
        assert!(AttackMarks::attack_landed(base, projectile, false, false));
        // An attacking actor without any new mark is no attack.
        assert!(!AttackMarks::attack_landed(base, base, true, true));
        // With no baseline or no marks the earlier evidence rule holds.
        assert!(AttackMarks::attack_landed(None, hit, false, false));
        assert!(AttackMarks::attack_landed(base, None, false, false));
    }

    #[test]
    fn a_fight_is_going_once_the_window_and_an_attacker_were_seen() {
        assert!(AttackMarks::fight_going(true, false, false));
        assert!(AttackMarks::fight_going(false, true, true));
        assert!(!AttackMarks::fight_going(false, true, false));
        assert!(!AttackMarks::fight_going(false, false, true));
    }
}
