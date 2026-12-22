//! The deposit loop: it walks the bank side, asks the isolate's matcher where
//! one is named, and sends one deposit click per round until the side is done.

use super::support::transfer_expired;
use super::CallbackContinuation;
use crate::bank::ops::{self, DepositKind, DepositRequest, DepositScan, DepositSpec};
use crate::bank::ops::{DEPOSIT_VIEW_MS, MAX_DEPOSITS};
use crate::interact::InteractReq;
use crate::native::ActionContext;
use api::snapshot::{ItemView, SnapshotView};
use serde_json::{json, Value};
use std::time::Duration;

const VIEW_NOT_READY: &str = "deposit view not ready — waiting for the side backpack";

pub(super) enum DepositMatcher {
    All,
    Keep {
        names: Vec<String>,
        ids: Vec<i32>,
    },
    Callback {
        enabled: bool,
        verdicts: Vec<MatchVerdict>,
    },
}

pub(super) struct MatchVerdict {
    id: i32,
    name: String,
    hit: Option<bool>,
}

#[derive(Clone, Copy)]
pub(super) enum DepositPhase {
    Scan,
    Match {
        index: usize,
        asked_slot: Option<i32>,
    },
    Await(DepositWait),
}

#[derive(Clone, Copy)]
pub(super) struct DepositWait {
    pub(super) request_id: u64,
    pub(super) id: i32,
    pub(super) before: i32,
    pub(super) generation: u64,
    pub(super) started_tick: u64,
    pub(super) started_at: Duration,
}

#[derive(Clone, Copy)]
pub(super) struct DepositFlags {
    pub(super) with_id: bool,
    pub(super) common_junk: bool,
    pub(super) log_present: bool,
}

pub(super) struct DepositLoop {
    matcher: DepositMatcher,
    hook_name: &'static str,
    flags: DepositFlags,
    common_casket_id: Option<i32>,
    log_called: bool,
    generation: Option<u64>,
    round: u8,
    view_started_at: Option<Duration>,
    pub(super) phase: DepositPhase,
}

pub(super) enum DepositStep {
    Continue,
    Wait,
    Done,
    Fail,
    Call {
        hook: &'static str,
        args: Vec<Value>,
        continuation: CallbackContinuation,
    },
    Send {
        request: InteractReq,
        id: i32,
        before: i32,
        generation: u64,
    },
}

impl DepositLoop {
    pub(super) fn new(
        matcher: DepositMatcher,
        hook_name: &'static str,
        flags: DepositFlags,
        common_casket_id: Option<i32>,
    ) -> Self {
        Self {
            matcher,
            hook_name,
            flags,
            common_casket_id,
            log_called: false,
            generation: None,
            round: 0,
            view_started_at: None,
            phase: DepositPhase::Scan,
        }
    }

    fn same_session(&mut self, snapshot: SnapshotView<'_>, login_matches: bool) -> bool {
        let Some(session) = snapshot.bank_session() else {
            return false;
        };
        let generation = *self.generation.get_or_insert(session.value.generation);
        login_matches && session.value.open && session.value.generation == generation
    }

    fn view_expired(&self, now: Duration) -> bool {
        self.view_started_at.is_some_and(|started| {
            now.saturating_sub(started) >= Duration::from_millis(DEPOSIT_VIEW_MS)
        })
    }

    fn wait_view(&mut self, now: Duration) -> DepositStep {
        if self.view_started_at.is_none() {
            self.view_started_at = Some(now);
            if self.flags.log_present && !self.log_called {
                self.log_called = true;
                return DepositStep::Call {
                    hook: "log",
                    args: vec![json!(VIEW_NOT_READY)],
                    continuation: CallbackContinuation::DepositLog,
                };
            }
        }
        DepositStep::Wait
    }

    /// Fails once the deposit view has stayed unready past its window; waits otherwise.
    fn wait_or_fail(&mut self, now: Duration, expired: bool) -> DepositStep {
        if expired {
            DepositStep::Fail
        } else {
            self.wait_view(now)
        }
    }

    fn restart_scan(&mut self) -> DepositStep {
        self.phase = DepositPhase::Scan;
        DepositStep::Continue
    }

    fn advance_to(&mut self, index: usize) -> DepositStep {
        self.phase = DepositPhase::Match {
            index,
            asked_slot: None,
        };
        DepositStep::Continue
    }

