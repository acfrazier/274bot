//! The Quester's sticky NPC target: which NPC the last `interact` or `use_on`
//! click chose, and how long that choice stays valid.
//!
//! A Prod moves its sheep one tile (`diseased_sheep.rs2:88`) and three sheep
//! of a kind stand together (`m40_52.jm2:7334-7345`), so the nearest match
//! changes from one operation to the next. The pin keeps the repeated clicks
//! of one loop on one NPC. The snapshot gives an NPC no instance token (no
//! spawn tick: `api::snapshot::NpcView` has its slot index, type, tiles and
//! level), and the engine reuses a freed slot index for a later NPC
//! (`EntityList.ts:21-30, 78-87`). So an NPC counts as the pinned one only
//! while it keeps the pinned slot index, type and level and its `network`
//! tile (the packet-time position; the rendered `tile` can lag it) is within
//! [`FOLLOW_RADIUS`] tiles of where it was last seen.
//! The ambiguity that remains is between the last two usable sightings: a new
//! NPC of the same type that took the freed slot index within
//! [`FOLLOW_RADIUS`] of the last sighting counts as the pinned one. The
//! Quester follows the pin on every tick it runs, but a frame without an NPC
//! list keeps the last sighting and a paused runner does not update it, so
//! those two sightings can be more than one tick apart. The pin is a soft
//! preference: the chooser still checks the operation, area and reachability.
//!
//! The pin belongs to one exact scope ([`NpcScope`]): the Quester starts a
//! new scope, and clears the pin, at every change of its active sequence or
//! prelude, at a relog and at the start of a queued Path. A pin is admitted
//! only in the scope it was set in. It is also cleared when its NPC is gone or
//! no longer the same instance.

use api::snapshot::NpcView;
use std::num::NonZeroU16;

/// Most tiles (either axis) an NPC may move between two sightings and still
/// count as the same instance. An NPC walks one tile and runs two in a tick,
/// so a followed NPC never leaves this radius between two ticks.
pub(crate) const FOLLOW_RADIUS: i32 = 4;

const AXIS_BITS: u32 = 14;
const AXIS_MASK: u32 = (1 << AXIS_BITS) - 1;
const LEVEL_SHIFT: u32 = 2 * AXIS_BITS;

/// What one sighting of an NPC records: enough to tell the same instance on
/// the next tick and to reject a different NPC that reused its slot index.
/// 8 bytes, with a niche.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NpcSighting {
    index: u16,
    /// The type id plus one: nonzero, so `Option<NpcSighting>` stays 8 bytes.
    npc_type: NonZeroU16,
    /// Level (2 bits), z (14 bits) and x (14 bits) of the last sighting.
    tile: u32,
}

