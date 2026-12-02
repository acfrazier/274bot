mod travel;
use super::production::*;
use crate::*;
use std::sync::{Arc, Mutex};
pub(super) use travel::{follow_step, nav_kit_steps, tele_step};

/// Lumbridge courtyard stand where the two-bot trade meets.
const TRADE_COURTYARD: WorldTile = WorldTile {
    x: 3220,
    z: 3220,
    level: 0,
};

const KQ_BANK: WorldTile = WorldTile {
    x: 3308,
    z: 3120,
    level: 0,
};
const KQ_LAIR: WorldTile = WorldTile {
    x: 3508,
    z: 9493,
    level: 0,
};
/// Whole-run watchdog for `jive_kq_four` (JIVE-KQ-1024).
///
/// Measured passing receipts (counted ticks / elapsed seconds):
/// diagnosis 2,643/1,641.616, 2,818/1,739.422, 2,343/1,490.066;
/// first fix series 2,426/1,501.433, 2,531/1,566.269,
/// 2,471/1,531.477; final series 2,283/1,416.660, 2,545/1,573.469,
/// 2,857/1,763.554, 2,441/1,512.262. Every completed pass fits
/// under 1,800 s. Two oracle stalls were censored at this deadline
/// (2,893 ticks / 1,800.016 s and 2,904 ticks / 1,800.009 s). A
/// censored time is a lower bound, not a completion time, so it
/// does not size this watchdog. Those stalls waited for
/// `restock_overlap`, a chance interleaving that is now an
/// observation, not a gate (see [`KqFleetWitness::complete`]).
/// A run that meets every gated term no longer waits for it.
/// Only completed runs of the observation-only witness size this value.
/// Round 2 (`319e12b74`, `JIVE-KQ-1024/fix-r2/watchdog-r2.json`) passed in
/// 1,483.755, 1,601.719, 1,744.640 and 1,576.639 s; a measurement series
/// with the watchdog raised to 3,600 s (`ca840ae7e`,
/// `JIVE-KQ-1024/measure/watchdog-measure.json`) passed in 1,585.567,
/// 1,554.588, 2,163.141 and 1,334.132 s. Elapsed time follows kills per
/// slot inside the two trips (three kills at 1,334 s, five or six at
/// 2,163 s). 2,596 s is the slowest completed run plus 20 %, rounded up
/// (2,163.141 × 1.2 = 2,595.769); 2,094 s would have cut off that run.
/// The content gives no hard upper bound: fight length and the
/// local-visibility witness terms can require a third trip.
const KQ_WATCHDOG: Duration = Duration::from_secs(2_596);
/// Selected-revision Kalphite Queen drops which cannot be confused with the
/// seeded loadout. Ammunition is deliberately excluded: recovered arrows
/// are not boss-loot evidence. Banking a listed drop is an observation,
/// never a gate: the Queen's table rolls `random(128)` and 27 of those
/// rolls drop items outside this list: mithril, iron and rune arrows (15),
/// law runes (5) and the amulet of power (7); the last two are also in the
/// seeded loadout (`lostcity-289/content/scripts/drop
/// tables/scripts/kalphite_queen.rs2:82-87,96-97,102-103`), so a sequence of
/// legitimate kills can bank no listed item (JIVE-KQ-1024 round 3).
const KQ_LOOT_IDS: &[i32] = &[
    1245, 565, 1452, 560, 3140, 1249, 554, 985, 987, 3053, 379, 561, 1462, 413, 1359, 1113, 830,
    1247, 1347, 2366, 1617, 1621, 1619, 1623, 246,
];

type PairPrepBarrier = crate::named_predicates::CompanionPrepBarrier;
#[derive(Default)]
struct ClueSlotWitness {
    name: Option<String>,
    initial_inv: Vec<(i32, i32)>,
    hp_baseline: Option<i32>,
    hp_unchanged: bool,
    saw_peer: bool,
    lobby: bool,
    offer: bool,
    confirm: bool,
    pen: bool,
    casket: bool,
    clue_consumed: bool,
    forfeit_yes: bool,
    win: bool,
    returned: bool,
}

/// The clue solver's reward-bank record, in the snapshot ticks of the host log
/// (`seat-page tick=`, `native-packet ... tick=`), so each field lines up with
/// the host's receipts. The reward ids are the pack's new items when the casket
/// opened; every other id of the solver's initial pack is its equipment.
/// Read-only reporting state: no witness latch reads it.
#[derive(Default)]
struct ClueBankRecord {
    /// The bank counts of the watched ids at the previous loaded observation.
    banked: Vec<(i32, i32)>,
    baselined: bool,
    bank_opened: Option<u32>,
    reward_first: Option<u32>,
    reward_last: Option<u32>,
    reward_rises: u32,
    equipment_first: Option<u32>,
    equipment_last: Option<u32>,
    equipment_rises: u32,
    /// The first observation of the bank closed after a reward deposit.
    closed: Option<u32>,
    /// The first tick of the trailing status wait.
    status_from: Option<u32>,
}

impl ClueBankRecord {
    /// One observation of the solver at `tick`: `open` is whether a bank modal
    /// is up, `bank` reads the open and loaded bank's count of an id (`None`:
    /// no loaded bank).
    fn observe(
        &mut self,
        tick: u32,
        open: bool,
        bank: Option<&dyn Fn(i32) -> i32>,
        reward_ids: &[i32],
        initial: &[(i32, i32)],
    ) {
        if let Some(bank) = bank {
            self.bank_opened.get_or_insert(tick);
            let equipment = initial.iter().map(|(id, _)| *id);
            let watched: Vec<i32> = reward_ids
                .iter()
                .copied()
                .chain(equipment.filter(|id| !reward_ids.contains(id)))
                .collect();
            for id in watched {
                let now = bank(id);
                let before = self
                    .banked
                    .iter()
                    .find(|(seen, _)| *seen == id)
                    .map(|(_, count)| *count);
                match self.banked.iter_mut().find(|(seen, _)| *seen == id) {
                    Some((_, count)) => *count = now,
                    None => self.banked.push((id, now)),
                }
                // The first loaded observation is the baseline, never a
                // deposit: a bank may hold older stock.
                if !self.baselined || before.is_none_or(|before| now <= before) {
                    continue;
                }
                if reward_ids.contains(&id) {
                    self.reward_first.get_or_insert(tick);
                    self.reward_last = Some(tick);
                    self.reward_rises += 1;
                } else {
                    self.equipment_first.get_or_insert(tick);
                    self.equipment_last = Some(tick);
                    self.equipment_rises += 1;
                }
            }
            self.baselined = true;
        }
        if !open && self.reward_first.is_some() {
            self.closed.get_or_insert(tick);
        }
    }

    /// The trailing status wait: `true` once `ticks` observed ticks have
    /// passed since its first call. It starts when the oracle's own close
    /// step has ended, so it counts from the observed close and needs no
    /// latch of the record to be set.
    fn status_wait_done(&mut self, tick: u32, ticks: u32) -> bool {
        let from = *self.status_from.get_or_insert(tick);
        tick >= from + ticks
    }

    fn summary(&self, reward_ids: &[i32]) -> String {
        let tick = |tick: Option<u32>| tick.map_or_else(|| "none".to_owned(), |t| t.to_string());
        format!(
            "clue bank record (snapshot ticks): reward_ids={reward_ids:?} bank_opened={} \
             reward_deposit first={} last={} rises={} equipment_deposit first={} last={} \
             rises={} bank_closed={}",
            tick(self.bank_opened),
            tick(self.reward_first),
            tick(self.reward_last),
            self.reward_rises,
            tick(self.equipment_first),
            tick(self.equipment_last),
            self.equipment_rises,
            tick(self.closed),
        )
    }
}

#[derive(Default)]
pub(crate) struct ClueFleetWitness {
    started: bool,
    slots: [ClueSlotWitness; 2],
    reward_ids: Vec<i32>,
    reward_banked: bool,
    bank: ClueBankRecord,
}

impl ClueFleetWitness {
    pub(crate) fn start(&mut self) {
        self.started = true;
    }

    pub(crate) fn observe(&mut self, slot_index: usize, snap: &GameSnapshot) {
        if !self.started || !snap.ingame() || snap.scene_state() != 2 {
            return;
        }
        // The counterpart by its own name, not any named player nearby.
        let saw_peer = self.slots[1 - slot_index]
            .name
            .as_deref()
            .is_some_and(|peer| {
                snap.players().iter().any(|player| {
                    player
                        .actor
                        .name
                        .as_deref()
                        .is_some_and(|name| same_player(name, peer))
                })
            });
        let slot = &mut self.slots[slot_index];
        if slot.name.is_none() {
            slot.name = pair_local_name(snap).map(str::to_owned);
            slot.initial_inv = snap.inv().to_vec();
            slot.hp_baseline = Some(pair_effective_stat(snap, 3));
            slot.hp_unchanged = true;
        }
        if let Some(baseline) = slot.hp_baseline {
            slot.hp_unchanged &= pair_effective_stat(snap, 3) == baseline;
        }
        slot.saw_peer |= saw_peer;
        slot.lobby |= pair_near(snap, DUEL_CHALLENGE, 8);
        let exact_obstacles = pair_varp(snap, 286) == Some(1024);
        slot.offer |= snap.modals().main == 6575
            && exact_obstacles
            && snap.widgets().iter().any(|widget| {
                widget.component_id == 6671
                    && widget
                        .text
                        .as_deref()
                        .is_some_and(|text| !text.trim().is_empty())
            });
        slot.confirm |= snap.modals().main == 6412 && exact_obstacles;
        // 289 duelarena.dbrow:7-11 lets the server choose any obstacle pen
        // and any square in it; a radius around the first pen misses its edge.
        let in_pen = snap.tile().is_some_and(|(x, z, level)| {
            level == 0 && DUEL_FIGHT_PENS[3..].iter().any(|pen| within(*pen, x, z))
        });
        slot.pen |= in_pen;
        slot.casket |= pair_inv_id(snap, 3555) > 0;
        slot.clue_consumed |= slot.casket && pair_inv_id(snap, 3554) == 0;
        slot.forfeit_yes |= snap
            .chat_options()
            .iter()
            .any(|option| option.text.trim().eq_ignore_ascii_case("yes"));
        slot.win |= snap.modals().main == 6733;
        slot.returned |= slot.pen && !in_pen && pair_inv_id(snap, 3554) == 0;

        if slot_index == 0 && slot.casket && pair_inv_id(snap, 3555) == 0 {
            for (id, count) in snap.inv() {
                let initial = slot
                    .initial_inv
                    .iter()
                    .filter(|(initial_id, _)| initial_id == id)
                    .map(|(_, initial_count)| *initial_count)
                    .sum::<i32>();
                if *count > initial && !self.reward_ids.contains(id) {
                    self.reward_ids.push(*id);
                }
            }
        }
        if slot_index == 0 && snap.bank_component_id() >= 0 && snap.bank_loaded() {
            self.reward_banked |= self.reward_ids.iter().any(|id| pair_bank_id(snap, *id) > 0);
        }
        if slot_index == 0 {
            let in_bank = |id| pair_bank_id(snap, id);
            let open = snap.bank_component_id() >= 0;
            let bank_loaded = open && snap.bank_loaded();
            self.bank.observe(
                snap.tick(),
                open,
                bank_loaded.then_some(&in_bank as &dyn Fn(i32) -> i32),
                &self.reward_ids,
                &self.slots[0].initial_inv,
            );
        }
    }

    /// The solver's bank record for the receipt (deferred-acceptance item 7
    /// of the native seat answer wake): read-only, never a gate.
    pub(crate) fn terminal_summary(&self) -> String {
        self.bank.summary(&self.reward_ids)
    }

    pub(crate) fn status_wait_done(&mut self, tick: u32, ticks: u32) -> bool {
        self.bank.status_wait_done(tick, ticks)
    }

    pub(crate) fn identities_ready(&self) -> bool {
        let names = self
            .slots
            .iter()
            .filter_map(|slot| slot.name.as_deref())
            .collect::<Vec<_>>();
        names.len() == 2 && names[0] != names[1] && self.slots.iter().all(|slot| slot.saw_peer)
    }