    pub(super) fn step(&mut self, cx: &mut ActionContext<'_>, login_matches: bool) -> DepositStep {
        if self.round >= MAX_DEPOSITS {
            return DepositStep::Done;
        }
        let now = cx.active_now();
        let snapshot = cx.snapshot();
        if !self.same_session(snapshot, login_matches) {
            return DepositStep::Done;
        }
        match self.phase {
            DepositPhase::Scan => self.scan(snapshot, now),
            DepositPhase::Match { index, asked_slot } => {
                self.match_row(snapshot, index, asked_slot)
            }
            DepositPhase::Await(wait) => self.await_step(cx, snapshot, wait),
        }
    }

    fn await_step(
        &mut self,
        cx: &ActionContext<'_>,
        snapshot: SnapshotView<'_>,
        wait: DepositWait,
    ) -> DepositStep {
        let Some(receipt) = cx.interaction_receipt(wait.request_id) else {
            return DepositStep::Wait;
        };
        let session_open = snapshot.bank_session().is_some_and(|session| {
            session.value.open && session.value.generation == wait.generation
        });
        if !receipt.accepted || !session_open {
            return DepositStep::Done;
        }
        if snapshot
            .inventory()
            .is_some_and(|pack| ops::count_id(pack.value, wait.id) < wait.before)
        {
            self.round = self.round.saturating_add(1);
            return self.restart_scan();
        }
        if transfer_expired(
            wait.started_tick,
            cx.evidence().tick,
            wait.started_at,
            cx.active_now(),
        ) {
            DepositStep::Done
        } else {
            DepositStep::Wait
        }
    }

    fn scan(&mut self, snapshot: SnapshotView<'_>, now: Duration) -> DepositStep {
        if let DepositMatcher::Callback { .. } = self.matcher {
            return self.scan_callback(snapshot, now);
        }
        let side = snapshot.bank_side().map(|observed| observed.value);
        let pack = snapshot.inventory().map(|observed| observed.value);
        let expired = self.view_expired(now);
        let keep = keep_ids(&mut self.matcher, side);
        let spec = DepositSpec {
            kind: DepositKind::UntilEmpty,
            keep: &[],
            keep_ids: keep,
            only: None,
            best_effort_skipped: 0,
        };
        match ops::deposit_next(
            &spec,
            side,
            pack,
            ops::DepositObservation {
                view_wait_expired: expired,
                same_session: true,
            },
        ) {
            DepositScan::Click(click) => self.prepare_click(snapshot, click),
            DepositScan::WaitView => self.wait_or_fail(now, expired),
            DepositScan::ViewExpired => DepositStep::Fail,
            DepositScan::Done | DepositScan::SessionGone => DepositStep::Done,
            DepositScan::MissingRequired => unreachable!("until-empty has no capacity operation"),
        }
    }

    fn scan_callback(&mut self, snapshot: SnapshotView<'_>, now: Duration) -> DepositStep {
        let side = snapshot.bank_side().map(|observed| observed.value);
        let pack = snapshot.inventory().map(|observed| observed.value);
        let expired = self.view_expired(now);
        let Some(pack) = pack else {
            return self.wait_or_fail(now, expired);
        };
        if !pack.iter().any(|row| row.count > 0) {
            return DepositStep::Done;
        }
        if !pack_usable(side, pack) {
            return self.wait_or_fail(now, expired);
        }
        self.advance_to(0)
    }

    pub(super) fn answer_match(&mut self, hit: bool) -> bool {
        let DepositMatcher::Callback { verdicts, .. } = &mut self.matcher else {
            return false;
        };
        let Some(verdict) = verdicts.last_mut().filter(|entry| entry.hit.is_none()) else {
            return false;
        };
        verdict.hit = Some(hit);
        true
    }

    fn match_row(
        &mut self,
        snapshot: SnapshotView<'_>,
        index: usize,
        asked_slot: Option<i32>,
    ) -> DepositStep {
        let Some(side) = snapshot.bank_side().map(|observed| observed.value) else {
            return self.restart_scan();
        };
        if snapshot.inventory().is_none() {
            return self.restart_scan();
        }
        let Some(row) = side.get(index) else {
            return if asked_slot.is_some() {
                self.restart_scan()
            } else {
                DepositStep::Done
            };
        };
        if !row_current(snapshot, row) {
            return if asked_slot.is_some() {
                self.restart_scan()
            } else {
                self.advance_to(index + 1)
            };
        }
        self.match_current(snapshot, index, row, asked_slot)
    }