impl NpcSighting {
    /// The sighting of `npc`, or `None` when its index, type or tile does not
    /// fit the compact record (the engine holds at most 16383 NPCs,
    /// `Environment.ts:7`; the world is 16384 tiles wide, on 4 levels).
    pub(crate) fn of(npc: &NpcView) -> Option<Self> {
        Some(Self {
            index: u16::try_from(npc.index).ok()?,
            npc_type: NonZeroU16::new(u16::try_from(npc.r#type?.checked_add(1)?).ok()?)?,
            tile: pack(npc.network)?,
        })
    }

    /// The slot index of the sighted NPC.
    pub(crate) fn index(&self) -> usize {
        usize::from(self.index)
    }

    /// Whether `npc` is the sighted instance: the same slot index, type and
    /// level, standing within [`FOLLOW_RADIUS`] of the last sighting.
    pub(crate) fn admits(&self, npc: &NpcView) -> bool {
        let Some(now) = Self::of(npc) else {
            return false;
        };
        now.index == self.index
            && now.npc_type == self.npc_type
            && (now.tile >> LEVEL_SHIFT) == (self.tile >> LEVEL_SHIFT)
            && axis_gap(now.tile, self.tile, 0) <= FOLLOW_RADIUS
            && axis_gap(now.tile, self.tile, AXIS_BITS) <= FOLLOW_RADIUS
    }

    /// Moves the sighting to where `npc` stands now. Call it for an `npc`
    /// that [`Self::admits`] returned true for.
    pub(crate) fn follow(&mut self, npc: &NpcView) {
        if let Some(tile) = pack(npc.network) {
            self.tile = tile;
        }
    }
}

fn pack(tile: api::WorldTile) -> Option<u32> {
    let axis = |value: i32| u32::try_from(value).ok().filter(|v| *v <= AXIS_MASK);
    let level = u32::try_from(tile.level).ok().filter(|level| *level < 4)?;
    Some(axis(tile.x)? | axis(tile.z)? << AXIS_BITS | level << LEVEL_SHIFT)
}

fn axis_gap(a: u32, b: u32, shift: u32) -> i32 {
    let (a, b) = ((a >> shift) & AXIS_MASK, (b >> shift) & AXIS_MASK);
    // Both are below 2^14, so the difference fits an i32.
    a.abs_diff(b) as i32
}

/// One scope of the Quester's NPC pin: a generation number that the Quester
/// increments at every change of its active sequence or prelude, at a relog
/// and at the start of a queued Path. The default (0) is the scope of a frame
/// outside any Quester tick.
///
/// A u32 cannot wrap within one Quester run: that needs 2^32 scope changes,
/// and a change happens at most a few times a tick (more than 20 years of
/// 600 ms ticks). The Quester also clears the pin at every change, so a pin
/// of an older generation is gone before a new step can read it, and a new
/// Path's Quester (whose count starts again) clears the pin when it starts.
/// Equality is the second guard, not the only one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpcScope(u32);

impl NpcScope {
    /// The scope after this one.
    pub(crate) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// The Quester's pinned NPC and the scope it was set in. 12 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpcPin {
    /// The scope the sighting was set in.
    scope: NpcScope,
    sighting: Option<NpcSighting>,
}

impl NpcPin {
    /// The pinned NPC, if it was pinned in `scope`. A pin of another scope is
    /// never admitted.
    pub(crate) fn sighting(&self, scope: NpcScope) -> Option<NpcSighting> {
        self.sighting.filter(|_| self.scope == scope)
    }

    /// A click in `scope` chose the NPC of `sighting` (or chose none this pin
    /// can describe, which clears it).
    pub(crate) fn set(&mut self, scope: NpcScope, sighting: Option<NpcSighting>) {
        *self = Self { scope, sighting };
    }

    /// Clears the pin: the Quester's scope changed.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A Quester tick in `scope` saw `npcs`. The pin follows its NPC to where
    /// it stands, and is cleared when the NPC is gone or no longer the same
    /// instance, or when the pin belongs to another scope. `npcs` is `None`
    /// while the frame shows no NPC list, which proves nothing either way.
    pub(crate) fn follow(&mut self, scope: NpcScope, npcs: Option<&[NpcView]>) {
        if self.scope != scope {
            self.clear();
            return;
        }
        let (Some(held), Some(npcs)) = (self.sighting.as_mut(), npcs) else {
            return;
        };
        match npcs
            .iter()
            .find(|npc| npc.index == held.index())
            .filter(|npc| held.admits(npc))
        {
            Some(npc) => held.follow(npc),
            None => self.clear(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use api::WorldTile;

    pub(crate) fn at(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    pub(crate) fn npc(index: usize, npc_type: usize, tile: WorldTile) -> NpcView {
        NpcView {
            index,
            r#type: Some(npc_type),
            name: Some("Sheep".into()),
            actions: vec![Some("Prod".into())],
            tile,
            distance: 1,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 8,
            total_health: 8,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: tile.level,
            size: 1,
            network: tile,
            x: 0,
            z: 0,
            yaw: 0,
        }
    }

    /// The scope `n` changes after the default one.
    fn scope(n: u32) -> NpcScope {
        (0..n).fold(NpcScope::default(), |scope, _| scope.next())
    }

    /// A pin on `sheep`, in scope 5.
    fn pinned(sheep: &NpcView) -> NpcPin {
        let mut pin = NpcPin::default();
        pin.set(scope(5), NpcSighting::of(sheep));
        pin
    }

    fn pinned_index(pin: &NpcPin, scope: NpcScope) -> Option<usize> {
        pin.sighting(scope).map(|sighting| sighting.index())
    }

    #[test]
    fn the_sighting_and_the_pin_have_their_measured_sizes() {
        assert_eq!(std::mem::size_of::<NpcSighting>(), 8);
        assert_eq!(std::mem::size_of::<Option<NpcSighting>>(), 8);
        assert_eq!(std::mem::size_of::<NpcPin>(), 12);
        // The slot-owned cell was 64 B with a 4 B `Option<u16>` pin. The
        // Gatherer exclusive-heap tripwire has exactly this 8 B of headroom
        // (`gatherer_exclusive_heap_stays_inside_the_measured_native_bound`):
        // a larger pin or another field must shrink or raise that cap on purpose.
        // The u32 scope takes the 4 B the 16-bit scope hash and its padding held.
        assert_eq!(std::mem::size_of::<NpcScope>(), 4);
        assert_eq!(std::mem::size_of::<crate::quester::QuesterRetained>(), 72);
    }

    #[test]
    fn a_sighting_admits_only_the_same_index_type_level_and_a_near_tile() {
        let sheep = npc(7, 100, at(2600, 3390));
        let sighting = NpcSighting::of(&sheep).unwrap();
        assert!(sighting.admits(&sheep));
        assert!(sighting.admits(&npc(7, 100, at(2604, 3386))), "radius edge");
        assert!(
            !sighting.admits(&npc(7, 100, at(2605, 3390))),
            "past the radius"
        );
        assert!(
            !sighting.admits(&npc(7, 100, at(2600, 3395))),
            "past the radius"
        );
        assert!(
            !sighting.admits(&npc(8, 100, at(2600, 3390))),
            "another index"
        );
        assert!(
            !sighting.admits(&npc(7, 101, at(2600, 3390))),
            "another type"
        );
        let other_level = WorldTile {
            level: 1,
            ..at(2600, 3390)
        };
        assert!(!sighting.admits(&npc(7, 100, other_level)), "another level");
    }

    /// The sighting follows `network` (`views.rs`: packet-time position), not
    /// the rendered `tile`: a stale render must not hide a reused slot, and
    /// a render that moved must not end a pin whose network tile did not.
    #[test]
    fn the_sighting_tracks_the_network_tile_not_the_rendered_tile() {
        let sheep = npc(7, 100, at(2600, 3390));
        let sighting = NpcSighting::of(&sheep).unwrap();
        // Rendered tile frozen, network jumped 10 tiles: a reused slot.
        let mut reused = npc(7, 100, at(2600, 3390));
        reused.network = at(2610, 3390);
        assert!(!sighting.admits(&reused));
        // Rendered tile far away (a lagging render), network within the radius.
        let mut lagging = npc(7, 100, at(2640, 3390));
        lagging.network = at(2602, 3390);
        assert!(sighting.admits(&lagging));
        // Following moves the sighting to the network tile.
        let mut followed = sighting;
        followed.follow(&lagging);
        assert!(followed.admits(&lagging));
        let mut far_net = npc(7, 100, at(2602, 3390));
        far_net.network = at(2607, 3390);
        assert!(
            !followed.admits(&far_net),
            "5 tiles from the followed network tile"
        );
    }

    #[test]
    fn a_sighting_that_does_not_fit_the_record_is_refused() {
        assert!(NpcSighting::of(&npc(70_000, 1, at(1, 1))).is_none());
        assert!(NpcSighting::of(&npc(1, 70_000, at(1, 1))).is_none());
        assert!(NpcSighting::of(&npc(1, 1, at(20_000, 1))).is_none());
        assert!(NpcSighting::of(&npc(1, 1, at(-1, 1))).is_none());
        let mut typeless = npc(1, 1, at(1, 1));
        typeless.r#type = None;
        assert!(NpcSighting::of(&typeless).is_none());
    }

    #[test]
    fn follow_moves_with_the_npc_and_clears_a_gone_one() {
        let mut pin = pinned(&npc(7, 100, at(2600, 3390)));
        // The NPC moves two tiles a tick: the pin follows, so a long walk
        // never leaves the radius between two ticks.
        for step in 1..=10 {
            let moved = [npc(7, 100, at(2600 + 2 * step, 3390))];
            pin.follow(scope(5), Some(&moved));
            assert_eq!(pinned_index(&pin, scope(5)), Some(7), "step {step}");
        }
        // No NPC list in the frame: nothing is proved.
        pin.follow(scope(5), None);
        assert_eq!(pinned_index(&pin, scope(5)), Some(7));
        // Gone.
        pin.follow(scope(5), Some(&[]));
        assert_eq!(pinned_index(&pin, scope(5)), None);
    }

    #[test]
    fn follow_clears_a_pin_whose_index_was_reused() {
        let sheep = npc(7, 100, at(2600, 3390));
        // Same index, another type, same tile.
        let mut pin = pinned(&sheep);
        pin.follow(scope(5), Some(&[npc(7, 101, at(2600, 3390))]));
        assert_eq!(pinned_index(&pin, scope(5)), None);
        // Same index and type, far from the last sighting (a new spawn).
        let mut pin = pinned(&sheep);
        pin.follow(scope(5), Some(&[npc(7, 100, at(2640, 3390))]));
        assert_eq!(pinned_index(&pin, scope(5)), None);
        // Same index and type, another level.
        let mut pin = pinned(&sheep);
        let other_level = WorldTile {
            level: 1,
            ..at(2600, 3390)
        };
        pin.follow(scope(5), Some(&[npc(7, 100, other_level)]));
        assert_eq!(pinned_index(&pin, scope(5)), None);
    }

    /// A pin is admitted only in the exact scope it was set in: never in a
    /// later or an earlier scope, and never outside a Quester (the default
    /// scope).
    #[test]
    fn a_pin_of_another_scope_is_never_admitted() {
        let sheep = npc(7, 100, at(2600, 3390));
        let pin = pinned(&sheep);
        assert_eq!(pinned_index(&pin, scope(5)), Some(7));
        for other in [scope(0), scope(4), scope(6), scope(7)] {
            assert_eq!(pinned_index(&pin, other), None, "{other:?}");
        }
        // A click in the new scope pins under it, and the old scope no longer
        // sees it.
        let mut pin = pin;
        pin.set(scope(6), NpcSighting::of(&sheep));
        assert_eq!(pinned_index(&pin, scope(6)), Some(7));
        assert_eq!(pinned_index(&pin, scope(5)), None);
        // The count wraps only after 2^32 changes.
        assert_eq!(NpcScope(u32::MAX).next(), NpcScope::default());
    }

    #[test]
    fn follow_in_another_scope_and_clear_drop_the_pin() {
        let sheep = npc(7, 100, at(2600, 3390));
        let npcs = [sheep.clone()];
        let mut pin = pinned(&sheep);
        // The same scope keeps it.
        pin.follow(scope(5), Some(&npcs));
        assert_eq!(pinned_index(&pin, scope(5)), Some(7));
        // A tick in another scope drops it, even though the NPC still stands
        // where it did, so a later return to scope 5 cannot revive it.
        pin.follow(scope(6), Some(&npcs));
        assert_eq!(pin, NpcPin::default());
        assert_eq!(pinned_index(&pin, scope(5)), None);
        let mut pin = pinned(&sheep);
        pin.clear();
        assert_eq!(pin, NpcPin::default());
    }

    /// `follow` runs on every Quester tick: it only reads the NPC list.
    #[test]
    fn follow_allocates_nothing_over_a_full_npc_list() {
        let npcs: Vec<NpcView> = (0..200)
            .map(|index| npc(index, 100, at(2600 + (index as i32 % 3), 3390)))
            .collect();
        let mut pin = pinned(&npcs[7]);
        let measured = allocation_counter::measure(|| {
            for _ in 0..1000 {
                pin.follow(scope(5), Some(&npcs));
            }
        });
        assert_eq!(measured.count_total, 0);
        assert_eq!(pinned_index(&pin, scope(5)), Some(7));
    }
}
