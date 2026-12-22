//! Harold's dice game handler for Death Plateau (`custom: "death_harold_dice"`).
//!
//! Talks to Harold (`death_guard_equiproom`), enters bet `101` when the count
//! prompt opens, rolls on `death_dice` (`6675`, button `8421`), clicks
//! continue (`8423`), and loops until `death_iou` is obtained.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::exec_interact::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{chat_is_open, find_npc};
use super::schema::{resolve_item_id, tile_from_array};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

const DICE_MODAL_ROOT: i32 = 6675;
const DICE_ROLL_BTN: i32 = 8421;
const DICE_CONTINUE_BTN: i32 = 8423;
const DICE_STATUS_TEXT: i32 = 8426;

#[derive(Deserialize)]
struct DeathDiceArgs {
    #[serde(default = "default_harold_id")]
    npc_id: i32,
    #[serde(default = "default_harold_tile")]
    tile: [i32; 3],
    #[serde(default = "default_bet")]
    bet: i32,
}

const fn default_harold_id() -> i32 {
    1078
}

const fn default_harold_tile() -> [i32; 3] {
    [2906, 3539, 1]
}

const fn default_bet() -> i32 {
    101
}

pub struct DeathDiceExec {
    npc_id: i32,
    iou_id: i32,
    tile: WorldTile,
    bet: i32,
    approach: ApproachState,
    dialogue: Option<DialogueDrive>,
    emit: PendingEmit,
    bet_sent_tick: Option<u64>,
    last_roll_tick: Option<u64>,
    last_cont_tick: Option<u64>,
}

impl DeathDiceExec {
    pub fn from_args(
        args: &serde_json::Value,
        selected: &SelectedGameData,
    ) -> Result<Self, ActionError> {
        let parsed: DeathDiceArgs = serde_json::from_value(args.clone()).map_err(|err| {
            ActionError::Blocked(Arc::from(format!("death_harold_dice invalid args: {err}")))
        })?;
        let iou_id = resolve_item_id(selected, "death_iou")
            .ok_or_else(|| ActionError::Blocked("death_iou item missing from data".into()))?;
        Ok(Self {
            npc_id: parsed.npc_id,
            iou_id,
            tile: tile_from_array(parsed.tile),
            bet: parsed.bet.max(101),
            approach: ApproachState::default(),
            dialogue: None,
            emit: PendingEmit::new(),
            bet_sent_tick: None,
            last_roll_tick: None,
            last_cont_tick: None,
        })
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &SelectedGameData,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let snapshot = tick.cx.snapshot();
        if snapshot.stock().carried(self.iou_id).unwrap_or(0) > 0 {
            return Ok(StepPoll::Done);
        }
        if snapshot.count_dialog_open().is_some_and(|o| o.value) {
            self.dialogue = None;
            let now = tick.cx.evidence().tick;
            if self.emit.send(
                tick.actions,
                &mut tick.cx,
                InteractReq::AnswerCount { value: self.bet },
            ) {
                self.bet_sent_tick = Some(now);
            }
            Ok(idle())
        } else if dice_modal_open(&snapshot) {
            self.bet_sent_tick = None;
            Ok(self.poll_dice_modal(tick, &snapshot))
        } else if self.dialogue.is_some() || chat_is_open(&snapshot) {
            self.bet_sent_tick = None;
            Ok(self.poll_dialogue(tick))
        } else if self
            .bet_sent_tick
            .is_some_and(|sent| tick.cx.evidence().tick.saturating_sub(sent) < 12)
        {
            Ok(idle())
        } else {
            self.approach_and_talk(tick, selected, walk_opts)
        }
    }

    fn poll_dice_modal(
        &mut self,
        tick: &mut NativeTick<'_>,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        let now = tick.cx.evidence().tick;
        let status = widget_text(snapshot, DICE_STATUS_TEXT).unwrap_or_default();
        let lower = status.to_ascii_lowercase();
        if lower.contains("your roll") {
            if self
                .last_roll_tick
                .is_none_or(|t| now.saturating_sub(t) >= 4)
                && self.emit.send(
                    tick.actions,
                    &mut tick.cx,
                    InteractReq::IfButton {
                        component_id: DICE_ROLL_BTN,
                    },
                )
            {
                self.last_roll_tick = Some(now);
            }
            return idle();
        }
        if (lower.contains("win") || lower.contains("lose"))
            && self
                .last_cont_tick
                .is_none_or(|t| now.saturating_sub(t) >= 4)
            && self.emit.send(
                tick.actions,
                &mut tick.cx,
                InteractReq::ContinueDialog {
                    component_id: Some(DICE_CONTINUE_BTN),
                },
            )
        {
            self.last_cont_tick = Some(now);
        }
        idle()
    }

    fn poll_dialogue(&mut self, tick: &mut NativeTick<'_>) -> StepPoll {
        let drive = self.dialogue.get_or_insert_with(|| {
            DialogueDrive::new(vec![
                "Would you like to gamble?".to_owned(),
                "Yes".to_owned(),
            ])
        });
        match drive.poll(tick.actions, &mut tick.cx) {
            DialoguePoll::Working => idle(),
            DialoguePoll::Done | DialoguePoll::TimedOut => {
                self.dialogue = None;
                idle()
            }
        }
    }

    fn approach_and_talk(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &SelectedGameData,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let goal = ApproachGoal {
            tile: Some(self.tile),
            radius: 3,
            require_reach: true,
            loc_id: None,
        };
        if !poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )? {
            return Ok(idle());
        }
        let req = {
            let snapshot = tick.cx.snapshot();
            let Some(npc) = find_npc(
                &snapshot,
                Some(selected),
                "Harold",
                Some(self.npc_id),
                Some(self.tile),
            ) else {
                return Ok(idle());
            };
            InteractReq::Npc {
                index: Some(npc.index as i32),
                name: npc.name.clone().unwrap_or_else(|| "Harold".to_owned()),
                action: "Talk-to".to_owned(),
            }
        };
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.dialogue = Some(DialogueDrive::new(vec![
                "Would you like to gamble?".to_owned(),
                "Yes".to_owned(),
            ]));
        }
        Ok(idle())
    }
}

fn dice_modal_open(snapshot: &SnapshotView<'_>) -> bool {
    snapshot
        .main_modal()
        .is_some_and(|m| m.value.root == DICE_MODAL_ROOT)
}

fn widget_text(snapshot: &SnapshotView<'_>, component_id: i32) -> Option<String> {
    let widgets = snapshot.widgets()?;
    widgets
        .value
        .iter()
        .find(|w| w.component_id == component_id)
        .and_then(|w| w.text.clone())
}