    fn match_current(
        &mut self,
        snapshot: SnapshotView<'_>,
        index: usize,
        row: &ItemView,
        asked_slot: Option<i32>,
    ) -> DepositStep {
        let id = row.def.id;
        let name = row.def.name.as_deref().unwrap_or_default();
        if let DepositMatcher::Callback {
            enabled: true,
            verdicts,
        } = &mut self.matcher
        {
            let same_item = |entry: &MatchVerdict| entry.id == id && entry.name == name;
            if let Some(slot) = asked_slot {
                if slot != row.slot || !verdicts.last().is_some_and(same_item) {
                    self.round = self.round.saturating_add(1);
                    return self.restart_scan();
                }
            }
            match verdicts.iter().find(|entry| same_item(entry)) {
                Some(entry) if entry.hit == Some(true) => {
                    return self.match_click(snapshot, row, id, row.slot);
                }
                Some(entry) if entry.hit.is_none() => return DepositStep::Wait,
                Some(_) => {}
                None => {
                    verdicts.push(MatchVerdict {
                        id,
                        name: name.to_owned(),
                        hit: None,
                    });
                    return self.ask_match(index, row);
                }
            }
        }
        if self.flags.common_junk
            && api::content::matches_common_bank_loot(self.common_casket_id, name, id)
        {
            return self.match_click(snapshot, row, id, row.slot);
        }
        self.advance_to(index + 1)
    }

    fn ask_match(&mut self, index: usize, row: &ItemView) -> DepositStep {
        let mut args = Vec::with_capacity(if self.flags.with_id { 2 } else { 1 });
        args.push(json!(row.def.name.as_deref().unwrap_or_default()));
        if self.flags.with_id {
            args.push(json!(row.def.id));
        }
        self.phase = DepositPhase::Match {
            index,
            asked_slot: Some(row.slot),
        };
        DepositStep::Call {
            hook: self.hook_name,
            args,
            continuation: CallbackContinuation::DepositMatch,
        }
    }

    fn match_click(
        &mut self,
        snapshot: SnapshotView<'_>,
        row: &ItemView,
        id: i32,
        slot: i32,
    ) -> DepositStep {
        let Some(click) = ops::deposit_click(row, DepositRequest::Sweep) else {
            return DepositStep::Done;
        };
        if (click.id, click.slot) != (id, slot) {
            self.phase = DepositPhase::Scan;
            return DepositStep::Continue;
        }
        self.prepare_click(snapshot, click)
    }

    fn prepare_click(
        &mut self,
        snapshot: SnapshotView<'_>,
        click: ops::DepositClick,
    ) -> DepositStep {
        let Some(pack) = snapshot.inventory().map(|observed| observed.value) else {
            return self.restart_scan();
        };
        let before = ops::count_id(pack, click.id);
        if before <= 0 {
            return self.restart_scan();
        }
        let Some(generation) = self.generation else {
            return self.restart_scan();
        };
        self.view_started_at = None;
        DepositStep::Send {
            request: ops::deposit_req(click, generation),
            id: click.id,
            before,
            generation,
        }
    }
}

/// Keeps the ids the keep-list names on the bank side, refreshed for this scan.
fn keep_ids<'a>(matcher: &'a mut DepositMatcher, side: Option<&[ItemView]>) -> &'a [i32] {
    match (matcher, side) {
        (DepositMatcher::All, _) => &[],
        (DepositMatcher::Keep { names, ids }, Some(side)) => {
            ids.clear();
            for id in names.iter().flat_map(|name| ops::ids_named(side, name)) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids.as_slice()
        }
        (DepositMatcher::Keep { ids, .. }, None) => ids.as_slice(),
        (DepositMatcher::Callback { .. }, _) => unreachable!(),
    }
}

/// Whether every pack row that holds items is still offered on the bank side.
fn pack_usable(side: Option<&[ItemView]>, pack: &[ItemView]) -> bool {
    let Some(side) = side else {
        return false;
    };
    pack.iter()
        .filter(|row| row.count > 0)
        .all(|row| ops::pack_has_current_row(side, row.def.id, Some(row.slot)))
}

/// Whether the bank row is still held in the backpack at its slot.
fn row_current(snapshot: SnapshotView<'_>, row: &ItemView) -> bool {
    snapshot.inventory().is_some_and(|observed| {
        row.count > 0 && ops::pack_has_current_row(observed.value, row.def.id, Some(row.slot))
    })
}
