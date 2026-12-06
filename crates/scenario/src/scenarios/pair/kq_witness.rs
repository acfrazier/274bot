use super::*;

mod observe;

pub(super) const KQ_BANK: WorldTile = WorldTile {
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
pub(super) const KQ_WATCHDOG: Duration = Duration::from_secs(2_596);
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
pub(super) const KQ_LEADER_ROPES: u32 = 8;
/// The other members never withdraw ropes.
pub(super) const KQ_MEMBER_ROPES: u32 = 4;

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
        let counts = {
            let slot = &mut self.slots[slot_index];
            observe::kq_observe_identity_and_gains(slot, snap);
            observe::kq_observe_bank_and_pack(slot_index, slot, snap)
        };
        if slot_index == 0 {
            observe::kq_observe_leader_ropes(self, slot_index, counts.ropes);
        }
        {
            let slot = &mut self.slots[slot_index];
            observe::kq_observe_surface_and_party(slot, snap);
            observe::kq_observe_lair(slot, snap);
            observe::kq_observe_combat(slot, snap);
            observe::kq_observe_formation(slot_index, slot, snap);
            observe::kq_observe_food(slot, snap, counts.wanted_sharks);
            observe::kq_observe_escapes(slot, snap);
            observe::kq_observe_loot(slot, snap);
            observe::kq_observe_bank_returns(slot, snap, counts.at_bank);
        }
        observe::kq_observe_finish(self, slot_index, snap);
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
        let mut unmet = self.fleet_unmet();
        unmet.extend(self.slot_term_unmet());
        let survival_cleared = self.survival_cleared_lines();
        let slots = self.slot_lines();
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

    fn fleet_unmet(&self) -> Vec<String> {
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
        unmet
    }

    /// The per-slot conjuncts of `complete()`, qualified by slot.
    /// The phases above already imply the other per-slot latches
    /// (packs, ropes, parties, combat gains, second attacks), so
    /// those stay in each slot's own missing list below.
    fn slot_term_unmet(&self) -> Vec<String> {
        let mut unmet: Vec<String> = Vec::new();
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
        unmet
    }

    fn survival_cleared_lines(&self) -> String {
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
        if survival_cleared.is_empty() {
            "none".to_string()
        } else {
            survival_cleared.join(";")
        }
    }

    fn slot_lines(&self) -> String {
        let mut slots = String::new();
        for (index, slot) in self.slots.iter().enumerate() {
            let missing = self.slot_missing(index, slot);
            let (tile, bank) = match slot.last_tile {
                Some((x, z, level)) => (
                    format!("{x},{z},{level}"),
                    slot.last_bank_component.to_string(),
                ),
                None => ("?".to_string(), "?".to_string()),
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
                kq_phase_tick(slot.tick_first_observed),
                kq_phase_tick(slot.tick_first_lair_entry),
                kq_phase_tick(slot.tick_first_kill_entry1),
                kq_phase_tick(slot.tick_first_bank_return),
                kq_phase_tick(slot.tick_second_lair_entry),
                kq_phase_tick(slot.tick_first_kill_entry2),
                kq_phase_tick(slot.tick_second_bank_return),
                kq_phase_tick(slot.tick_safely_banked),
            ));
        }
        slots
    }

    fn slot_missing(&self, index: usize, slot: &KqSlotWitness) -> Vec<String> {
        let mut missing: Vec<String> = Vec::new();
        let mut want = |met: bool, name: &str| {
            if !met {
                missing.push(name.to_string());
            }
        };
        kq_slot_want_all(&mut want, slot);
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
        missing
    }
}

fn kq_phase_tick(tick: Option<u32>) -> String {
    match tick {
        Some(tick) => tick.to_string(),
        None => "absent".to_string(),
    }
}

fn kq_slot_want_all(want: &mut dyn FnMut(bool, &str), slot: &KqSlotWitness) {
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
}

/// The snapshot-derived counts the later observation phases need.
struct KqPackCounts {
    at_bank: bool,
    ropes: i32,
    wanted_sharks: i32,
}