    pub(crate) fn handshake_complete(&self) -> bool {
        self.identities_ready()
            && self
                .slots
                .iter()
                .all(|slot| slot.lobby && slot.offer && slot.confirm && slot.pen)
    }

    pub(crate) fn trail_complete(&self) -> bool {
        let solver = &self.slots[0];
        solver.casket
            && solver.clue_consumed
            && solver.forfeit_yes
            && solver.returned
            && !self.reward_ids.is_empty()
            && self.slots[1].win
            && self.slots[1].returned
    }

    pub(crate) fn complete(&self) -> bool {
        self.handshake_complete()
            && self.trail_complete()
            && self.reward_banked
            && self.slots.iter().all(|slot| slot.hp_unchanged)
    }
}

/// The first observation that cleared one slot's `survived` latch: the
/// snapshot tick, the observed hitpoints, the world tile, and the newest
/// chat line in that snapshot, if any. Recorded once, at the transition,
/// so a real death is diagnosable from the receipt alone. The earlier
/// witness kept only the false latch, and one run's receipt could not
/// distinguish a death from an unreceived stat (INT-BATCH-1024E).
struct KqSurvivalClear {
    tick: u32,
    hp: i32,
    tile: Option<(i32, i32, i32)>,
    chat: Option<String>,
}

#[derive(Default)]
struct KqSlotWitness {
    name: Option<String>,
    survived: bool,
    strength_baseline: Option<i32>,
    ranged_baseline: Option<i32>,
    pack_ready: bool,
    kit_equipped: bool,
    pass_ready: bool,
    pass_bank_seen: bool,
    pass_shop_seen: bool,
    pass_source_complete: bool,
    bank_activity: bool,
    bank_departed: bool,
    at_bank_now: bool,
    surface_rope: bool,
    upper_rope: bool,
    surface_party: bool,
    upper_party: bool,
    lair_entries: u8,
    was_in_lair: bool,
    in_lair_now: bool,
    fighting_now: bool,
    ground_alive: bool,
    flying_alive: bool,
    flying_zero: bool,
    flying_was_visible: bool,
    kills: u8,
    disappearances: u8,
    melee_formation: bool,
    ranged_formation: bool,
    strength_gain: bool,
    ranged_gain: bool,
    second_entry_xp: Option<(i32, i32)>,
    second_attack: bool,
    food_eaten: bool,
    food_eaten_at: Option<(i32, i32)>,
    xp_after_food: bool,
    boosted: bool,
    camelot_escape: bool,
    duel_escape: bool,
    ring_spent: bool,
    /// Listed-loot observations only (see [`KQ_LOOT_IDS`]). Which drop a
    /// kill rolls is a chance outcome, so these fields never gate the
    /// run. The fleet value reaches the receipt through
    /// [`KqFleetWitness::terminal_summary`].
    loot_ground: Option<i32>,
    loot_collected: bool,
    loot_banked: bool,
    /// The first received-stats observation of hitpoints 0, if one ever
    /// cleared `survived`. Read-only reporting state.
    survival_cleared: Option<KqSurvivalClear>,
    bank_returns: u8,
    bank_return_latched: bool,
    safely_banked: bool,
    /// This slot was observed at least once after the safe finish
    /// began ([`KqFleetWitness::begin_finish`]).
    finish_observed: bool,
    /// This slot's latest post-finish observation showed its bank
    /// closed. Recomputed from every post-finish snapshot, never
    /// latched from an earlier one and never from the historical
    /// `safely_banked` flag: a bank seen open after the finish
    /// revokes it until a later snapshot shows the bank closed.
    finish_closed: bool,
    /// Last observed state for the terminal failure summary:
    /// world tile, snapshot game tick, and bank component from this
    /// slot's most recent snapshot. Read-only reporting state; no
    /// witness latch reads it.
    last_tile: Option<(i32, i32, i32)>,
    last_tick: u32,
    last_bank_component: i32,
    /// Phase ticks for the terminal summary: fixed `GameSnapshot.tick`
    /// values, each set once at the existing witness transition and
    /// never overwritten. `tick_first_observed` is the slot's clock
    /// origin. Read-only reporting state; no witness latch and no
    /// pass condition reads these fields. The entry-2 kill tick is
    /// set only by a kill witnessed while `lair_entries == 2`, so a
    /// second kill during entry 1 never sets it.
    tick_first_observed: Option<u32>,
    tick_first_lair_entry: Option<u32>,
    tick_first_kill_entry1: Option<u32>,
    tick_first_bank_return: Option<u32>,
    tick_second_lair_entry: Option<u32>,
    tick_first_kill_entry2: Option<u32>,
    tick_second_bank_return: Option<u32>,
    tick_safely_banked: Option<u32>,
}

#[derive(Default)]
pub(crate) struct KqFleetWitness {
    started: bool,
    slots: [KqSlotWitness; 4],
    /// One member was restocking at the bank while another was
    /// fighting in the lair. That stagger follows food use,
    /// hitpoint loss, and the Queen's targeting, so it is a chance
    /// outcome. It is an observation recorded in the receipt
    /// through [`KqFleetWitness::terminal_summary`]. It never gates
    /// the run.
    restock_overlap: bool,
    premature_departure: bool,
    leader_had_two_ropes: bool,
    surface_rope_count: Option<i32>,
    surface_rope_valid: bool,
    upper_rope_valid: bool,
    /// The coordinated safe finish has begun: every KQ witness was met
    /// and the fleet's scripts were stopped through the product Stop
    /// path. Bank observations before this point do not count toward
    /// the finish.
    finish_started: bool,
}

impl KqFleetWitness {
    pub(crate) fn start(&mut self) {
        self.started = true;
    }

    pub(crate) fn is_started(&self) -> bool {
        self.started
    }

