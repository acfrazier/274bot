//! The Entrana strip and restore: the monk's restriction in front of the box
//! row's own arms, and the reclaim the collect's exit owes.

use super::*;
use std::ops::ControlFlow;

mod verbs;
pub(super) use verbs::*;

/// The monk's restriction from `content/scripts/areas/area_port_sarim/scripts/monk_of_entrana.rs2:26-50`.
/// Categories at lines 27–49 apply to both the pack and worn equipment;
/// the `cannon_parts` category at line 50 applies to the pack alone.
pub fn restricted_item(selected: Option<&SelectedGameData>, id: i32, pack: bool) -> bool {
    let Some(category) = selected
        .and_then(|data| data.item_by_id(id))
        .and_then(|item| item.category.as_deref())
    else {
        return false;
    };
    match category {
        "armour_hands" | "weapon_staff" | "armour_helmet" | "armour_body" | "armour_legs"
        | "armour_shield" | "armour_cape" | "armour_godcape" | "weapon_slash" | "weapon_blunt"
        | "weapon_stab" | "weapon_crossbow" | "weapon_axe" | "weapon_pickaxe"
        | "weapon_javelin" | "weapon_2h_sword" | "weapon_spear" | "weapon_spiked"
        | "weapon_thrown" | "weapon_scythe" | "weapon_bow" | "weapon_claws" | "weapon_polearm" => {
            true
        }
        "cannon_parts" => pack,
        _ => false,
    }
}

/// The cap's Entrana box: membership is the identified row's own selected
/// `trail_coord`, decoded the landed way, inside this square on level 0 — the
/// frozen `isEntranaClueCoord` and never a copied `CLUE_DB`. The one selected
/// member is `trail_clue_hard_riddle027` (`3579`), whose `0_44_52_2_23`
/// decodes to `(2818, 3351, 0)`.
pub(super) const ENTRANA_X_MIN: i32 = 2_802;
pub(super) const ENTRANA_X_MAX: i32 = 2_878;
pub(super) const ENTRANA_Z_MIN: i32 = 3_329;
pub(super) const ENTRANA_Z_MAX: i32 = 3_393;
pub(super) const ENTRANA_LEVEL: i32 = 0;

/// The frozen `Withdraw-1` label the restore's claim rides; the bank row's own
/// posted action slots are matched by the host and never by this machine.
pub(super) const WITHDRAW_ONE: &str = "Withdraw-1";

/// The native clue's one bank approach/open attempt failed its existing
/// walk or readiness deadline. Sherlock maps this terminal reason to Blocked.
pub const BANK_APPROACH_FAILED: &str = "bank-approach-failed";

/// The caps' own name for a name that would not go back on — the frozen
/// `could not re-equip … — will retry` line, logged with this token and never a
/// machine kind. `supplies-needed` stays the arrived dig's own wait-class.
pub(super) const RESTORE_INCOMPLETE: &str = "restore-incomplete";

/// The frozen `still holding Entrana-banned gear after bank prep — will retry`
/// line: the strip's own give-up, logged while the listed names stay listed and
/// the row's own arms wait for the next attempt rather than walking with the
/// gear in hand.
pub(super) const STILL_HOLDING: &str =
    "still holding Entrana-banned gear after bank prep — will retry";

/// The Entrana strip/restore window after an observed bank is ready: how long
/// a gear operation has to settle before its existing named failure path runs.
/// Bank approach and open use the shared bank-open walk/readiness bounds below.
/// Freeze-honored like every other window here.
pub(super) const ENTRANA_WAIT_MS: u64 = 30_000;

