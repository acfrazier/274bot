//! The replayed server delays of the last survival click, and the stale-HP
//! judgement of the bite it sent.

use crate::combat::frame::Frame;
use crate::combat::schedule::{InputEffect, OpKind, Schedule};
use crate::combat::tables::CombatTables;
use crate::gatherer::oneop::OneOpKind;
use crate::native::ActionContext;
use crate::survival::eat;

use super::{
    clamp_hp, hitpoints, low_ticks, ClickKind, SentClick, Stage, SurvivalStep, CLICK_REPLAY_TICKS,
};

impl SurvivalStep {
    /// The server delays of the last survival click, replayed at its anchored
    /// frame tick. The runner's own `OneOp` waits for the click's effect, so
    /// the replayed operation is settled at once and only its delays remain.
    /// The second value is true when a click was replayed.
    pub(super) fn schedule(
        &mut self,
        tick: u16,
        observed: u16,
        tables: &CombatTables,
    ) -> (Schedule, bool) {
        let mut schedule = Schedule::default();
        let Some(sent) = self.sent else {
            return (schedule, false);
        };
        let in_window = u64::from(observed.wrapping_sub(sent.observed)) <= CLICK_REPLAY_TICKS
            && u64::from(tick.wrapping_sub(sent.frame_tick)) <= CLICK_REPLAY_TICKS;
        if !in_window {
            self.sent = None;
            return (schedule, false);
        }
        match sent.kind {
            ClickKind::Drink => schedule.admitted(
                OpKind::Drink,
                sent.frame_tick,
                0,
                false,
                InputEffect::Standard,
            ),
            ClickKind::Fruit => schedule.admitted(
                OpKind::Drink,
                sent.frame_tick,
                0,
                false,
                InputEffect::CureFruit,
            ),
            ClickKind::Food => {
                let Some(food) = tables.food(i32::from(sent.item_id)) else {
                    self.sent = None;
                    return (schedule, false);
                };
                schedule.admitted(
                    OpKind::Eat,
                    sent.frame_tick,
                    0,
                    false,
                    InputEffect::Food(food),
                );
            }
        }
        schedule.settle(OpKind::Drink);
        schedule.settle(OpKind::Eat);
        (schedule, true)
    }

    /// Record a drink, Strange fruit or bite the runner has just sent, so the
    /// next decisions wait for the delays the engine applies to it: the
    /// drink's 3-tick lock (`combat/schedule.rs` `OpKind::Drink`) and a
    /// food's next-food clock (`consume.rs2:122-127`). Until the op settles,
    /// the delays count from the send frame: the engine runs the click in the
    /// next server tick at the earliest. Other operations (closing a page)
    /// leave the clocks unchanged and end the wait for the last click's
    /// effect, because the runner's op is now the other operation.
    pub fn record_sent(&mut self, kind: OneOpKind, cx: &ActionContext<'_>) {
        let (kind, item_id) = match kind {
            OneOpKind::Drink { item_id, .. } => (ClickKind::Drink, item_id),
            OneOpKind::CureFruit { item_id, .. } => (ClickKind::Fruit, item_id),
            OneOpKind::Eat { item_id, .. } => (ClickKind::Food, item_id),
            OneOpKind::Wear { .. }
            | OneOpKind::CloseModal
            | OneOpKind::CloseChat { .. }
            | OneOpKind::ContinueDialog => {
                if let Some(sent) = &mut self.sent {
                    if matches!(sent.stage, Stage::Awaiting { .. }) {
                        sent.stage = Stage::Ended;
                    }
                }
                return;
            }
        };
        let (Some(frame), Ok(item_id)) = (Frame::borrow(cx.snapshot()), u16::try_from(item_id))
        else {
            return;
        };
        let (hp, hp_max) = hitpoints(&frame);
        // A bite that is still unjudged when another click replaces it ends
        // here, so every bite logs once.
        self.close_bite(
            hp,
            hp_max,
            crate::combat::guard::shared_tables_ref_for(cx.revision()),
        );
        let bite = kind == ClickKind::Food;
        self.sent = Some(SentClick {
            kind,
            // A bite without a known Hitpoints reading has nothing to watch.
            stage: Stage::Awaiting {
                watched: bite && hp.is_some(),
            },
            item_id,
            frame_tick: frame.tick,
            observed: low_ticks(cx.evidence().tick),
            hp_before: clamp_hp(hp.unwrap_or(0)),
            basis: if bite {
                self.bite_basis
            } else {
                eat::Basis::default()
            },
        });
    }

