use super::*;
use crate::gatherer::area::WorkArea;
use crate::gatherer::settings::Skill;
use crate::gatherer::status;
use crate::gatherer::status::StatusData;
use crate::gatherer::RecoveryState;
use crate::native::{NativePhase, NativeTick};
use api::gather_methods::known_rows;
use api::snapshot::ItemView;
use std::sync::Arc;

/// The item count the status line reports for one id; -1 while unobserved.
fn item_count(inventory: Option<&[ItemView]>, id: i32) -> i64 {
    let Some(rows) = inventory else {
        return -1;
    };
    rows.iter()
        .filter(|row| row.def.id == id)
        .map(|row| i64::from(row.count))
        .sum::<i64>()
}

impl Gatherer {
    pub(super) fn phase(&self) -> (&'static str, NativePhase) {
        self.blocking_phase()
            .or_else(|| self.trip_phase())
            .unwrap_or_else(|| self.active_phase())
    }

    /// Phases that hold the frame regardless of the owner.
    fn blocking_phase(&self) -> Option<(&'static str, NativePhase)> {
        self.failure
            .is_some()
            .then_some(("blocked", NativePhase::Blocked))
            .or_else(|| self.paused.then_some(("paused", NativePhase::Waiting)))
            .or_else(|| {
                self.survival
                    .parked()
                    .is_some()
                    .then_some(("parked", NativePhase::Waiting))
            })
            .or_else(|| {
                self.scratch
                    .parked
                    .is_some()
                    .then_some(("blocked", NativePhase::Blocked))
            })
            .or_else(|| {
                matches!(self.retained.recovery, RecoveryState::Pending { .. })
                    .then_some(("recovering", NativePhase::Working))
            })
    }

    /// A trip in progress, except while its own walk is on the way.
    fn trip_phase(&self) -> Option<(&'static str, NativePhase)> {
        if self.trip == TripStep::Idle
            || matches!(self.active, Active::Walk(_) | Active::EscapeWalk(_))
        {
            return None;
        }
        if self.wait_until.is_some() {
            Some(("waiting", NativePhase::Waiting))
        } else {
            Some(("banking", NativePhase::Working))
        }
    }

    fn active_phase(&self) -> (&'static str, NativePhase) {
        match self.active {
            Active::None => self.idle_phase(),
            Active::Gather(_) => ("gathering", NativePhase::Working),
            Active::Drop(_) => ("dropping", NativePhase::Working),
            Active::Walk(_) | Active::EscapeWalk(_) if self.surveying_walk() => {
                ("surveying", NativePhase::Waiting)
            }
            Active::Walk(_) | Active::EscapeWalk(_) => ("walking", NativePhase::Working),
            Active::Tend(_) => ("tending", NativePhase::Working),
            Active::Acquire(_) | Active::ParkClose(_) => ("banking", NativePhase::Working),
        }
    }

    fn idle_phase(&self) -> (&'static str, NativePhase) {
        if self.wait_until.is_some() {
            ("waiting", NativePhase::Waiting)
        } else if self.settings().skill_kind() == Skill::Fishing {
            ("surveying", NativePhase::Waiting)
        } else {
            ("gathering", NativePhase::Working)
        }
    }

    /// A fishing walk to a spot not yet observed is a survey, not a walk.
    fn surveying_walk(&self) -> bool {
        self.settings().skill_kind() == Skill::Fishing
            && self
                .target
                .as_ref()
                .is_some_and(|target| target.npc_index < 0)
    }