/// Whether the identified row arms the strip: the row's own selected
/// `trail_coord`, decoded by the landed decoder, inside the cap's box on level
/// 0 — and never a casket. The param is the whole membership: no copied
/// `CLUE_DB` coordinate, no frozen coordinate table and no second classify.
pub(super) fn entrana_coord(row: &TrailMembershipRow) -> bool {
    if row.role == CASKET_ROLE {
        return false;
    }
    let coord = row
        .params
        .iter()
        .find(|param| param.key == "trail_coord")
        .map(|param| param.value.as_str());
    let Some(tile) = coord.and_then(decode_trail_coord) else {
        return false;
    };
    tile.level == ENTRANA_LEVEL
        && (ENTRANA_X_MIN..=ENTRANA_X_MAX).contains(&tile.x)
        && (ENTRANA_Z_MIN..=ENTRANA_Z_MAX).contains(&tile.z)
}

/// One posted worn row selected by the item's selected category. Its display
/// name is retained only for the host's unequip and reclaim actions.
pub(super) struct Worn<'a> {
    pub(super) name: &'a str,
}

/// The first posted worn row whose selected item's category is restricted, in
/// posted order. The page is the host's marshalling of the worn rows with
/// their own slot, and never `Equipment.items()` — which drops the slot — and
/// never a scan of the item table.
pub(super) fn pick_worn<'a>(
    selected: Option<&SelectedGameData>,
    pages: &'a dyn Pages,
) -> Option<Worn<'a>> {
    let mut found = None;
    pages.for_each_worn(&mut |row| {
        let Some(id) = row.id else {
            return ControlFlow::Continue(());
        };
        let Some(name) = row.name else {
            return ControlFlow::Continue(());
        };
        if restricted_item(selected, id, false) {
            found = Some(Worn { name });
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// The first posted pack row whose selected item's category is restricted: the
/// strip's deposit candidate, listed or not. The row needs a positive count
/// and its posted display name for the host's deposit action.
pub(super) fn pick_pack_restricted(
    selected: Option<&SelectedGameData>,
    pages: &dyn Pages,
) -> Option<String> {
    let mut found = None;
    pages.for_each_inv(&mut |row| {
        let Some(id) = row.id else {
            return ControlFlow::Continue(());
        };
        let Some(name) = row.name else {
            return ControlFlow::Continue(());
        };
        let Some(count) = row.count else {
            return ControlFlow::Continue(());
        };
        if count > 0 && restricted_item(selected, id, true) {
            found = Some(name.to_string());
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// The frozen make-room deposit's own row pick over this call's posted pack
/// page: the first row with a posted non-zero count, a posted name and a posted
/// id the selected trail facts do not name, that is not one of the restore's
/// own listed names and not a row this attempt has already tried.
///
/// The identity the frozen predicate protects is `CLUE_DB[id]` and
/// `CASKET_IDS[id]`: the selected `trails` facts are this revision's own answer
/// to both — the membership rows are the clue scrolls, the caskets and the
/// probes, and the `challenge_answers` rows are the challenge scrolls — so a
/// clue the trail still owns is never banked here. A row the page posted no id
/// for is not a row this deposit can identify, and it is skipped rather than
/// banked blind. No selected data at all is the same refusal: this machine
/// makes no room it cannot check.
pub(super) fn make_room_row(
    selected: Option<&SelectedGameData>,
    pages: &dyn Pages,
    listed: &[String],
    tried: &[String],
) -> Option<String> {
    let facts = selected?.trails()?;
    let mut found = None;
    pages.for_each_inv(&mut |row| match bankable_name(row, facts, listed, tried) {
        Some(name) => {
            found = Some(name.to_string());
            ControlFlow::Break(())
        }
        None => ControlFlow::Continue(()),
    });
    found
}

/// Whether this call's posted pack page holds a row with this display name and
/// a positive count: the observation the strip's deposit and the restore's
/// claim both read. A page that posted no such row holds nothing.
pub(super) fn pack_holds_name(pages: &dyn Pages, name: &str) -> bool {
    let mut found = false;
    pages.for_each_inv(&mut |row| {
        found = posted_named(row.name, name) && positive_count(row.count);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// Whether this call's posted worn page holds a row with this display name: the
/// restore's own completion read, one listed name at a time.
pub(super) fn worn_name(pages: &dyn Pages, name: &str) -> bool {
    let mut found = false;
    pages.for_each_worn(&mut |row| {
        found = posted_named(row.name, name);
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// Whether `names` lists `name`, ignoring ASCII case.
fn contains_name(names: &[String], name: &str) -> bool {
    names.iter().any(|listed| listed.eq_ignore_ascii_case(name))
}

/// Whether a posted display name is `name`, ignoring ASCII case.
fn posted_named(posted: Option<&str>, name: &str) -> bool {
    posted.is_some_and(|posted| posted.eq_ignore_ascii_case(name))
}

/// A listed name that the posted pages show neither worn nor held.
fn missing_name(pages: &dyn Pages, name: &str) -> bool {
    !worn_name(pages, name) && !pack_holds_name(pages, name)
}

/// The display name of a posted pack row this room-making deposit may bank: a
/// named, counted, identified row that is neither listed for reclaim, nor tried
/// already, nor owned by the trail's own facts.
fn bankable_name<'a>(
    row: ItemRef<'a>,
    facts: &api::game_data::TrailFacts,
    listed: &[String],
    tried: &[String],
) -> Option<&'a str> {
    let name = row.name?;
    let id = row.id?;
    if !row.count.is_some_and(|count| count > 0) {
        return None;
    }
    if contains_name(listed, name) || contains_name(tried, name) {
        return None;
    }
    let owned_by_trail = facts.rows.iter().any(|trail| trail.id == id)
        || facts.challenge_answers.iter().any(|answer| answer.id == id);
    (!owned_by_trail).then_some(name)
}

/// This call's posted bank interface. Only a posted `true` is an open one: an
/// omitted slot is unobserved rather than closed, so no deposit or claim is
/// ever sent on an invented open bank.
pub(super) fn bank_open(pages: &dyn Pages) -> bool {
    pages.bank_open() == Some(true)
}

/// Whether this call's posted `here` stands on the posted booth's own level
/// inside the frozen `ARRIVE_RADIUS`: the same arrival rule every walk arm here
/// reads, applied to the booth page rather than to a decoded tile.
pub(super) fn booth_arrival(booth: &BoothRef<'_>, pages: &dyn Pages) -> Arrival {
    let Some(here) = pages.here() else {
        return Arrival::Unknown;
    };
    let tile = booth.tile();
    if here.level != booth.level || chebyshev(here, tile) > i64::from(ARRIVE_RADIUS) {
        Arrival::Walking
    } else {
        Arrival::Arrived
    }
}

/// The frozen `could not re-equip … — will retry` line, named the way the caps
/// do (`restore-incomplete`): a log through `callback.log`, never a machine
/// kind, and the names it carries stay listed.
pub(super) fn restore_incomplete(names: &str) -> String {
    format!("{RESTORE_INCOMPLETE}: could not re-equip {names} — will retry")
}
/// One call's verdict on a bounded attempt: the value it returns, and whether
/// the attempt's state carries on to the next call.
struct Step {
    value: Option<Value>,
    carry: bool,
}

impl ClueRuntime {
    /// The Entrana restore the collect's exit owes while `strippedGear` is
    /// non-empty: the frozen `restoreStrippedGear`, one verb per call over this
    /// call's posted pages.
    ///
    /// In order: every listed name this call's posted worn page already shows
    /// is done with; every listed name that page does not show but the posted
    /// pack holds goes back on (`wear`, the landed equip-from-pack verb); and
    /// what is left is claimed at the bank — the walk to the nearest stand, the
    /// posted booth's own `open-booth`, the frozen make-room deposit while the
    /// pack is too full to take the claim, and one `Withdraw-1` per missing
    /// name. A Wear may close the bank on 289; a later missing name starts a
    /// new bank cycle. The read is by display name, the way the frozen
    /// `Equipment.contains` and `Bank.withdraw` read it, and by nothing else.
    ///
    /// `None` is the restore's own completion: the list is empty and the
    /// caller's next step may go out. One attempt is bounded by this machine's
    /// own `ENTRANA_WAIT_MS` window; past it the names that are still not back
    /// on are the named `restore-incomplete` log and the next call starts a
    /// fresh attempt, so a name that will not go back on stays listed, is never
    /// a machine kind, and never lets the finish latch report the trail solved.
    pub(super) fn restore(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
    ) -> Option<Value> {
        if self.stripped.is_empty() {
            return None;
        }
        // Every listed name is worn again: the frozen list empties and the
        // caller's own completion step may go out. Read before the attempt, so
        // a page that came back on its own needs no verb at all.
        if self.stripped.iter().all(|name| worn_name(pages, name)) {
            self.stripped.clear();
            self.restore = None;
            self.clock.deadline = None;
            return None;
        }
        let mut state = match self.restore.take() {
            Some(state) => state,
            None => {
                // A fresh attempt: the previous one's window is not this one's.
                self.clock.arm(ENTRANA_WAIT_MS);
                Restore::default()
            }
        };
        let step = self.restore_step(selected, pages, &mut state);
        if step.carry {
            self.restore = Some(state);
        }
        step.value
    }

    /// One call of the restore attempt: the wear pass first, then the claims.
    fn restore_step(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        state: &mut Restore,
    ) -> Step {
        if let Some(step) = self.wear_step(pages) {
            return step;
        }
        Self::settle_sent(pages, state);
        // The claims: the names this call's posted pack page does not hold
        // either. One in flight at a time — a claim this call no longer reads as
        // missing has landed, and one that is still missing was not observed to
        // land, so this attempt gives up on that name. The next attempt starts
        // with an empty tried list and claims it again.
        let claim = self
            .stripped
            .iter()
            .find(|name| missing_name(pages, name) && !state.tried.contains(name))
            .cloned();
        match claim {
            Some(name) => self.claim_step(selected, pages, state, name),
            None if bank_open(pages) => {
                // Nothing left to claim and the interface is still up: the close
                // is this call's verb, and the names that did not come back are
                // read on the call after it.
                Step {
                    value: Some(close_verb(self.token)),
                    carry: true,
                }
            }
            // Nothing left to claim with the interface down: the attempt is
            // over and the names that are still missing are the named log.
            None => Step {
                value: Some(self.incomplete(pages)),
                carry: false,
            },
        }
    }

    /// The wear pass: a listed name absent from the posted worn page but held in
    /// the posted pack goes back on now, one per call. Wear is accepted with the
    /// bank open; 289 closes the bank as it equips. A wear verb the page never
    /// settles is the whole attempt's window running out: the frozen `could not
    /// re-equip … — will retry` over the names that are still not back on.
    fn wear_step(&mut self, pages: &dyn Pages) -> Option<Step> {
        let name = self
            .stripped
            .iter()
            .find(|name| !worn_name(pages, name) && pack_holds_name(pages, name))
            .cloned()?;
        if self.clock.bound_reached() {
            return Some(Step {
                value: Some(self.incomplete(pages)),
                carry: false,
            });
        }
        Some(Step {
            value: Some(wear_verb(&name, self.token)),
            carry: true,
        })
    }

    /// Settles the claim the previous call sent: a name the page still reads as
    /// missing was not observed to land, so this attempt gives up on it.
    fn settle_sent(pages: &dyn Pages, state: &mut Restore) {
        if let Some(sent) = state.sent.take() {
            if missing_name(pages, &sent) {
                state.tried.push(sent);
            }
        }
    }

    /// Claims one listed name the posted pack does not hold. The bank approach
    /// and the make-room deposit come first; the claim itself goes out last.
    fn claim_step(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        state: &mut Restore,
        name: String,
    ) -> Step {
        // The bank this claim needs is the shared approach: the walk to
        // the nearest stand, the posted booth's own open, and then the
        // claim itself.
        if let Some(step) = self.bank_approach(&mut state.bank, pages) {
            return Step {
                carry: step.get("kind").and_then(Value::as_str) != Some("aborted"),
                value: Some(step),
            };
        }
        // The frozen make-room deposit, between the open bank and the
        // claim: a pack that cannot take the withdrawn name banks what
        // the frozen predicate takes first, so a pack that filled up
        // over the trail does not make the reclaim wait forever.
        if let Some(step) = self.make_room(selected, state, pages) {
            return Step {
                value: Some(step),
                carry: true,
            };
        }
        state.sent = Some(name.clone());
        Step {
            value: Some(withdraw_verb(&name, self.token)),
            carry: true,
        }
    }

    /// The frozen `restoreStrippedGear`'s own make-room deposit, between the
    /// open bank and the claim: while this call's posted pack has fewer free
    /// slots than the listed names its pages do not hold, one posted pack row
    /// the frozen predicate takes goes to the bank, so the gear about to be
    /// claimed has somewhere to land. Without it a pack that filled up over
    /// the trail never takes a claim: the recoverable path that reaches the exit
    /// with a full pack is a real one — the casket reward fills it — and the
    /// reclaim would retry against the same full pack forever, holding the
    /// finish latch and starving the sibling grind.
    ///
    /// The predicate is the frozen `!want.includes(name) && CLUE_DB[id] ===
    /// undefined && CASKET_IDS[id] === undefined`: a listed name is never
    /// banked here, and a posted row whose id the selected trail facts name — a
    /// clue scroll, a casket, a challenge scroll — is left alone. Everything
    /// else in the pack, food included, is the frozen deposit's to take.
    ///
    /// The frozen `depositAllMatching` banks every match in one action; this
    /// machine banks one row per call and never the same row twice inside one
    /// attempt, so a bank that refuses the deposit ends the attempt — the
    /// claim it was making room for goes out as usual — rather than repeating
    /// the same verb forever. A page that posted no `inv_size` has not said how
    /// full the pack is, and no room is made on an invented one.
    pub(super) fn make_room(
        &self,
        selected: Option<&SelectedGameData>,
        state: &mut Restore,
        pages: &dyn Pages,
    ) -> Option<Value> {
        // The row this attempt's deposit went out for: a page that still holds
        // it did not observe it land, so this attempt does not send it again.
        if let Some(sent) = state.room_sent.take() {
            if pack_holds_name(pages, &sent) {
                state.room_tried.push(sent);
            }
        }
        let free = i64::from(pages.inv_size()?) - occupied(pages);
        let missing = self
            .stripped
            .iter()
            .filter(|name| !worn_name(pages, name) && !pack_holds_name(pages, name))
            .count();
        if free >= missing as i64 {
            return None;
        }
        let name = make_room_row(selected, pages, &self.stripped, &state.room_tried)?;
        state.room_sent = Some(name.clone());
        Some(deposit_verb(&name, self.token))
    }

    /// The `restore-incomplete` give-up: the frozen `could not re-equip … — will
    /// retry` over the names this call's posted worn page still does not show,
    /// with the attempt dropped so the next call starts a fresh one. The list
    /// keeps them, so the finish latch stays blocked and nothing downstream ever
    /// reads the reclaim as done. A log through `callback.log` and never a
    /// machine kind.
    pub(super) fn incomplete(&mut self, pages: &dyn Pages) -> Value {
        let names: Vec<&str> = self
            .stripped
            .iter()
            .filter(|name| !worn_name(pages, name))
            .map(String::as_str)
            .collect();
        self.restore = None;
        self.clock.deadline = None;
        json!({
            "kind": "callback.log",
            "token": self.token,
            "message": restore_incomplete(&names.join(", ")),
        })
    }

    /// The Entrana strip in front of the identified box row's own arms: the
    /// source category rule at
    /// `content/scripts/areas/area_port_sarim/scripts/monk_of_entrana.rs2:26-50`,
    /// followed by the bank approach's own two halves, one verb per call.
    ///
    /// Membership is this row's own selected `trail_coord`, decoded the landed
    /// way and inside the cap box — `entrana_coord` — and nothing else: a casket
    /// never arms it and no copied `CLUE_DB` is consulted. In order: every worn
    /// item with a restricted category is unequipped with the landed `unequip`
    /// verb — the worn row's own `Remove`, because the host's `wear` resolves
    /// inventory rows alone — and listed by its display name for reclaim; then
    /// every pack row with a restricted category goes to the bank, one per call,
    /// and the interface closes before the row's own arms run. `cannon_parts`
    /// applies to pack rows only, as in the content rule.
    ///
    /// `None` is the fall-through: not a box row, or a strip this step already
    /// settled. The listed names outlive the step — they are the restore's own
    /// list — and a strip that cannot finish re-arms and logs rather than
    /// walking with restricted gear in hand: the frozen `bankFirst` returns
    /// false on that same failure and the trail does not run.
    pub(super) fn strip(
        &mut self,
        row: &TrailMembershipRow,
        pages: &dyn Pages,
        selected: Option<&SelectedGameData>,
    ) -> Option<Value> {
        if !entrana_coord(row) {
            return None;
        }
        let mut state = match self.strip.take() {
            Some(state) => state,
            None => {
                self.clock.arm(ENTRANA_WAIT_MS);
                Strip::default()
            }
        };
        let step = self.strip_step(selected, pages, &mut state);
        if step.carry {
            self.strip = Some(state);
        }
        step.value
    }

    /// One call of the strip: the unequip pass, then the deposit pass, then the
    /// exit. A settled strip is a fall-through.
    fn strip_step(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        state: &mut Strip,
    ) -> Step {
        if state.settled {
            return Step {
                value: None,
                carry: true,
            };
        }
        // The unequip pass. The verb repeats while the row stays on the posted
        // page — the host fails closed on an item that is already gone — and a
        // whole window of that is the frozen `still holding …` line with a
        // fresh attempt behind it.
        if let Some(worn) = pick_worn(selected, pages) {
            return self.unequip_step(&worn);
        }
        // The deposit pass selects every posted pack row in a restricted
        // category, whether it was just unequipped or was already carried.
        if let Some(name) = pick_pack_restricted(selected, pages) {
            return self.deposit_step(pages, &name, state);
        }
        // The exit: the interface closes once while it is up, and then the row's
        // own arms run for the rest of the step.
        if bank_open(pages) {
            return Step {
                value: Some(close_verb(self.token)),
                carry: true,
            };
        }
        state.settled = true;
        Step {
            value: None,
            carry: true,
        }
    }

    /// Unequips one restricted worn item and lists it for reclaim.
    fn unequip_step(&mut self, worn: &Worn<'_>) -> Step {
        if self.clock.bound_reached() {
            return Step {
                value: Some(self.still_holding()),
                carry: false,
            };
        }
        self.list(worn);
        Step {
            value: Some(unequip_verb(worn.name, self.token)),
            carry: true,
        }
    }

    /// Banks one restricted pack row, approaching the bank first.
    fn deposit_step(&mut self, pages: &dyn Pages, name: &str, state: &mut Strip) -> Step {
        if let Some(step) = self.bank_approach(&mut state.bank, pages) {
            return Step {
                carry: step.get("kind").and_then(Value::as_str) != Some("aborted"),
                value: Some(step),
            };
        }
        if self.clock.bound_reached() {
            return Step {
                value: Some(self.still_holding()),
                carry: false,
            };
        }
        Step {
            value: Some(deposit_verb(name, self.token)),
            carry: true,
        }
    }

    /// The strip's bounded window ran out: the frozen `still holding …` line, with
    /// a fresh attempt behind it.
    fn still_holding(&mut self) -> Value {
        self.clock.arm(ENTRANA_WAIT_MS);
        json!({
            "kind": "callback.log",
            "token": self.token,
            "message": STILL_HOLDING,
        })
    }

    /// One bounded Entrana bank approach shared by strip and restore. This
    /// clue is a page→verb machine, not BankOpen's `Cx` action-poll context;
    /// nesting it would transfer token ownership into that scheduler.
    /// Sherlock instead posts the reach capability's stand facts for the
    /// booth (`script::reach_rules::Target::stand_facts`), and this follows them.
    ///
    /// Native pages walk their proved stand directly; compatibility pages
    /// send one nearest-bank route. Each changed stand is walked once. Shared
    /// bank-open walk/readiness bounds fail closed on missing approach facts or
    /// a refused open; restore can issue another open only after success and
    /// an observed close.
    pub(super) fn bank_approach(
        &mut self,
        bank: &mut BankApproach,
        pages: &dyn Pages,
    ) -> Option<Value> {
        if bank_open(pages) {
            if !bank.opened {
                bank.opened = true;
                self.clock.arm(ENTRANA_WAIT_MS);
            }
            return None;
        }
        // A closed bank after a proved open starts another restore claim
        // cycle; unchanged closed evidence before success stays latched.
        if bank.opened {
            bank.opened = false;
            bank.open_issued = false;
            bank.approach_dest = None;
            self.clock.arm(crate::bank::compat::WALK_BOUND_MS);
        }
        let booth = pages.nearest_booth();
        if !bank.started {
            bank.started = true;
            self.clock.arm(crate::bank::compat::WALK_BOUND_MS);
            if !booth.as_ref().is_some_and(|booth| booth.approach_present) {
                return Some(walk_nearest_bank_verb(self.token));
            }
        }
        if self.clock.bound_reached() {
            return Some(self.aborted(BANK_APPROACH_FAILED));
        }
        if bank.open_issued {
            return Some(self.emit("wait"));
        }
        if let Some(booth) = booth {
            if let Some(verb) = self.approach_verb(bank, &booth, pages) {
                return Some(verb);
            }
        }
        Some(self.emit("wait"))
    }

    /// The open or the stand walk for the posted booth's approach, when the
    /// approach is present; the compatibility open when it is not.
    fn approach_verb(
        &mut self,
        bank: &mut BankApproach,
        booth: &BoothRef<'_>,
        pages: &dyn Pages,
    ) -> Option<Value> {
        if booth.approach_present {
            if let Some(approach) = booth.approach {
                if approach.can_operate {
                    bank.open_issued = true;
                    self.clock.arm(crate::bank::compat::BANK_READY_MS);
                    return Some(open_booth_verb(booth, self.token));
                }
                if let Some(dest) = approach.dest {
                    if bank.approach_dest != Some(dest) {
                        bank.approach_dest = Some(dest);
                        return Some(bank_stand_walk_verb(dest, self.token));
                    }
                }
            }
            None
        } else if booth_arrival(booth, pages) == Arrival::Arrived {
            // Older compatibility pages do not carry the native-only
            // approach projection. Keep their existing admission rule,
            // but still latch and bound the one open request.
            bank.open_issued = true;
            self.clock.arm(crate::bank::compat::BANK_READY_MS);
            Some(open_booth_verb(booth, self.token))
        } else {
            None
        }
    }

    /// List one stripped item's display name for reclaim, never twice under a
    /// different case.
    pub(super) fn list(&mut self, worn: &Worn<'_>) {
        if self
            .stripped
            .iter()
            .any(|name| name.eq_ignore_ascii_case(worn.name))
        {
            return;
        }
        self.stripped.push(worn.name.to_string());
    }

    /// The adapter's `ownsEquipment` read: the frozen formula's own half that
    /// exists this slice — `strippedGear` is non-empty. True means
    /// do-not-grind-equip, it is read off the machine and never off a page, and
    /// it survives the token the list was made on: a dead session still answers
    /// true while the names are unclaimed. `bankedThisSolve` is not this slice's
    /// and is never set.
    pub(super) fn owns_equipment(&self) -> Value {
        json!({
            "kind": "ownsEquipment",
            "token": self.token,
            "owns": !self.stripped.is_empty(),
        })
    }
}