    /// The stale-HP rule. After a bite ran (its count drop was seen), its heal
    /// must show in Hitpoints before the next bite: Hitpoints rising is the
    /// heal, Hitpoints falling is a hit that lands first (a reason to eat, not
    /// to wait), and the food's own delay bounds the wait
    /// ([`eat::heal_wait_ticks`]). The judgement logs the bite's one line.
    /// Returns true while the heal is unseen and the bound is open.
    pub(super) fn heal_pending(
        &mut self,
        hp: Option<i32>,
        hp_max: i32,
        tables: &CombatTables,
        observed: u16,
    ) -> bool {
        let (Some(sent), Some(hp)) = (self.sent.as_mut(), hp) else {
            return false;
        };
        if sent.kind != ClickKind::Food || sent.stage != Stage::Landed {
            return false;
        }
        let Some(food) = tables.food(i32::from(sent.item_id)) else {
            sent.stage = Stage::Judged;
            return false;
        };
        // `sent.observed` is the frame before the server tick that ran the
        // bite (`record_settled`), so the bite ran one tick after it.
        let bite_ticks = observed.wrapping_sub(sent.observed).saturating_sub(1);
        let outcome = match eat::heal(i16::from(sent.hp_before), hp, bite_ticks, food) {
            eat::Heal::Pending => return true,
            eat::Heal::Rose => eat::Outcome::Healed,
            eat::Heal::Fell => eat::Outcome::Fell,
            eat::Heal::Unseen => eat::Outcome::NoHeal,
        };
        sent.stage = Stage::Judged;
        sent.bite(food, outcome, hp, hp_max).log();
        false
    }

    /// End the last bite if it is still being watched: a bite that ran and
    /// showed no heal logs `no-heal-seen`, one whose op never settled logs
    /// `not-run`.
    pub(super) fn close_bite(
        &mut self,
        hp: Option<i32>,
        hp_max: i32,
        tables: Option<&CombatTables>,
    ) {
        let Some(sent) = self.sent.as_mut() else {
            return;
        };
        let outcome = match sent.stage {
            Stage::Landed => eat::Outcome::NoHeal,
            Stage::Awaiting { watched: true } => eat::Outcome::NotRun,
            _ => return,
        };
        sent.stage = Stage::Judged;
        let Some(food) = tables.and_then(|tables| tables.food(i32::from(sent.item_id))) else {
            return;
        };
        sent.bite(
            food,
            outcome,
            hp.unwrap_or(i32::from(sent.hp_before)),
            hp_max,
        )
        .log();
    }

    /// The runner's op for the last survival click has ended. `applied` is
    /// true when it settled on the content's own signal: the dose, fruit or
    /// food count drop. The consume script makes that change in the server
    /// tick that runs the click (`consume.rs2:122-127` sets `%eat_delay`
    /// there; `consume_effects.rs2:113-126` deletes the dose and calls
    /// `p_delay(1)` there). A Hitpoints rise is never that signal: natural
    /// regeneration also raises Hitpoints (`stat.rs2:58-60`), so `OneOp`
    /// settles a bite on the count drop alone. The first frame that shows
    /// the signal is the update of that server tick, and a click sent after
    /// frame `F` runs in tick `F + 1` at the earliest. So the click's delays
    /// are replayed as if it was sent after the frame before the signal: a
    /// drink run in tick `E` delays the player until `E + 2`
    /// (`PlayerOps.ts:376-379`), and the
    /// engine drops a held click run in `E + 1` or `E + 2`
    /// (`OpHeldHandler.ts:16-19`), so the first click it runs is sent after
    /// frame `E + 2`, which is the replayed lock's end. A signal that arrives
    /// late moves every clock with it. A click whose op ended without the
    /// signal keeps the send-frame clocks.
    pub fn record_settled(&mut self, applied: bool, cx: &ActionContext<'_>) {
        let Some(sent) = self
            .sent
            .as_mut()
            .filter(|sent| matches!(sent.stage, Stage::Awaiting { .. }))
        else {
            return;
        };
        let watched = sent.stage == Stage::Awaiting { watched: true };
        sent.stage = Stage::Ended;
        let Some(frame) = Frame::borrow(cx.snapshot()) else {
            return;
        };
        let (hp, hp_max) = hitpoints(&frame);
        let observed = low_ticks(cx.evidence().tick);
        let tables = crate::combat::guard::shared_tables_ref_for(cx.revision());
        if !applied {
            // A bite whose op ended without the count drop did not run.
            if watched {
                sent.stage = Stage::Judged;
                if let Some(food) = tables.and_then(|tables| tables.food(i32::from(sent.item_id))) {
                    sent.bite(food, eat::Outcome::NotRun, hp.unwrap_or(0), hp_max)
                        .log();
                }
            }
            return;
        }
        if watched {
            sent.stage = Stage::Landed;
        }
        sent.frame_tick = frame.tick.wrapping_sub(1);
        sent.observed = observed.wrapping_sub(1);
        // The frame that shows the count drop usually shows the heal too.
        if let Some(tables) = tables {
            self.heal_pending(hp, hp_max, tables, observed);
        }
    }
}