    fn status_data(&self, inventory: Option<&[ItemView]>) -> StatusData {
        let (phase, _) = self.phase();
        let inventory = if self.retained.recovery == (RecoveryState::Pending { step: 1 }) {
            None
        } else {
            inventory
        };
        StatusData {
            skill: self.settings().skill_kind().name(),
            method: Arc::clone(&self.method),
            survival: self.survival.report(),
            phase,
            area: Arc::<str>::from(self.area_label()),
            target: self.status_target(),
            tool: self.status_tool(),
            bait: self.status_bait(inventory),
            food: self
                .prepared
                .supply
                .food
                .as_ref()
                .map_or(0, |food| item_count(inventory, food.id)),
            coins: item_count(inventory, api::domain::COINS_ITEM_ID),
            yielded: self.yielded,
            dropped: self.dropped,
            deposited: self.retained.deposited,
            trips: u32::from(self.trips),
            xp: self.xp,
            xp_per_hour: None,
            bank: self.status_bank(),
            bank_seen: None,
            block_reason: self
                .scratch
                .parked
                .as_ref()
                .map_or_else(status::empty_block_reason, |park| {
                    Arc::clone(&park.block.message)
                }),
            last_progress: self.last_gameplay_tick,
            deaths: self.retained.deaths,
            recoveries: self.retained.recoveries,
            recovery_step: match self.retained.recovery {
                RecoveryState::Idle => 0,
                RecoveryState::Pending { step } => step,
                RecoveryState::Proving => 6,
            },
            absent: self.absent,
            zone_gated: self.zone_gated,
            excluded_targets: Arc::clone(&self.prepared.excluded_targets),
            last_event: Arc::clone(&self.last_event),
            tick_method: self.tick_method_status(),
            tick_cycle: self.tick_policy.last_cycle_ticks().map_or(-1, i64::from),
            tick_stats: self.tick_policy.stats(),
        }
    }

    fn status_bait(&self, inventory: Option<&[ItemView]>) -> i64 {
        self.prepared
            .methods
            .iter()
            .flat_map(|&index| known_rows(&self.prepared.catalog.methods()[index].consumes))
            .next()
            .map_or(0, |item| item_count(inventory, item.item))
    }

    fn status_target(&self) -> Arc<str> {
        self.target.as_ref().map_or_else(
            || Arc::from("—"),
            |target| {
                if self.trip == TripStep::Return
                    || self.retained.recovery == (RecoveryState::Pending { step: 5 })
                {
                    Arc::from(format!(
                        "{}; observation stand:{},{},{}",
                        target.alias, target.tile.x, target.tile.z, target.tile.level,
                    ))
                } else {
                    Arc::clone(&target.alias)
                }
            },
        )
    }

    fn status_tool(&self) -> Arc<str> {
        if self.tool.id < 0 {
            return Arc::from("—");
        }
        Arc::from(format!(
            "{}{}",
            self.tool.id,
            if self.tool.worn { " (worn)" } else { "" }
        ))
    }

    fn status_bank(&self) -> Arc<str> {
        if self.bank_label.as_ref() == "—" {
            return Arc::clone(&self.bank_label);
        }
        let stage = match &self.active {
            Active::Acquire(run) | Active::ParkClose(run) => run.progress().2,
            _ => match self.trip {
                TripStep::Idle => "Idle",
                TripStep::Deposit => "Deposit",
                TripStep::Supply { .. } => "Supply",
                TripStep::Validate => "Validate",
                TripStep::Return => "Return",
            },
        };
        Arc::from(format!("{}; {stage}", self.bank_label))
    }

    pub(super) fn area_label(&self) -> String {
        let mut label = self
            .area
            .map_or_else(|| "unresolved".to_owned(), WorkArea::label);
        if self.settings().location.eq_ignore_ascii_case("auto") {
            use std::fmt::Write;
            let tried = self
                .tried_groups
                .iter()
                .filter(|entry| u64::from(entry.until) > self.fence.tick)
                .count();
            let _ = write!(
                label,
                "; searched: {}; tried: {tried}; limit: 128",
                self.widen.searched
            );
        }
        if let Some(until) = self.wait_until {
            use std::fmt::Write;
            let _ = write!(label, "; wait_until: {until}");
        }
        label
    }

    pub(super) fn publish(&mut self, tick: &mut NativeTick<'_>) {
        self.refresh_tick_status();
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.refresh_park_bank_provenance(tick);
        let (_, native_phase) = self.phase();
        let mut data = self.status_data(tick.cx.snapshot().inventory().map(|rows| rows.value));
        data.bank_seen = crate::acquire::plan::Counts::bank_seen(&tick.cx.snapshot().stock());
        status::publish(
            tick.output,
            status::StatusFrame {
                run: self.run,
                revision: self.config.revision(),
                pending_revision: self.pending.as_ref().map(|config| config.revision()),
                phase: native_phase,
                failure: self.failure.clone(),
            },
            &data,
        );
        if self.last_paint_tick == 0
            || tick.cx.active_now().as_secs() >= self.last_paint_tick.saturating_add(2)
        {
            self.last_paint_tick = tick.cx.active_now().as_secs();
            tick.output.paint(status::paint(&data));
        }
    }
}