    pub(crate) fn observe(&mut self, slot_index: usize, snap: &GameSnapshot) {
        if !self.started || !snap.ingame() || snap.scene_state() != 2 {
            return;
        }
        let slot = &mut self.slots[slot_index];
        slot.tick_first_observed.get_or_insert(snap.tick());
        if slot.name.is_none() {
            slot.name = pair_local_name(snap).map(str::to_owned);
            slot.survived = true;
            slot.strength_baseline = Some(pair_xp(snap, 2));
            slot.ranged_baseline = Some(pair_xp(snap, 4));
        }
        // Survival clears only on hitpoints observed from stats the
        // server has sent since login. An absent row, or the client's
        // zero-filled arrays before the first stat packets, is a
        // missing observation, never a death (`pair_observed_hp`).
        // The first clearing observation is kept for the receipt.
        if let Some(hp) = pair_observed_hp(snap).filter(|&hp| hp <= 0) {
            if slot.survived && slot.survival_cleared.is_none() {
                slot.survival_cleared = Some(KqSurvivalClear {
                    tick: snap.tick(),
                    hp,
                    tile: snap.tile(),
                    // The chat ring is newest first
                    // (`snapshot.rs`, `chat_lines`).
                    chat: snap
                        .chat_lines()
                        .first()
                        .map(|line| line.text.clone())
                        .filter(|text| !text.is_empty()),
                });
            }
            slot.survived = false;
        }
        slot.last_tile = snap.tile();
        slot.last_tick = snap.tick();
        slot.last_bank_component = snap.bank_component_id();
        let strength_xp = pair_xp(snap, 2);
        let ranged_xp = pair_xp(snap, 4);
        slot.strength_gain |= slot
            .strength_baseline
            .is_some_and(|baseline| strength_xp > baseline);
        slot.ranged_gain |= slot
            .ranged_baseline
            .is_some_and(|baseline| ranged_xp > baseline);

        let at_bank = pair_near(snap, KQ_BANK, 10);
        slot.at_bank_now = at_bank;
        slot.bank_activity |= at_bank
            && (snap.bank_component_id() >= 0 || snap.shop().open || !snap.equipment().is_empty());
        let sharks = pair_inv_named(snap, "Shark");
        let equipped_arrows = snap
            .equipment()
            .iter()
            .filter(|item| item.def.id == 892)
            .map(|item| item.count)
            .sum::<i32>();
        let ropes = pair_inv_named(snap, "Rope");
        let wanted_sharks = if slot_index == 0 { 14 } else { 16 };
        let exact_pack = equipped_arrows == 250
            && sharks == wanted_sharks
            && ropes == if slot_index == 0 { 2 } else { 0 };
        slot.kit_equipped |=
            pair_equipped_ids(snap, &[1434, 1163, 2503, 2497, 2491, 1731, 1061, 2550]);
        slot.pass_ready |= pair_inv_id(snap, 1854) > 0;
        if slot_index <= 1 {
            slot.pass_bank_seen |=
                snap.bank_component_id() >= 0 && snap.bank_loaded() && pair_bank_id(snap, 1854) > 0;
            slot.pass_source_complete |= slot.pass_bank_seen && slot.pass_ready;
        } else {
            slot.pass_shop_seen |= snap.shop().open;
            slot.pass_source_complete |= slot.pass_shop_seen && slot.pass_ready;
        }
        slot.pack_ready |= at_bank && exact_pack && slot.kit_equipped && slot.pass_source_complete;
        slot.bank_departed |= slot.pack_ready && !at_bank;
        slot.boosted |= pair_effective_stat(snap, 0) > 99
            && pair_effective_stat(snap, 1) > 99
            && pair_effective_stat(snap, 2) > 99;
        if slot_index == 0 {
            self.leader_had_two_ropes |= ropes == 2;
            if self.leader_had_two_ropes && slot.surface_rope && (1..=2).contains(&ropes) {
                self.surface_rope_count.get_or_insert(ropes);
                self.surface_rope_valid = true;
            }
            if let Some(surface_count) = self.surface_rope_count {
                self.upper_rope_valid |= slot.upper_rope
                    && ropes <= surface_count
                    && ropes >= surface_count.saturating_sub(1);
            }
        }

        let peers_visible = pair_visible_peers(snap) >= 3;
        let at_surface = pair_near(
            snap,
            WorldTile {
                x: 3226,
                z: 3108,
                level: 0,
            },
            10,
        );
        let at_upper = pair_near(
            snap,
            WorldTile {
                x: 3508,
                z: 9497,
                level: 2,
            },
            12,
        );
        slot.surface_party |= at_surface && peers_visible;
        slot.upper_party |= at_upper && peers_visible;
        slot.surface_rope |= snap.locs().iter().any(|loc| loc.id == 3828);
        slot.upper_rope |= snap.locs().iter().any(|loc| loc.id == 3831);

        let in_lair = pair_near(snap, KQ_LAIR, 45);
        slot.in_lair_now = in_lair;
        if in_lair && !slot.was_in_lair {
            slot.lair_entries = slot.lair_entries.saturating_add(1);
            if slot.lair_entries == 1 {
                slot.tick_first_lair_entry.get_or_insert(snap.tick());
            }
            if slot.lair_entries == 2 {
                slot.tick_second_lair_entry.get_or_insert(snap.tick());
                slot.second_entry_xp = Some((strength_xp, ranged_xp));
            }
            slot.flying_was_visible = false;
            slot.flying_zero = false;
        }
        slot.was_in_lair = in_lair;
        if slot.lair_entries >= 2 {
            slot.second_attack |= slot
                .second_entry_xp
                .is_some_and(|(strength, ranged)| strength_xp > strength || ranged_xp > ranged);
        }

        let ground = snap.npcs().iter().find(|npc| npc.r#type == Some(1158));
        let flying = snap.npcs().iter().find(|npc| npc.r#type == Some(1160));
        slot.fighting_now = in_lair
            && ground
                .map(|npc| npc.health > 0)
                .or_else(|| flying.map(|npc| npc.health > 0))
                .unwrap_or(false);
        slot.ground_alive |= in_lair && ground.is_some_and(|npc| npc.health > 0);
        slot.flying_alive |= in_lair && flying.is_some_and(|npc| npc.health > 0);
        slot.flying_zero |= in_lair && flying.is_some_and(|npc| npc.health <= 0);
        slot.flying_was_visible |= in_lair && flying.is_some();
        if in_lair && slot.flying_was_visible && flying.is_none() && ground.is_none() {
            slot.disappearances = slot.disappearances.saturating_add(1);
            if slot.flying_zero {
                slot.kills = slot.kills.saturating_add(1);
                // The kill tick belongs to the entry in progress: a
                // second kill during entry 1 must not set the
                // entry-2 tick, and a kill in a later entry sets
                // neither.
                match slot.lair_entries {
                    1 => {
                        slot.tick_first_kill_entry1.get_or_insert(snap.tick());
                    }
                    2 => {
                        slot.tick_first_kill_entry2.get_or_insert(snap.tick());
                    }
                    _ => {}
                }
            }
            slot.flying_was_visible = false;
            slot.flying_zero = false;
        }
        let formation_at = |centre: WorldTile, size: i32, ranged: bool| {
            snap.tile().is_some_and(|(x, z, level)| {
                let centre_x = centre.x + size / 2;
                let centre_z = centre.z + size / 2;
                let (along, across) = match slot_index {
                    0 => (centre_x - x, (z - centre_z).abs()),
                    1 => (x - centre_x, (z - centre_z).abs()),
                    2 => (z - centre_z, (x - centre_x).abs()),
                    _ => (centre_z - z, (x - centre_x).abs()),
                };
                level == centre.level
                    && across == 0
                    && if ranged {
                        (3..=9).contains(&along)
                    } else {
                        along == size / 2 + 1
                    }
            })
        };
        let magic_prayer = pair_varp(snap, 95).is_some_and(|value| value != 0);
        slot.melee_formation |= in_lair
            && magic_prayer
            && ground
                .is_some_and(|npc| npc.health > 0 && formation_at(npc.network, npc.size, false));
        slot.ranged_formation |= in_lair
            && magic_prayer
            && flying
                .is_some_and(|npc| npc.health > 0 && formation_at(npc.network, npc.size, true));

        if slot.pack_ready && sharks < wanted_sharks && slot.food_eaten_at.is_none() {
            slot.food_eaten = true;
            slot.food_eaten_at = Some((strength_xp, ranged_xp));
        }
        slot.xp_after_food |= slot
            .food_eaten_at
            .is_some_and(|(strength, ranged)| strength_xp > strength || ranged_xp > ranged);

        if slot.lair_entries > 0 {
            slot.camelot_escape |= pair_near(
                snap,
                WorldTile {
                    x: 2757,
                    z: 3478,
                    level: 0,
                },
                4,
            );
            let at_duel_arena = pair_near(
                snap,
                WorldTile {
                    x: 3315,
                    z: 3235,
                    level: 0,
                },
                4,
            );
            slot.duel_escape |= at_duel_arena;
            slot.ring_spent |= at_duel_arena
                && [2554, 2556, 2558, 2560, 2562, 2564, 2566]
                    .iter()
                    .any(|id| pair_inv_id(snap, *id) > 0);
        }

        if in_lair {
            if let Some(item) = snap
                .ground_items()
                .iter()
                .find(|item| KQ_LOOT_IDS.contains(&item.def.id))
            {
                slot.loot_ground = Some(item.def.id);
            }
        }
        if let Some(id) = slot.loot_ground {
            slot.loot_collected |= pair_inv_id(snap, id) > 0;
            if snap.bank_component_id() >= 0 && snap.bank_loaded() {
                slot.loot_banked |= pair_bank_id(snap, id) > 0;
            }
        }

        let fresh_return = slot.lair_entries > slot.bank_returns
            && at_bank
            && snap.bank_component_id() >= 0
            && snap.bank_loaded();
        if fresh_return && !slot.bank_return_latched {
            slot.bank_returns = slot.bank_returns.saturating_add(1);
            if slot.bank_returns == 1 {
                slot.tick_first_bank_return.get_or_insert(snap.tick());
            }
            if slot.bank_returns == 2 {
                slot.tick_second_bank_return.get_or_insert(snap.tick());
            }
            slot.bank_return_latched = true;
        }
        if !at_bank {
            slot.bank_return_latched = false;
        }
        let safely_banked_now = slot.bank_returns >= 2 && at_bank && snap.bank_component_id() < 0;
        if safely_banked_now {
            slot.tick_safely_banked.get_or_insert(snap.tick());
        }
        slot.safely_banked |= safely_banked_now;

        // Safe-finish oracle: only snapshots observed after the finish
        // began count, and the closed test is the current bank state
        // (`Proof::BankClosed`: no bank component and no loaded bank;
        // `observe` already required in-game, scene 2). The latest
        // post-finish observation decides: an open bank revokes this
        // slot's credit until a later snapshot shows it closed. A
        // reopen is not latched, because one bank interaction the
        // stopped script had already sent can still land after the
        // stop; the finish's own close sends close it again, and only
        // the fresh closed observation after that counts. A script
        // that kept cycling its bank would keep revoking credit.
        if self.finish_started {
            slot.finish_observed = true;
            slot.finish_closed = snap.bank_component_id() < 0 && !snap.bank_loaded();
        }

        self.restock_overlap |= self
            .slots
            .iter()
            .any(|member| member.bank_returns >= 1 && member.at_bank_now)
            && self.slots.iter().any(|member| member.fighting_now);
        self.premature_departure |= self.slots.iter().any(|member| member.bank_departed)
            && !self.slots.iter().all(|member| member.bank_activity);
    }

    pub(crate) fn identities_ready(&self) -> bool {
        let names = self
            .slots
            .iter()
            .filter_map(|slot| slot.name.as_deref())
            .collect::<Vec<_>>();
        names.len() == 4
            && names
                .iter()
                .enumerate()
                .all(|(index, name)| !name.is_empty() && !names[..index].contains(name))
    }

    pub(crate) fn first_descent(&self) -> bool {
        self.identities_ready()
            && !self.premature_departure
            && self.leader_had_two_ropes
            && self.surface_rope_valid
            && self.upper_rope_valid
            && self.slots.iter().all(|slot| {
                slot.pack_ready
                    && slot.kit_equipped
                    && slot.pass_ready
                    && slot.pass_source_complete
                    && slot.bank_departed
                    && slot.surface_rope
                    && slot.upper_rope
                    && slot.surface_party
                    && slot.upper_party
                    && slot.lair_entries >= 1
            })
    }

    pub(crate) fn first_combat(&self) -> bool {
        self.slots.iter().all(|slot| {
            slot.ground_alive
                && slot.flying_alive
                && slot.strength_gain
                && slot.ranged_gain
                && slot.melee_formation
                && slot.ranged_formation
                && slot.boosted
        }) && self
            .slots
            .iter()
            .any(|slot| slot.food_eaten && slot.xp_after_food)
    }

    /// The first witnessed kill and every member's first fresh bank
    /// return. Banking a listed drop is not a term here: which drop a
    /// kill rolls is a chance outcome (see [`KQ_LOOT_IDS`]), so the
    /// fleet records it through [`Self::loot_banked_observed`] and
    /// never waits for it.
    pub(crate) fn first_kill_bank(&self) -> bool {
        self.slots
            .iter()
            .all(|slot| slot.disappearances >= 1 && slot.bank_returns >= 1)
            && self.slots.iter().any(|slot| slot.kills >= 1)
    }

    /// Any member was seen banking a listed Queen drop it had observed
    /// on the ground and collected. An observation for the receipt,
    /// like `restock_overlap`. It never gates the run.
    fn loot_banked_observed(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.loot_ground.is_some() && slot.loot_collected && slot.loot_banked)
    }

    pub(crate) fn second_descent(&self) -> bool {
        self.slots
            .iter()
            .all(|slot| slot.lair_entries >= 2 && slot.second_attack)
    }

    /// Every gated fleet outcome holds. `restock_overlap` and
    /// `loot_banked` are not terms here: both depend on chance, so the
    /// run records them as observations and never waits for either.
    /// The gates stay the kills, the escapes, the disappearances, and
    /// the second safe bank. The coordinated finish follows in the
    /// scenario steps.
    pub(crate) fn complete(&self) -> bool {
        self.first_descent()
            && self.first_combat()
            && self.first_kill_bank()
            && self.second_descent()
            && self.slots.iter().all(|slot| {
                slot.camelot_escape
                    && slot.duel_escape
                    && slot.ring_spent
                    && slot.disappearances >= 2
                    && slot.safely_banked
                    && slot.survived
            })
            && self.slots.iter().any(|slot| slot.kills >= 2)
    }

    /// Begin the coordinated safe finish. The scenario calls this only
    /// after [`Self::complete`] held and the fleet's scripts were
    /// stopped, so no slot is stopped while a teammate still needs the
    /// party, and no bank state from before the stop counts.
    pub(crate) fn begin_finish(&mut self) {
        self.finish_started = true;
    }

    pub(crate) fn finish_started(&self) -> bool {
        self.finish_started
    }

    /// The companion finish may prove only when every slot has been
    /// observed since the finish began and every companion slot's
    /// latest post-finish observation showed its bank closed. The
    /// driven slot's bank is not judged here: the scenario closes it
    /// in the next step, whose `BankClosed` arm and the scenario's
    /// terminal proof judge its real current state. Judging the
    /// companions first gives an in-flight driven bank interaction
    /// the whole companion finish to land before that close step's
    /// repeated sends run.
    pub(crate) fn finish_ready(&self) -> bool {
        self.finish_started
            && self.slots.iter().all(|slot| slot.finish_observed)
            && self.slots[1..].iter().all(|slot| slot.finish_closed)
    }

    /// Read-only terminal summary for the receipt: every required
    /// term still unmet, the `restock_overlap` and `loot_banked`
    /// observations, the first survival-clearing observation per
    /// slot, then each slot's last observed tile, snapshot tick, and
    /// bank component with the witness latches it still lacks. Two
    /// deadline failures (this task's first series run 1 and
    /// SCRIPT-SPLIT-INT's candidate run) stalled on the final
    /// composite witness with no retained record of which term was
    /// false. This summary rides the receipt on a failure and on a
    /// pass, so the next failure is diagnosable from the receipt
    /// alone and a pass still records its observation values.
    /// `restock_overlap` and `loot_banked` appear only as observed
    /// values. Neither appears in the unmet list or in a slot's
    /// missing list, because neither is a gate. Each slot also
    /// carries its phase ticks (`GameSnapshot.tick`, with the
    /// slot's first observation as the origin): first and second
    /// lair entries, the first witnessed kill in each entry, the
    /// first and second fresh bank returns, and the first
    /// `safely_banked` observation. A phase that never happened
    /// reads `absent`. The ticks are observations only. They add
    /// no pass condition.
    ///
    /// The unmet list names the unmet fleet phases and, for the
    /// per-slot terms of [`Self::complete`] that no phase already
    /// implies, one `s{index}:{term}` entry per slot that lacks it.
    /// One integration receipt printed `unmet=[]` while `complete()`
    /// was false on one slot's `survived` (INT-BATCH-1024E). With
    /// the per-slot entries, the unmet list is empty only when
    /// `complete()` holds and the finish is not outstanding. It
    /// reads witness state only and changes nothing.
    pub(crate) fn terminal_summary(&self) -> String {
        let mut unmet: Vec<String> = Vec::new();
        if !self.identities_ready() {
            unmet.push("identities".to_string());
        }
        if self.premature_departure {
            unmet.push("premature_departure".to_string());
        }
        if !self.first_descent() {
            unmet.push("first_descent".to_string());
        }
        if !self.first_combat() {
            unmet.push("first_combat".to_string());
        }
        if !self.first_kill_bank() {
            unmet.push("first_kill_bank".to_string());
        }
        if !self.second_descent() {
            unmet.push("second_descent".to_string());
        }
        if !self.slots.iter().any(|slot| slot.kills >= 2) {
            unmet.push("any_kills>=2".to_string());
        }
        if self.finish_started && !self.finish_ready() {
            unmet.push("safe_finish".to_string());
        }
        // The per-slot conjuncts of `complete()`, qualified by slot.
        // The phases above already imply the other per-slot latches
        // (packs, ropes, parties, combat gains, second attacks), so
        // those stay in each slot's own missing list below.
        for (index, slot) in self.slots.iter().enumerate() {
            for (met, name) in [
                (slot.camelot_escape, "camelot_escape"),
                (slot.duel_escape, "duel_escape"),
                (slot.ring_spent, "ring_spent"),
                (slot.disappearances >= 2, "disappearances>=2"),
                (slot.safely_banked, "safely_banked"),
                (slot.survived, "survived"),
            ] {
                if !met {
                    unmet.push(format!("s{index}:{name}"));
                }
            }
        }
        let mut survival_cleared: Vec<String> = Vec::new();
        for (index, slot) in self.slots.iter().enumerate() {
            if let Some(clear) = &slot.survival_cleared {
                let tile = match clear.tile {
                    Some((x, z, level)) => format!("{x},{z},{level}"),
                    None => "?".to_string(),
                };
                survival_cleared.push(format!(
                    "s{index}:tick={}:hp={}:tile={tile}:chat={:?}",
                    clear.tick, clear.hp, clear.chat,
                ));
            }
        }
        let survival_cleared = if survival_cleared.is_empty() {
            "none".to_string()
        } else {
            survival_cleared.join(";")
        };
        let mut slots = String::new();
        for (index, slot) in self.slots.iter().enumerate() {
            let mut missing: Vec<String> = Vec::new();
            let mut want = |met: bool, name: &str| {
                if !met {
                    missing.push(name.to_string());
                }
            };
            want(slot.pack_ready, "pack");
            want(slot.kit_equipped, "kit");
            want(slot.pass_ready, "pass");
            want(slot.pass_source_complete, "pass_source");
            want(slot.bank_departed, "departed");
            want(slot.surface_rope, "surface_rope");
            want(slot.upper_rope, "upper_rope");
            want(slot.surface_party, "surface_party");
            want(slot.upper_party, "upper_party");
            want(slot.ground_alive, "ground_seen");
            want(slot.flying_alive, "flying_seen");
            want(slot.strength_gain, "strength_xp");
            want(slot.ranged_gain, "ranged_xp");
            want(slot.melee_formation, "melee_formation");
            want(slot.ranged_formation, "ranged_formation");
            want(slot.boosted, "boosted");
            want(slot.second_attack, "second_attack");
            want(slot.camelot_escape, "camelot_escape");
            want(slot.duel_escape, "duel_escape");
            want(slot.ring_spent, "ring_spent");
            want(slot.disappearances >= 2, "disappearances>=2");
            want(slot.safely_banked, "safely_banked");
            want(slot.survived, "survived");
            // The driven slot 0 is closed by the finish step itself: its
            // pre-close observation still shows the bank open, and the
            // companion finish never judges it by design (`finish_ready`
            // checks only slots 1..). Listing it here flags that expected
            // lag as missing, so the summary skips slot 0. The real state
            // is judged by the close step's `BankClosed` arm and the
            // scenario's terminal proof.
            if self.finish_started && index != 0 && !slot.finish_closed {
                missing.push("finish_bank_closed".to_string());
            }
            let (tile, bank) = match slot.last_tile {
                Some((x, z, level)) => (
                    format!("{x},{z},{level}"),
                    slot.last_bank_component.to_string(),
                ),
                None => ("?".to_string(), "?".to_string()),
            };
            let phase = |tick: Option<u32>| match tick {
                Some(tick) => tick.to_string(),
                None => "absent".to_string(),
            };
            slots.push_str(&format!(
                " s{index}<{}> tile={tile} tick={} bank={bank} entries={} returns={} disp={} kills={} missing=[{}] phases(GameSnapshot.tick origin={} entry1={} kill1={} bank1={} entry2={} kill2={} bank2={} safe={})",
                slot.name.as_deref().unwrap_or("?"),
                slot.last_tick,
                slot.lair_entries,
                slot.bank_returns,
                slot.disappearances,
                slot.kills,
                missing.join(" "),
                phase(slot.tick_first_observed),
                phase(slot.tick_first_lair_entry),
                phase(slot.tick_first_kill_entry1),
                phase(slot.tick_first_bank_return),
                phase(slot.tick_second_lair_entry),
                phase(slot.tick_first_kill_entry2),
                phase(slot.tick_second_bank_return),
                phase(slot.tick_safely_banked),
            ));
        }
        format!(
            "kq_witness unmet=[{}] restock_overlap={} loot_banked={} survival_cleared={} ropes(leader2={} surface={} upper={}){}",
            unmet.join(" "),
            self.restock_overlap,
            self.loot_banked_observed(),
            survival_cleared,
            self.leader_had_two_ropes,
            self.surface_rope_valid,
            self.upper_rope_valid,
            slots,
        )
    }
}

/// Per-frame state for the trade-accept companion (profile 1).
#[derive(Default)]
struct TradeAcceptSlot {
    scene2_seen: bool,
    tele_sent: bool,
}

/// The `script_trade` scenario: a two-bot fleet — both profiles Start the
/// in-tree `TradeBot` fixture (Compat `Trade.request` / `offerAll` /
/// `accept`) with reciprocal `partner` inject; profile 1 also rust-teles
/// beside the driven bot after the mainland hop and presses Accept on
/// both trade screens. Proof: the driven slot holds zero Coins after
/// offering the seeded stack of twenty-five.
pub(crate) fn script_trade_scenario() -> Scenario {
    let courtyard = TRADE_COURTYARD;
    Scenario {
        name: "script_trade",
        seed: Seed {
            profiles: vec![("test", "test"), ("test2", "test2")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "stick tutorial skip and seed twenty-five coins",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(c, "setvar tutorial 1000");
                        cheat(c, "getvar tutorial");
                        cheat(c, "give coins 25");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Chat {
                        needle: "get tutorial: 1000",
                    },
                    budget_ticks: 200,
                },
            },
            Step {
                name: "relog so the inv tab binds",
                kind: StepKind::Relog,
                wait: Wait {
                    arm: Proof::SideTabAvailable { index: 3 },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "tele to Lumbridge courtyard",
                kind: StepKind::Perform {
                    send: Box::new(move |c, _| {
                        cheat(c, &tele_args(courtyard.level, courtyard.x, courtyard.z));
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: courtyard.x,
                        z: courtyard.z,
                        level: courtyard.level,
                    },
                    budget_ticks: 120,
                },
            },
            start_catalog_step(),
            Step {
                name: "watch the trade consume coins",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::ItemAtMost {
                        name: "Coins",
                        count: 0,
                    },
                    budget_ticks: SCRIPT_GOLD_WATCH_TICKS,
                },
            },
        ],
        proof: Proof::ItemAtMost {
            name: "Coins",
            count: 0,
        },
        companions: vec![Companion {
            profile: 1,
            per_frame: {
                let mut slot = TradeAcceptSlot::default();
                Box::new(move |c| {
                    trade_acceptor_frame(c, &mut slot);
                    false
                })
            },
        }],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("TradeBot"),
            inject_companion_as: Some("partner"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

fn trade_acceptor_frame(c: &mut Client, s: &mut TradeAcceptSlot) {
    let Some(lp) = &c.local_player else {
        if debug_enabled() {
            eprintln!("[trade-companion] no local_player scene={}", c.scene_state);
        }
        return;
    };
    let here = WorldTile {
        x: c.map_build_base_x + lp.route_x[0],
        z: c.map_build_base_z + lp.route_z[0],
        level: 0,
    };
    if stage_trade_companion_tele(c, here, s) {
        return;
    }
    press_trade_accept(c);
}

/// Host-play queues `mainland_hop` after the first `scene_state == 2`
/// companion frame; cheat-tele beside the driven bot once ingame on a
/// mainland build base (the runner seed gate), not only when `here.x > 3100`.
fn stage_trade_companion_tele(c: &mut Client, here: WorldTile, s: &mut TradeAcceptSlot) -> bool {
    if at_trade_courtyard(here) || s.tele_sent {
        return false;
    }
    if c.scene_state != 2 {
        return false;
    }
    if !s.scene2_seen {
        s.scene2_seen = true;
        return false;
    }
    if c.map_build_base_x < 3000 {
        if debug_enabled() {
            eprintln!(
                "[trade-companion] waiting mainland base, here={here:?} base_x={}",
                c.map_build_base_x
            );
        }
        return false;
    }
    if debug_enabled() {
        eprintln!(
            "[trade-companion] tele {} from {here:?}",
            tele_args(TRADE_COURTYARD.level, TRADE_COURTYARD.x, TRADE_COURTYARD.z)
        );
    }
    cheat(
        c,
        &tele_args(TRADE_COURTYARD.level, TRADE_COURTYARD.x, TRADE_COURTYARD.z),
    );
    s.tele_sent = true;
    true
}

fn at_trade_courtyard(here: WorldTile) -> bool {
    here.x == TRADE_COURTYARD.x
        && here.z == TRADE_COURTYARD.z
        && here.level == TRADE_COURTYARD.level
}

/// Fail-closed when the trade screen is open but the posted accept
/// component id is absent (companion cannot press Accept).
pub(crate) fn trade_accept_missing_block(trade: &api::snapshot::TradeView) -> Option<&'static str> {
    if (trade.offer_open || trade.confirm_open) && trade.accept_component_id < 0 {
        Some("BLOCKED: missing trade accept com")
    } else {
        None
    }
}

fn press_trade_accept(c: &mut Client) {
    let mut snap = GameSnapshot::default();
    snap.rebuild(c);
    let trade = snap.trade();
    if let Some(msg) = trade_accept_missing_block(trade) {
        fail(msg);
    }
    if !trade.offer_open && !trade.confirm_open {
        return;
    }
    let mut ix = Interactions::new(&snap, c);
    let ctx = ReadContext::new(&snap);
    let Some(widget) = ctx.component(trade.accept_component_id) else {
        return;
    };
    match ix.press(widget) {
        SendResult::Sent { .. } | SendResult::Refused { .. } => {}
    }
}

#[derive(Clone, Copy)]
enum PairCompanionKind {
    AirRunner,
    MuleMule,
    FlaxSpinner,
    DuelPeer,
    ClueHelper,
    KqMember,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PairPrepStage {
    WaitMainland,
    TutSkip,
    Relog,
    WaitRelog,
    ReseedTutorial,
    WaitReseedConfirm,
    Seed,
    WaitSeed,
    AckBank,
    CloseBank,
    FirstLoad,
    WaitReady,
    Wear,
    WaitWear,
    Idle,
}

struct PairCompanionSlot {
    kind: PairCompanionKind,
    profile: usize,
    stage: PairPrepStage,
    logout_sent: bool,
    kq_has_pass: bool,
    saw_logout: bool,
    logout_session: u64,
    seed_sent: bool,
    seed_scene_generation: Option<u64>,
    first_load_sent: bool,
    last_action: Option<Instant>,
    clue_witness: Option<Arc<Mutex<ClueFleetWitness>>>,
    kq_witness: Option<Arc<Mutex<KqFleetWitness>>>,
    prep_barrier: Option<PairPrepBarrier>,
    tutorial_reseed: Option<crate::tutorial::PostRelogTutorial>,
    /// This frame pressed the logout; the host must post the slot's explicit
    /// Login, a real one-shot command. The companion hook returns it once and
    /// clears it.
    login_wanted: bool,
}

impl PairCompanionSlot {
    fn new(kind: PairCompanionKind) -> Self {
        Self {
            profile: 1,
            kind,
            stage: PairPrepStage::WaitMainland,
            kq_has_pass: true,
            logout_sent: false,
            saw_logout: false,
            logout_session: 0,
            seed_sent: false,
            seed_scene_generation: None,
            first_load_sent: false,
            last_action: None,
            clue_witness: None,
            kq_witness: None,
            prep_barrier: None,
            tutorial_reseed: None,
            login_wanted: false,
        }
    }
}

fn pair_companion_frame(c: &mut Client, slot: &mut PairCompanionSlot) {
    let mut snap = GameSnapshot::default();
    snap.rebuild(c);
    let now = Instant::now();
    let inv_tab = snap
        .side_tabs()
        .iter()
        .any(|tab| tab.index == 3 && tab.available);
    match slot.stage {
        PairPrepStage::WaitMainland => {
            if c.ingame && c.scene_state == 2 && c.map_build_base_x >= 3000 {
                slot.stage = PairPrepStage::TutSkip;
            }
        }
        PairPrepStage::TutSkip => {
            if !send_ok(slot, now) {
                return;
            }
            cheat(c, crate::tutorial::TUTORIAL_SETVAR);
            cheat(c, crate::tutorial::TUTORIAL_GETVAR);
            slot.last_action = Some(now);
            slot.stage = PairPrepStage::Relog;
        }
        PairPrepStage::Relog => {
            if c.ingame && !slot.logout_sent {
                if !send_ok(slot, now) {
                    return;
                }
                let ifaces = std::sync::Arc::clone(&c.ifaces);
                if logout(c, ifaces.as_slice()) {
                    slot.logout_sent = true;
                    slot.logout_session = c.gens.session;
                    slot.last_action = Some(now);
                    slot.stage = PairPrepStage::WaitRelog;
                    // The companion's prep relog exits here. Ask the host for the
                    // operator's explicit Login, a real one-shot command.
                    slot.login_wanted = true;
                }
            }
        }
        PairPrepStage::WaitRelog => {
            // The 289 engine retries pending `player_logout` saves every
            // 15s (`engine/src/engine/World.ts:795-803`) and rejects a login
            // while that save is pending (`World.ts:812-821`). The host paces a
            // same-world clean relog from its exit and probes response 5 at 5s
            // intervals within a 30s budget, under shared admission limits
            // (`crates/host-play/src/play_login.rs`, `clean_release_admission_at`
            // and `defer_clean_release_at`); generic fallback still waits 60s.
            // Sending logout or sleeping is therefore not release evidence.
            // Require the successful new session to publish scene2 and the
            // inventory tab before seeding.
            let logout_observed = pair_relog_seen(
                slot.logout_sent,
                slot.saw_logout,
                snap.ingame(),
                slot.logout_session,
                c.gens.session,
            );
            if logout_observed {
                slot.saw_logout = true;
                if !snap.ingame() {
                    return;
                }
            }
            if pair_relog_ready(slot.saw_logout, snap.ingame(), snap.scene_state(), inv_tab) {
                if matches!(slot.kind, PairCompanionKind::DuelPeer) {
                    slot.stage = PairPrepStage::ReseedTutorial;
                } else {
                    slot.stage = PairPrepStage::Seed;
                }
            }
        }
        PairPrepStage::ReseedTutorial => {
            if !send_ok(slot, now) {
                return;
            }
            // Fresh-account post-relog reseed: the kit-close queue has
            // already run in the new session. The DuelPeer wields a bronze
            // scimitar below, which needs `tutorial > 400` for the tab.
            let baseline = crate::tutorial::chat_baseline(&snap);
            cheat(c, crate::tutorial::TUTORIAL_SETVAR);
            cheat(c, crate::tutorial::TUTORIAL_GETVAR);
            slot.tutorial_reseed = Some(crate::tutorial::PostRelogTutorial::new(baseline));
            slot.last_action = Some(now);
            slot.stage = PairPrepStage::WaitReseedConfirm;
        }
        PairPrepStage::WaitReseedConfirm => {
            let confirmed = match slot.tutorial_reseed.as_ref() {
                Some(reseed) => match reseed.check(&snap) {
                    Ok(confirmed) => confirmed,
                    Err(error) => {
                        // No fresh reply within the helper's bound: re-arm
                        // with a new baseline rather than wedging. The
                        // driven slot's own fresh seed still gates Start.
                        println!("{error}");
                        slot.stage = PairPrepStage::ReseedTutorial;
                        return;
                    }
                },
                None => false,
            };
            if confirmed {
                println!("{}", crate::tutorial::confirmation_log());
                slot.stage = PairPrepStage::Seed;
            } else if send_ok(slot, now) {
                cheat(c, crate::tutorial::TUTORIAL_GETVAR);
                slot.last_action = Some(now);
            }
        }
        PairPrepStage::Seed => {
            if !send_ok(slot, now) {
                return;
            }
            if !slot.seed_sent {
                // Capture the last pre-teleport scene generation. Tile/stat
                // updates can arrive before the teleport's scene rebuild; the
                // paired Start barrier must not admit that transient snapshot.
                slot.seed_scene_generation = Some(c.gens.scene);
                cheat(c, "~clearinv");
                match slot.kind {
                    PairCompanionKind::AirRunner => {
                        cheat(c, &format!("givebank blankrune {RUNE_ESSENCE_SEED}"));
                        cheat(
                            c,
                            &tele_args(
                                FALADOR_EAST_BANK.level,
                                FALADOR_EAST_BANK.x,
                                FALADOR_EAST_BANK.z,
                            ),
                        );
                    }
                    PairCompanionKind::MuleMule => {
                        cheat(c, &format!("givebank blankrune {RUNE_ESSENCE_SEED}"));
                        cheat(
                            c,
                            &tele_args(
                                FALADOR_EAST_BANK.level,
                                FALADOR_EAST_BANK.x,
                                FALADOR_EAST_BANK.z,
                            ),
                        );
                    }
                    PairCompanionKind::FlaxSpinner => {
                        cheat(c, "setstat crafting 10");
                        cheat(c, &tele_args(FLAX_MEET.level, FLAX_MEET.x, FLAX_MEET.z));
                    }
                    PairCompanionKind::DuelPeer => {
                        cheat(c, "give bronze_scimitar 1");
                        cheat(
                            c,
                            &tele_args(DUEL_CHALLENGE.level, DUEL_CHALLENGE.x, DUEL_CHALLENGE.z),
                        );
                    }
                    PairCompanionKind::ClueHelper => {
                        cheat(
                            c,
                            &tele_args(DUEL_CHALLENGE.level, DUEL_CHALLENGE.x, DUEL_CHALLENGE.z),
                        );
                    }
                    PairCompanionKind::KqMember => {
                        seed_kq_profile(c, slot.kq_has_pass, KQ_MEMBER_ROPES)
                    }
                }
                slot.seed_sent = true;
                slot.last_action = Some(now);
            }
            slot.stage = PairPrepStage::WaitSeed;
        }
        PairPrepStage::WaitSeed => match slot.kind {
            PairCompanionKind::AirRunner | PairCompanionKind::MuleMule => {
                if pair_near(&snap, FALADOR_EAST_BANK, 8) {
                    slot.stage = PairPrepStage::AckBank;
                }
            }
            PairCompanionKind::FlaxSpinner => {
                if pair_near(&snap, FLAX_MEET, 8)
                    && pair_stat(&snap, CRAFTING_STAT) >= 10
                    && pair_inv_id(&snap, FLAX_ID) == 0
                    && pair_inv_id(&snap, BOW_STRING_ID) == 0
                {
                    slot.stage = PairPrepStage::Idle;
                }
            }
            PairCompanionKind::DuelPeer => {
                if pair_near(&snap, DUEL_CHALLENGE, 8) && pair_inv_any(&snap) {
                    slot.stage = PairPrepStage::Wear;
                }
            }
            PairCompanionKind::ClueHelper => {
                if post_seed_scene_ready(slot.seed_scene_generation, c.gens.scene, c.scene_state)
                    && pair_near(&snap, DUEL_CHALLENGE, 8)
                {
                    slot.stage = PairPrepStage::Idle;
                }
            }
            PairCompanionKind::KqMember => {
                if post_seed_scene_ready(slot.seed_scene_generation, c.gens.scene, c.scene_state)
                    && pair_near(&snap, KQ_BANK, 8)
                    && pair_stat(&snap, 0) >= 99
                {
                    slot.stage = PairPrepStage::Idle;
                }
            }
        },
        PairPrepStage::AckBank => {
            if pair_bank_id(&snap, RUNE_ESSENCE_ID) >= RUNE_ESSENCE_SEED
                && snap.bank_loaded()
                && snap.bank_component_id() >= 0
                && pair_near(&snap, FALADOR_EAST_BANK, 8)
            {
                slot.stage = PairPrepStage::CloseBank;
                return;
            }
            if !send_ok(slot, now) {
                return;
            }
            match Interactions::new(&snap, c).open_nearest_booth() {
                SendResult::Sent { .. } | SendResult::Refused { .. } => {}
            }
            slot.last_action = Some(now);
        }
        PairPrepStage::CloseBank => {
            if snap.bank_component_id() < 0 {
                slot.stage = PairPrepStage::FirstLoad;
                return;
            }
            if !send_ok(slot, now) {
                return;
            }
            match Interactions::new(&snap, c).close_modal() {
                SendResult::Sent { .. } | SendResult::Refused { .. } => {}
            }
            slot.last_action = Some(now);
        }
        PairPrepStage::FirstLoad => {
            if !send_ok(slot, now) {
                return;
            }
            if !slot.first_load_sent {
                let n = match slot.kind {
                    PairCompanionKind::AirRunner => PAIR_AIR_FIRST_LOAD,
                    PairCompanionKind::MuleMule => PAIR_MULE_FIRST_LOAD,
                    PairCompanionKind::FlaxSpinner
                    | PairCompanionKind::DuelPeer
                    | PairCompanionKind::ClueHelper
                    | PairCompanionKind::KqMember => 0,
                };
                cheat(c, &format!("give blankrune {n}"));
                cheat(
                    c,
                    &tele_args(
                        MULECRAFTER_AIR_RUINS.level,
                        MULECRAFTER_AIR_RUINS.x,
                        MULECRAFTER_AIR_RUINS.z,
                    ),
                );
                slot.first_load_sent = true;
                slot.last_action = Some(now);
            }
            slot.stage = PairPrepStage::WaitReady;
        }
        PairPrepStage::WaitReady => {
            let want = match slot.kind {
                PairCompanionKind::AirRunner => PAIR_AIR_FIRST_LOAD,
                PairCompanionKind::MuleMule => PAIR_MULE_FIRST_LOAD,
                PairCompanionKind::FlaxSpinner
                | PairCompanionKind::DuelPeer
                | PairCompanionKind::ClueHelper
                | PairCompanionKind::KqMember => 0,
            };
            if pair_near(&snap, MULECRAFTER_AIR_RUINS, 8)
                && pair_inv_id(&snap, RUNE_ESSENCE_ID) >= want
                && snap.bank_component_id() < 0
            {
                slot.stage = PairPrepStage::Idle;
            }
        }
        PairPrepStage::Wear => {
            if !send_ok(slot, now) {
                return;
            }
            pair_wear_first_inv(c, &snap);
            slot.last_action = Some(now);
            slot.stage = PairPrepStage::WaitWear;
        }
        PairPrepStage::WaitWear => {
            if pair_near(&snap, DUEL_CHALLENGE, 8)
                && pair_weapon_equipped(&snap)
                && snap.modals().main < 0
            {
                slot.stage = PairPrepStage::Idle;
            } else if send_ok(slot, now) {
                pair_wear_first_inv(c, &snap);
                slot.last_action = Some(now);
            }
        }
        PairPrepStage::Idle => {}
    }
    if slot.stage == PairPrepStage::Idle {
        if let Some(barrier) = &slot.prep_barrier {
            barrier.mark_ready(slot.profile);
        }
    }
    if let Some(witness) = &slot.clue_witness {
        witness
            .lock()
            .expect("clue witness mutex")
            .observe(1, &snap);
    }
    if let Some(witness) = &slot.kq_witness {
        let finish_started = {
            let mut witness = witness.lock().expect("KQ witness mutex");
            witness.observe(slot.profile, &snap);
            witness.finish_started()
        };
        // During the safe finish the fleet's scripts are stopped, so a
        // bank this companion still has open stays open until it is
        // closed here. Before the finish this frame never sends a
        // close: the running script owns its bank.
        if finish_started && snap.bank_component_id() >= 0 && send_ok(slot, now) {
            match Interactions::new(&snap, c).close_modal() {
                SendResult::Sent { .. } | SendResult::Refused { .. } => {}
            }
            slot.last_action = Some(now);
        }
    }
}

fn post_seed_scene_ready(
    seed_scene_generation: Option<u64>,
    scene_generation: u64,
    scene_state: i32,
) -> bool {
    seed_scene_generation.is_some_and(|seed| scene_generation != seed) && scene_state == 2
}

fn send_ok(slot: &PairCompanionSlot, now: Instant) -> bool {
    slot.last_action
        .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(400))
}

/// Ropes the leader's bank holds; it withdraws two for every descent. With
/// four banked, KQ witness 14 (0.1.9) failed: its second group retreated on
/// the food reserve before the second kill, a third descent still fit the
/// 1800 s deadline, and the leader stopped on "KQ bank needs 2 more of item
/// 954". Eight still covers [`KQ_WATCHDOG`]: the fastest observed full
/// descent cycle is 908 leader ticks (diagnosis run 3, trip 2: bank 364,
/// walk 38, surface rope 17, upper cave 177, lair 206, escape 22, return
/// walk 84), and the first lair entry was observed at leader tick 567, so
/// a fifth entry needs at least 567 + 4×908 = 4,199 ticks, past the
/// watchdog's 3,490 ticks (2,094 s at 600 ms). Four descents at two ropes each is
/// the most the watchdog allows; Beta 1 qualification starts from here.
const KQ_LEADER_ROPES: u32 = 8;
/// The other members never withdraw ropes.
const KQ_MEMBER_ROPES: u32 = 4;

fn seed_kq_profile(c: &mut Client, has_pass: bool, ropes: u32) {
    cheat(c, "~clearinv");
    cheat(c, "setvar heroquest 15");
    for skill in [
        "attack",
        "strength",
        "defence",
        "ranged",
        "hitpoints",
        "prayer",
        "magic",
    ] {
        cheat(c, &format!("setstat {skill} 99"));
    }
    for (item, count) in [
        ("dragon_mace", 2),
        ("rune_full_helm", 2),
        ("black_dragonhide_body", 2),
        ("black_dragonhide_chaps", 2),
        ("black_dragon_vambraces", 2),
        ("amulet_of_power", 2),
        ("leather_boots", 2),
        ("ring_of_recoil", 4),
        ("rune_arrow", 1000),
        ("magic_shortbow", 2),
        ("rope", ropes),
        ("4doseprayerrestore", 8),
        ("4dose2antipoison", 4),
        ("4dose2attack", 4),
        ("4dose2strength", 4),
        ("4dose2defense", 4),
        ("ring_of_dueling_8", 4),
        ("airrune", 100),
        ("lawrune", 20),
        ("shark", 100),
        ("coins", 1000),
    ] {
        cheat(c, &format!("givebank {item} {count}"));
    }
    if has_pass {
        cheat(c, "givebank shantay_pass 4");
    }
    cheat(c, &tele_args(KQ_BANK.level, KQ_BANK.x, KQ_BANK.z));
}

fn pair_relog_seen(
    logout_sent: bool,
    saw_logout: bool,
    ingame: bool,
    logout_session: u64,
    session: u64,
) -> bool {
    saw_logout || !ingame || (logout_sent && session != logout_session)
}

fn pair_relog_ready(saw_logout: bool, ingame: bool, scene_state: i32, inv_tab: bool) -> bool {
    saw_logout && ingame && scene_state == 2 && inv_tab
}

fn pair_near(snap: &GameSnapshot, dest: WorldTile, radius: i32) -> bool {
    snap.tile().is_some_and(|(x, z, level)| {
        level == dest.level && (x - dest.x).abs() <= radius && (z - dest.z).abs() <= radius
    })
}

fn pair_inv_id(snap: &GameSnapshot, id: i32) -> i32 {
    snap.inv()
        .iter()
        .filter(|(item_id, _)| *item_id == id)
        .map(|(_, count)| *count)
        .sum()
}

fn pair_inv_any(snap: &GameSnapshot) -> bool {
    snap.inv().iter().any(|(_, count)| *count > 0)
}

fn pair_weapon_equipped(snap: &GameSnapshot) -> bool {
    snap.equipment()
        .iter()
        .any(|item| item.count > 0 && item.def.id > 0)
}

fn pair_wear_first_inv(c: &mut Client, snap: &GameSnapshot) {
    let Some((id, _)) = snap.inv().iter().copied().find(|(_, count)| *count > 0) else {
        return;
    };
    match Interactions::new(snap, c).wear(id) {
        SendResult::Sent { .. } | SendResult::Refused { .. } => {}
    }
}

fn pair_bank_id(snap: &GameSnapshot, id: i32) -> i32 {
    snap.bank()
        .iter()
        .filter(|row| row.def.id == id)
        .map(|row| row.count)
        .sum()
}

fn pair_stat(snap: &GameSnapshot, id: i32) -> i32 {
    snap.stats()
        .iter()
        .find(|row| row.index == id)
        .map(|row| row.base)
        .unwrap_or(0)
}
fn pair_local_name(snap: &GameSnapshot) -> Option<&str> {
    snap.local_player()
        .and_then(|local| local.player.actor.name.as_deref())
}

/// Two posted player names are the same account: case and `_`/space
/// spelling differ between the login name and the displayed one.
fn same_player(a: &str, b: &str) -> bool {
    fn fold(name: &str) -> impl Iterator<Item = char> + '_ {
        name.trim().chars().map(|c| {
            if c == '_' {
                ' '
            } else {
                c.to_ascii_lowercase()
            }
        })
    }
    fold(a).eq(fold(b))
}

fn pair_effective_stat(snap: &GameSnapshot, id: i32) -> i32 {
    snap.stats()
        .iter()
        .find(|row| row.index == id)
        .map(|row| row.effective)
        .unwrap_or(0)
}

/// Hitpoints (stat 3) observed from stats the server has sent since
/// login, or `None` when this snapshot carries no such observation.
///
/// The received signal is the snapshot's own: the native snapshot
/// treats the stat table as observed only when it is non-empty and no
/// used skill posts base 0 (`crates/api/src/snapshot/native.rs`,
/// `NativeSnapshot::stats`). That test separates a sent table from the
/// client's initial state, because the client arrays start at 0
/// (`vendor/fr-client-rust/crates/client/src/client/client.rs`,
/// `stat_base_level: vec![0; Skill::count]`) and a stat packet writes
/// a base of at least 1 for the skill it carries (the same file's
/// `UPDATE_STAT` arm: `let mut base: i32 = 1`). A stat rebuild alone
/// does not prove receipt: it copies all 25 rows from those arrays
/// (`crates/api/src/snapshot/decode.rs`, `rebuild_stat`), zeros
/// included, and a scene rebuild re-arms it. A dead account still
/// passes the signal: death sets hitpoints effective 0, never its
/// base. Unlike [`pair_effective_stat`], an absent hitpoints row is
/// missing data here, not 0.
fn pair_observed_hp(snap: &GameSnapshot) -> Option<i32> {
    let stats = snap.stats();
    if stats.is_empty() || stats.iter().any(|row| row.used && row.base <= 0) {
        return None;
    }
    stats
        .iter()
        .find(|row| row.index == 3 && row.used && row.base > 0)
        .map(|row| row.effective)
}

fn pair_xp(snap: &GameSnapshot, id: i32) -> i32 {
    snap.stats()
        .iter()
        .find(|row| row.index == id)
        .map(|row| row.xp)
        .unwrap_or(0)
}

fn pair_varp(snap: &GameSnapshot, id: i32) -> Option<i32> {
    snap.varps()
        .iter()
        .find(|varp| varp.index == id)
        .map(|varp| varp.value)
}

fn pair_inv_named(snap: &GameSnapshot, name: &str) -> i32 {
    snap.inventory()
        .iter()
        .filter(|item| item.def.name.as_deref() == Some(name))
        .map(|item| item.count)
        .sum()
}

fn pair_equipped_ids(snap: &GameSnapshot, ids: &[i32]) -> bool {
    ids.iter().all(|id| {
        snap.equipment()
            .iter()
            .any(|item| item.def.id == *id && item.count > 0)
    })
}

fn pair_visible_peers(snap: &GameSnapshot) -> usize {
    snap.players()
        .iter()
        .filter(|player| {
            player
                .actor
                .name
                .as_deref()
                .is_some_and(|name| !name.is_empty())
        })
        .count()
}

fn pair_fleet_seed() -> Seed {
    Seed {
        profiles: vec![("test", "test"), ("test2", "test2")],
        mainland: true,
    }
}

fn pair_watch_settings(name: &'static str, start_script: &'static str) -> ScenarioSettings {
    pair_watch_settings_with_deadline(name, start_script, SCRIPT_GOLD_DEADLINE)
}

fn pair_watch_settings_with_deadline(
    name: &'static str,
    start_script: &'static str,
    deadline: Duration,
) -> ScenarioSettings {
    ScenarioSettings {
        full_rate: true,
        only_render_selected: false,
        require_mainland_base: true,
        deadline,
        start_script: Some(start_script),
        terminal_shot: Some(name),
        nav: gold_script_nav(),
        ..Default::default()
    }
}

/// Box the pair companion's client-cycle hook and surface its one-shot host
/// login request (the prep relog's logout needs the operator Login).
fn pair_companion_hook(mut slot: PairCompanionSlot) -> Box<dyn FnMut(&mut Client) -> bool + Send> {
    Box::new(move |c| {
        pair_companion_frame(c, &mut slot);
        std::mem::take(&mut slot.login_wanted)
    })
}

fn pair_companion(kind: PairCompanionKind) -> Companion {
    Companion {
        profile: 1,
        per_frame: {
            let slot = PairCompanionSlot::new(kind);
            pair_companion_hook(slot)
        },
    }
}
fn pair_prep_companion(kind: PairCompanionKind, prep_barrier: PairPrepBarrier) -> Companion {
    Companion {
        profile: 1,
        per_frame: {
            let mut slot = PairCompanionSlot::new(kind);
            slot.prep_barrier = Some(prep_barrier);
            pair_companion_hook(slot)
        },
    }
}
fn clue_witness_companion(
    witness: Arc<Mutex<ClueFleetWitness>>,
    prep_barrier: PairPrepBarrier,
) -> Companion {
    Companion {
        profile: 1,
        per_frame: {
            let mut slot = PairCompanionSlot::new(PairCompanionKind::ClueHelper);
            slot.clue_witness = Some(witness);
            slot.prep_barrier = Some(prep_barrier);
            pair_companion_hook(slot)
        },
    }
}

fn kq_witness_companion(
    profile: usize,
    witness: Arc<Mutex<KqFleetWitness>>,
    prep_barrier: PairPrepBarrier,
) -> Companion {
    Companion {
        profile,
        per_frame: {
            let mut slot = PairCompanionSlot::new(PairCompanionKind::KqMember);
            slot.profile = profile;
            slot.kq_has_pass = profile <= 1;
            slot.kq_witness = Some(witness);
            slot.prep_barrier = Some(prep_barrier);
            pair_companion_hook(slot)
        },
    }
}

/// NatureCrafter Air Master/Runner: two visible slots, shared Start after
/// both native preps. Pair watch supplies complementary mode/partner bags.
pub(crate) fn nature_crafter_air_scenario() -> Scenario {
    let ruins = MULECRAFTER_AIR_RUINS;
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed Air master talisman at ruins before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give air_talisman 1");
                cheat(c, &tele_args(ruins.level, ruins.x, ruins.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: ruins.x,
                z: ruins.z,
                level: ruins.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm Air talisman in pack before Start",
            Proof::ItemId {
                id: AIR_TALISMAN_ID,
                count: 1,
            },
        ),
        (
            "confirm no seeded essence in pack before Start",
            Proof::ItemIdAtMost {
                id: RUNE_ESSENCE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded noted essence in pack before Start",
            Proof::ItemIdAtMost {
                id: NOTED_ESSENCE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded Air runes in pack before Start",
            Proof::ItemIdAtMost {
                id: AIR_RUNE_ID,
                count: 0,
            },
        ),
        ("confirm seed bank closed before Start", Proof::BankClosed),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(start_catalog_step());
    Scenario {
        name: "nature_crafter_air",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_companion(PairCompanionKind::AirRunner)],
        settings: pair_watch_settings("nature_crafter_air", "NatureCrafter"),
    }
}

/// MuleCrafter Air Crafter/Mule: two visible slots, shared Start after both
/// native preps. bankFill=true is the pair_settings default, not this cell.
pub(crate) fn mule_crafter_air_scenario() -> Scenario {
    let ruins = MULECRAFTER_AIR_RUINS;
    let mut steps = script_live_seed_steps();
    steps.push(native_bank_seed(
        "seed Mule crafter's exact noted essence bank before Start",
        FALADOR_EAST_BANK,
        vec![NativeSeed {
            unnoted_id: RUNE_ESSENCE_ID,
            debug_alias: "blankrune",
            note_alias: Some("cert_blankrune"),
            quantity: RUNE_ESSENCE_SEED,
            note_id: Some(NOTED_ESSENCE_ID),
        }],
        "runecraft",
        1,
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the Mule crafter essence bank",
        Proof::BankItemIdAtMost {
            id: NOTED_ESSENCE_ID,
            count: 0,
        },
    ));
    steps.extend(native_bank_deposit(
        "deposit the Mule crafter noted essence through the bank window",
        vec![NativeSeed {
            unnoted_id: RUNE_ESSENCE_ID,
            debug_alias: "blankrune",
            note_alias: Some("cert_blankrune"),
            quantity: RUNE_ESSENCE_SEED,
            note_id: Some(NOTED_ESSENCE_ID),
        }],
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(Step {
        name: "seed Mule crafter talisman and first 27 essence at ruins before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give air_talisman 1");
                cheat(c, &format!("give blankrune {PAIR_MULE_FIRST_LOAD}"));
                cheat(c, &tele_args(ruins.level, ruins.x, ruins.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: ruins.x,
                z: ruins.z,
                level: ruins.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm Air talisman in pack before Start",
            Proof::ItemId {
                id: AIR_TALISMAN_ID,
                count: 1,
            },
        ),
        (
            "confirm exactly one unnoted 1436 load of 27 before Start",
            Proof::ItemId {
                id: RUNE_ESSENCE_ID,
                count: PAIR_MULE_FIRST_LOAD,
            },
        ),
        (
            "confirm no extra unnoted essence beyond the first load",
            Proof::ItemIdAtMost {
                id: RUNE_ESSENCE_ID,
                count: PAIR_MULE_FIRST_LOAD,
            },
        ),
        (
            "confirm no seeded noted essence in pack before Start",
            Proof::ItemIdAtMost {
                id: NOTED_ESSENCE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded Air runes in pack before Start",
            Proof::ItemIdAtMost {
                id: AIR_RUNE_ID,
                count: 0,
            },
        ),
        ("confirm seed bank closed before Start", Proof::BankClosed),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(start_catalog_step());
    Scenario {
        name: "mule_crafter_air",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_companion(PairCompanionKind::MuleMule)],
        settings: pair_watch_settings("mule_crafter_air", "MuleCrafter"),
    }
}

/// FlaxRunner Runner/Spinner: empty packs, runner at the field, spinner at
/// the meet. First flax pack is picked after shared Start.
pub(crate) fn flax_runner_scenario() -> Scenario {
    let field = FLAX_FIELD;
    let prep_barrier = PairPrepBarrier::new(1);
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed empty Flax runner pack at the field before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, &tele_args(field.level, field.x, field.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: field.x,
                z: field.z,
                level: field.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm no seeded flax in pack before Start",
            Proof::ItemIdAtMost {
                id: FLAX_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded bow string in pack before Start",
            Proof::ItemIdAtMost {
                id: BOW_STRING_ID,
                count: 0,
            },
        ),
        ("confirm seed bank closed before Start", Proof::BankClosed),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    let prep_gate = crate::named_predicates::NamedPredicateGate::bind(
        "companions_prepared",
        crate::named_predicates::NamedPredicateParams::CompanionsPrepared(
            crate::named_predicates::CompanionsPreparedParams {
                evidence: std::borrow::Cow::Borrowed(
                    crate::named_predicates::EVIDENCE_FLAX_COMPANIONS_PREPARED,
                ),
                barrier: prep_barrier.clone(),
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("companions_prepared gate binds");
    steps.push(Step {
        name: "wait for spinner successful relog and fixture readiness before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_FLAX_COMPANIONS_PREPARED,
            ready: Box::new(move |snap| {
                prep_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 600,
        },
    });
    steps.push(start_catalog_step());
    Scenario {
        name: "flax_runner",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_prep_companion(
            PairCompanionKind::FlaxSpinner,
            prep_barrier,
        )],
        settings: pair_watch_settings_with_deadline(
            "flax_runner",
            "FlaxRunner",
            FLAX_RUNNER_DEADLINE,
        ),
    }
}

/// DuelArena both actors: bronze scimitar at the challenge anchor, wear it,
/// then shared Start. Counterpart identity is native witness-owned; the
/// trainer defaults include the helper mode's inert empty partner field.
pub(crate) fn duel_arena_scenario() -> Scenario {
    let dest = DUEL_CHALLENGE;
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed Duel bronze scimitar at the challenge anchor before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give bronze_scimitar 1");
                cheat(c, &tele_args(dest.level, dest.x, dest.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: dest.x,
                z: dest.z,
                level: dest.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    steps.push(bank_fletcher_watch(
        "confirm bronze scimitar in pack before Start",
        Proof::Item {
            name: "Bronze scimitar",
            count: 1,
        },
    ));
    steps.push(Step {
        name: "wear the seeded bronze scimitar before Start",
        kind: StepKind::Repeat {
            send: Box::new(|c, snap| {
                pair_wear_first_inv(c, snap);
                true
            }),
        },
        wait: Wait {
            arm: Proof::ItemAtMost {
                name: "Bronze scimitar",
                count: 0,
            },
            budget_ticks: 200,
        },
    });
    steps.push(start_catalog_step());
    Scenario {
        name: "duel_arena",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_companion(PairCompanionKind::DuelPeer)],
        settings: pair_watch_settings("duel_arena", "Duel Arena Combat Trainer"),
    }
}

/// The six Duel Arena fight pens as `(min_x, max_x, min_z, max_z)`, level 0:
/// the frozen `api/duel/Duel.ts` `DUEL_FIGHT_ARENAS`.
const DUEL_FIGHT_PENS: [(i32, i32, i32, i32); 6] = [
    (3333, 3357, 3244, 3258),
    (3364, 3388, 3225, 3239),
    (3333, 3357, 3206, 3220),
    (3364, 3388, 3244, 3258),
    (3333, 3357, 3225, 3239),
    (3364, 3388, 3206, 3220),
];

/// The frozen `DuelArenaLogic.ts` `DUEL_ZONE`: the arena and its lobby.
const DUEL_ZONE: (i32, i32, i32, i32) = (3328, 3393, 3203, 3325);

fn within(rect: (i32, i32, i32, i32), x: i32, z: i32) -> bool {
    (rect.0..=rect.1).contains(&x) && (rect.2..=rect.3).contains(&z)
}

/// One slot's completed-duel witness, from its own snapshots alone: it stood
/// in a fight pen and was later seen back in the arena's lobby. The server
/// sends both fighters to the lobby when a duel ends, so this is the same
/// transition the card counts as a finished duel, and it needs a real
/// counterpart: a lone slot never enters a pen.
#[derive(Default)]
pub(crate) struct DuelRoundTrip {
    fought: bool,
}

impl DuelRoundTrip {
    pub(crate) fn observe_detailed(&mut self, snap: &GameSnapshot) -> Result<(), String> {
        if !snap.ingame() || snap.scene_state() != 2 {
            return Err("duel_round_trip: requires ingame && scene_state == 2".into());
        }
        let Some((x, z, level)) = snap.tile() else {
            return Err("duel_round_trip: player tile is unobserved".into());
        };
        if level != 0 {
            return Err(format!(
                "duel_round_trip: expected level 0, observed {level}"
            ));
        }
        if DUEL_FIGHT_PENS.iter().any(|pen| within(*pen, x, z)) {
            self.fought = true;
            return Err(format!(
                "duel_round_trip: in duel fight pen at ({x},{z}), waiting for lobby return"
            ));
        }
        if self.fought && within(DUEL_ZONE, x, z) {
            Ok(())
        } else if !self.fought {
            Err(format!(
                "duel_round_trip: fight pen not yet entered (at ({x},{z}))"
            ))
        } else {
            Err(format!(
                "duel_round_trip: outside duel zone at ({x},{z}) after fight"
            ))
        }
    }
}

/// Fleet qualification for the frozen DuelArena card: after Start, this slot
/// must finish one duel against another fleet member. The slots pair among
/// themselves; nothing here spawns or changes the world. The witness holds
/// per-slot state, so build one step per slot.
pub fn duel_arena_completed_duel_step(budget_ticks: u32) -> Step {
    let gate = crate::named_predicates::NamedPredicateGate::bind(
        "duel_round_trip",
        crate::named_predicates::NamedPredicateParams::DuelRoundTrip(
            crate::named_predicates::DuelRoundTripHandle::new(),
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("duel_round_trip gate binds");
    Step {
        name: "watch this slot finish a duel with another fleet member",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_DUEL_ROUND_TRIP,
            ready: Box::new(move |snap| {
                gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks,
        },
    }
}

/// ClueSolver carries a `loadout` setting and Start refuses when it
/// cannot select a row. The cell seeds fifteen Sharks in the solver's
/// pack, so the posted fixture row names that same food; both fleet
/// slots receive the row at Start.
const CLUE_DUEL_FIXTURE_LOADOUTS: &[FixtureLoadout] = &[FixtureLoadout {
    name: "Scenario Clue food",
    carry: &[("Shark", 15)],
}];

/// Two-account clue 3554 gold: the solver and dedicated Duel helper start
/// together, complete the no-stakes handshake, obtain/open the casket, and
/// return through a fresh bank before closing it.
pub(crate) fn clue_duel_3554_scenario() -> Scenario {
    let witness = Arc::new(Mutex::new(ClueFleetWitness::default()));
    let prep_barrier = PairPrepBarrier::new(1);
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed hard clue 3554 kit at the Duel Arena",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                cheat(c, "~clearinv");
                for skill in ["attack", "strength", "defence", "hitpoints", "prayer"] {
                    cheat(c, &format!("setstat {skill} 99"));
                }
                cheat(c, "setvar zanaris 6");
                cheat(c, "setvar trail_status 133");
                for item in [
                    "trail_clue_hard_sextant028 1",
                    "trail_sextant 1",
                    "trail_watch 1",
                    "trail_chart 1",
                    "spade 1",
                    "dragon_dagger_p 1",
                    "4dose2antipoison 1",
                    "shark 15",
                    "coins 1000",
                ] {
                    cheat(c, &format!("give {item}"));
                }
                cheat(
                    c,
                    &tele_args(DUEL_CHALLENGE.level, DUEL_CHALLENGE.x, DUEL_CHALLENGE.z),
                );
                true
            }),
        },
        wait: Wait {
            arm: Proof::ItemId { id: 3554, count: 1 },
            budget_ticks: 240,
        },
    });
    let clue_prep_gate = crate::named_predicates::NamedPredicateGate::bind(
        "companions_prepared",
        crate::named_predicates::NamedPredicateParams::CompanionsPrepared(
            crate::named_predicates::CompanionsPreparedParams {
                evidence: std::borrow::Cow::Borrowed(
                    crate::named_predicates::EVIDENCE_CLUE_COMPANIONS_PREPARED,
                ),
                barrier: prep_barrier.clone(),
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("companions_prepared gate binds");
    steps.push(Step {
        name: "wait for the clue helper fixture before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_COMPANIONS_PREPARED,
            ready: Box::new(move |snap| {
                clue_prep_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 600,
        },
    });
    steps.push(start_catalog_step());
    let witness_handle =
        crate::named_predicates::ClueFleetWitnessHandle::from_arc(Arc::clone(&witness));
    let identities_gate = crate::named_predicates::NamedPredicateGate::bind(
        "clue_duel_identities",
        crate::named_predicates::NamedPredicateParams::ClueWitness(witness_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("clue_duel_identities gate binds");
    steps.push(Step {
        name: "begin two-slot clue-duel witness after Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_IDENTITIES,
            ready: Box::new(move |snap| {
                identities_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 300,
        },
    });
    let handshake_gate = crate::named_predicates::NamedPredicateGate::bind(
        "clue_duel_handshake",
        crate::named_predicates::NamedPredicateParams::ClueWitness(witness_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("clue_duel_handshake gate binds");
    steps.push(Step {
        name: "observe both no-stake exact-rule duel handshakes and pen entry",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_HANDSHAKE,
            ready: Box::new(move |snap| {
                handshake_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 900,
        },
    });
    let trail_gate = crate::named_predicates::NamedPredicateGate::bind(
        "clue_duel_trail",
        crate::named_predicates::NamedPredicateParams::ClueWitness(witness_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("clue_duel_trail gate binds");
    steps.push(Step {
        name: "observe dig, casket, forfeit, helper reset, and reward",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_TRAIL,
            ready: Box::new(move |snap| {
                trail_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 900,
        },
    });
    let reward_gate = crate::named_predicates::NamedPredicateGate::bind(
        "clue_duel_reward_banked",
        crate::named_predicates::NamedPredicateParams::ClueWitness(witness_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("clue_duel_reward_banked gate binds");
    steps.push(Step {
        name: "observe new reward in a fresh bank with both HP totals unchanged",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_REWARD_BANKED,
            ready: Box::new(move |snap| {
                reward_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: clue_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 900,
        },
    });
    // The close step sends nothing to the game. It is a `Repeat` so that the
    // solver's pack and bank are still observed once per game tick until the
    // bank closes; the arm and the 120-tick budget are the oracle's own.
    let close_witness = Arc::clone(&witness);
    steps.push(Step {
        name: "watch ClueSolver close the reward bank",
        kind: StepKind::Repeat {
            send: Box::new(move |_, snap| {
                close_witness
                    .lock()
                    .expect("clue witness mutex")
                    .observe(0, snap);
                true
            }),
        },
        wait: Wait {
            arm: Proof::BankClosed,
            budget_ticks: 120,
        },
    });
    // Contract item 7 asks for ClueSolver's next status after the close. The
    // script moves on in the game tick that follows the close, so the run
    // observes three more game ticks (the host log prints the status the
    // script paints). It gates nothing: the oracle is the close above.
    let status_gate = crate::named_predicates::NamedPredicateGate::bind(
        "clue_duel_status_settled",
        crate::named_predicates::NamedPredicateParams::ClueDuelStatusSettled(
            crate::named_predicates::ClueDuelStatusSettledParams::with_default_ticks(
                witness_handle,
            ),
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("clue_duel_status_settled gate binds");
    steps.push(Step {
        name: "observe ClueSolver's next status after the bank closes",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_STATUS_SETTLED,
            ready: Box::new(move |snap| {
                status_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: clue_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 30,
        },
    });
    Scenario {
        name: "clue_duel_3554",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::BankClosed,
        companions: vec![clue_witness_companion(witness, prep_barrier)],
        settings: ScenarioSettings {
            full_rate: true,
            only_render_selected: false,
            require_mainland_base: true,
            deadline: Duration::from_secs(360),
            start_script: Some("ClueSolver"),
            fleet_start: Some(FleetStart::ClueDuel),
            script_settings_inject: Some(&[
                ScriptSettingInject {
                    id: "useTeleports",
                    value: ScriptInjectValue::Bool(false),
                },
                ScriptSettingInject {
                    id: "restorePrayer",
                    value: ScriptInjectValue::Bool(false),
                },
            ]),
            fixture_loadouts: Some(CLUE_DUEL_FIXTURE_LOADOUTS),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// The clue witness step's read-only terminal summary: the solver's reward
/// deposits and equipment deposits in snapshot ticks, read at terminal time
/// only, on a pass and on a failure alike.
fn clue_terminal_summary(
    witness: &Arc<Mutex<ClueFleetWitness>>,
) -> Option<Box<dyn Fn() -> String + Send + Sync>> {
    let witness = Arc::clone(witness);
    Some(Box::new(move || {
        witness
            .lock()
            .expect("clue witness mutex")
            .terminal_summary()
    }))
}

/// The KQ witness steps' read-only terminal summary closure: one
/// shared witness, read at terminal time only, on a pass and on a
/// failure alike.
fn kq_terminal_summary(
    witness: &Arc<Mutex<KqFleetWitness>>,
) -> Option<Box<dyn Fn() -> String + Send + Sync>> {
    let witness = Arc::clone(witness);
    Some(Box::new(move || {
        witness.lock().expect("KQ witness mutex").terminal_summary()
    }))
}

/// Four-account max-stat JiveKQ gold: all members share one minted roster,
/// provision from Shantay, descend together, kill both Queen phases, and
/// return through the next fresh bank. A listed drop banked on the way is
/// recorded in the receipt, never required (see [`KQ_LOOT_IDS`]). JiveKQ
/// is not Start-enabled in 0.1.9 (its catalog card is dim); this witness
/// Starts it past the dim for the Beta 1 qualification (see
/// [`KQ_LEADER_ROPES`]).
pub(crate) fn jive_kq_four_scenario() -> Scenario {
    let witness = Arc::new(Mutex::new(KqFleetWitness::default()));
    let prep_barrier = PairPrepBarrier::new(3);
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed four-account KQ banks and stage at Shantay",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                seed_kq_profile(c, true, KQ_LEADER_ROPES);
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: KQ_BANK.x,
                z: KQ_BANK.z,
                level: KQ_BANK.level,
                radius: 8,
            },
            budget_ticks: 240,
        },
    });
    let kq_prep_gate = crate::named_predicates::NamedPredicateGate::bind(
        "companions_prepared",
        crate::named_predicates::NamedPredicateParams::CompanionsPrepared(
            crate::named_predicates::CompanionsPreparedParams {
                evidence: std::borrow::Cow::Borrowed(
                    crate::named_predicates::EVIDENCE_KQ_COMPANIONS_PREPARED,
                ),
                barrier: prep_barrier.clone(),
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("companions_prepared gate binds");
    steps.push(Step {
        name: "wait for all three KQ companion fixtures before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_COMPANIONS_PREPARED,
            ready: Box::new(move |snap| {
                kq_prep_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 600,
        },
    });
    let kq_handle = crate::named_predicates::KqFleetWitnessHandle::from_arc(Arc::clone(&witness));
    let arm_step = crate::named_predicates::NamedArmingStep::bind(
        "kq_armed",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
    )
    .expect("kq_armed step binds");
    steps.push(Step {
        name: "arm KQ witness before the delayed leader Start",
        kind: StepKind::Perform {
            send: Box::new(move |_, _| {
                arm_step.arm();
                true
            }),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 20,
        },
    });
    steps.push(start_catalog_step());
    let identities_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_identities",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_identities gate binds");
    steps.push(Step {
        name: "begin four-slot KQ witness after Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_IDENTITIES,
            ready: Box::new(move |snap| {
                identities_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 400,
        },
    });
    let descent_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_first_descent",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_first_descent gate binds");
    steps.push(Step {
        name: "observe pass sources, exact packs, peer holds, consumed ropes, and first descent",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_FIRST_DESCENT,
            ready: Box::new(move |snap| {
                descent_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 2400,
        },
    });
    let combat_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_first_combat",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_first_combat gate binds");
    steps.push(Step {
        name: "observe both forms and each member's protected cardinal combat contribution",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_FIRST_COMBAT,
            ready: Box::new(move |snap| {
                combat_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 2400,
        },
    });
    let kill_bank_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_first_kill_banked",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_first_kill_banked gate binds");
    steps.push(Step {
        name: "observe alive-zero-absent kill and first fresh bank return",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_FIRST_KILL_BANKED,
            ready: Box::new(move |snap| {
                kill_bank_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 3600,
        },
    });
    let reentry_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_second_descent",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_second_descent gate binds");
    steps.push(Step {
        name: "observe all four restock, descend again, and attack the respawn",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_SECOND_DESCENT,
            ready: Box::new(move |snap| {
                reentry_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 3600,
        },
    });
    let safe_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_safe_complete",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_safe_complete gate binds");
    steps.push(Step {
        name: "observe escapes, overlapping restock, second kill, and safe bank teardown",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_SAFE_COMPLETE,
            ready: Box::new(move |snap| {
                safe_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 3600,
        },
    });
    // Coordinated safe finish (JIVE-KQ-1024). The step above ends only
    // when every KQ witness holds for the whole fleet, so party
    // coordination stays intact until no teammate still needs it.
    // Only then does the scenario stop the fleet: `StopScript` runs
    // the product Stop path for every stashed fleet slot
    // (`host-play/src/live_start.rs`, the `on_stop_script` branch stops
    // each pending card), and its `ScriptIdle` arm holds only on the
    // host's observed idle driven slot. The 10-tick budget is the
    // existing Stop guard (`quester.rs`, "stop Quester mid-quest").
    // With the scripts stopped, the finish closes every bank the
    // bots still have open and then proves the current closed state.
    // Each companion closes its own bank in `pair_companion_frame`
    // throughout the finish, and the Await below requires every
    // companion's latest post-finish observation to show it closed
    // (`KqFleetWitness::finish_ready`): an open observation revokes
    // that slot until a later closed one, so a bank interaction the
    // stopped script had already sent may land and be closed again
    // without counting stale. The driven bot's close sends run last,
    // after that Await, so its in-flight interaction has the whole
    // companion finish to land before the repeated sends start; its
    // `BankClosed` arm and the scenario proof then judge the driven
    // bank's real current state. One close send is acted on by the
    // next game tick and the companion send pacing is 400 ms
    // (`send_ok`), under one 600 ms tick; the 120-tick budgets are
    // the guards this file already uses for a `BankClosed` watch
    // (`clue_duel_3554_scenario`), not expected durations. The
    // sticky `safely_banked` latch never proves the finish.
    steps.push(Step {
        name: "stop the KQ fleet after every witness is met",
        kind: StepKind::StopScript,
        wait: Wait {
            arm: Proof::ScriptIdle,
            budget_ticks: 10,
        },
    });
    let finish_witness = Arc::clone(&witness);
    steps.push(Step {
        name: "begin the KQ safe finish after the fleet stop",
        kind: StepKind::Perform {
            send: Box::new(move |_, _| {
                finish_witness
                    .lock()
                    .expect("KQ witness mutex")
                    .begin_finish();
                true
            }),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 20,
        },
    });
    let finish_ready_gate = crate::named_predicates::NamedPredicateGate::bind(
        "kq_finish_ready",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("kq_finish_ready gate binds");
    steps.push(Step {
        name: "observe every companion bank closed after the fleet stop",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_FINISH_READY,
            ready: Box::new(move |snap| {
                finish_ready_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: kq_terminal_summary(&witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 120,
        },
    });
    steps.push(Step {
        name: "close the driven bot's bank after the fleet stop",
        kind: StepKind::Repeat {
            send: Box::new(|c, snapshot| {
                matches!(
                    Interactions::new(snapshot, c).close_modal(),
                    SendResult::Sent { .. } | SendResult::Refused { .. }
                )
            }),
        },
        wait: Wait {
            arm: Proof::BankClosed,
            budget_ticks: 120,
        },
    });
    Scenario {
        name: "jive_kq_four",
        seed: Seed {
            profiles: vec![
                ("test", "test"),
                ("test2", "test2"),
                ("test3", "test3"),
                ("test4", "test4"),
            ],
            mainland: true,
        },
        steps,
        proof: Proof::BankClosed,
        companions: (1..4)
            .map(|profile| {
                kq_witness_companion(profile, Arc::clone(&witness), prep_barrier.clone())
            })
            .collect(),
        settings: ScenarioSettings {
            full_rate: true,
            only_render_selected: false,
            require_mainland_base: true,
            start_script: Some("JiveKQ"),
            fleet_start: Some(FleetStart::JiveKq),
            deadline: KQ_WATCHDOG,
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
