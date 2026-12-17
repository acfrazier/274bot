//! The minimenu's rows for a target and what each row, click or key sends:
//! Examine and the camera rows run at once; a game action asks first when
//! the bot is only watched, or when it runs a script whose interruption was
//! not agreed to.

use crate::app::TerminalAction;
use api::snapshot::WorldTile;
use frontend_core::OpRef;
use nav_planner::tile::Tile;
use ratatui::layout::Rect;

use crate::overlay::{ConfirmKind, ContextItem, ContextMenu, Modal};
use crate::text::TextLines;
use crate::vector::scene::book::Entry;
use crate::vector::scene::{Reticle, Target};

use super::interact::Control;
use super::types::{AppAction, TuiApp};

/// What a game action does once it is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActKind {
    /// A menu slot of an entity, resolved on the slot's own thread.
    Op { target: OpRef, operation: u8 },
    /// The client's scene walk to the nearest reachable tile.
    Walk(WorldTile),
    /// A route armed through the nav planner, with its permissions.
    Routed(WorldTile),
    /// One tile, relative to the camera.
    Step(WorldTile),
}

/// An action that reaches the game, with the words the prompt names it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameAct {
    pub kind: ActKind,
    pub label: String,
}

/// What a minimenu row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneAct {
    Game(GameAct),
    Examine(Target),
    Follow(OpRef),
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneRow {
    pub label: String,
    pub act: SceneAct,
}

impl TuiApp {
    pub(super) fn entry_of(&self, target: Target) -> Option<&Entry> {
        match target {
            Target::Entity(entity) => self.scene.input.book.entry(entity),
            Target::Tile(_) => None,
        }
    }

    pub(super) fn target_tile(&self, target: Target) -> Option<WorldTile> {
        match target {
            Target::Tile(tile) => Some(tile),
            Target::Entity(_) => self.entry_of(target).map(|entry| entry.tile),
        }
    }

    /// The tiles between the bot and `tile`, as the client counts distance.
    pub(super) fn tiles_away(&self, tile: WorldTile) -> Option<i32> {
        let here = self.here?;
        Some((tile.x - here.x).abs().max((tile.z - here.z).abs()))
    }

    /// The minimenu's rows for `target`: its own actions, then Examine,
    /// Walk here, WalkTo (routed), Follow with camera and Cancel.
    pub fn menu_rows(&self, target: Target) -> Vec<SceneRow> {
        let mut rows = Vec::new();
        let cancel = SceneRow {
            label: "Cancel".to_owned(),
            act: SceneAct::Cancel,
        };
        let walks = |tile: WorldTile| {
            [
                game_row("Walk here", ActKind::Walk(tile)),
                game_row("WalkTo (routed)", ActKind::Routed(tile)),
            ]
        };
        match target {
            Target::Tile(tile) => {
                rows.extend(walks(tile));
            }
            Target::Entity(entity) => {
                let Some(entry) = self.scene.input.book.entry(entity) else {
                    return vec![cancel];
                };
                for (operation, action) in &entry.ops {
                    let label = format!("{action} {}", entry.name);
                    rows.push(game_row(
                        &label,
                        ActKind::Op {
                            target: entity,
                            operation: *operation,
                        },
                    ));
                }
                rows.push(SceneRow {
                    label: format!("Examine {}", entry.name),
                    act: SceneAct::Examine(target),
                });
                rows.extend(walks(entry.tile));
                rows.push(SceneRow {
                    label: "Follow with camera".to_owned(),
                    act: SceneAct::Follow(entity),
                });
            }
        }
        rows.push(cancel);
        rows
    }

    /// The hover's first row as the client words it: `Talk-to Hans / 2 more
    /// options`.
    pub fn hover_line(&self) -> String {
        self.interact
            .hover
            .map_or_else(String::new, |target| self.target_line(target))
    }

    /// `target`'s first row as the client words it, with how many more
    /// options its menu has.
    pub fn target_line(&self, target: Target) -> String {
        let rows = self.menu_rows(target);
        let more = rows.len().saturating_sub(1);
        let first = rows.first().map_or("", |row| row.label.as_str());
        match more {
            0 => first.to_owned(),
            1 => format!("{first} / 1 more option"),
            more => format!("{first} / {more} more options"),
        }
    }

    /// The Bot tab's target block: the target, where it is and the view's
    /// mode. Empty while no viewport is shown for the BOT.
    pub fn target_lines(&self) -> Vec<String> {
        let mut lines = TextLines::default();
        self.write_target_lines(&mut lines);
        lines.iter().map(|(line, _)| line.to_owned()).collect()
    }

    /// [`Self::target_lines`], appended to `out`.
    pub(crate) fn write_target_lines(&self, out: &mut TextLines) {
        if !self.scene_pointable() {
            return;
        }
        let mode = match self.interact.mode {
            Control::Watch => "view: WATCH (g takes control)",
            Control::Control => "view: CONTROL (g gives it back)",
        };
        let pointed = self.interact.hover.map(|target| (target, "pointed"));
        let selected = self.interact.selected.map(|target| (target, "selected"));
        let Some((target, source)) = pointed.or(selected) else {
            out.line(format_args!("target: -"));
            out.line(format_args!("{mode}"));
            return;
        };
        let name = self.target_name(target);
        out.line(format_args!("target: {name} ({source})"));
        match self.target_tile(target) {
            Some(tile) => match self.tiles_away(tile) {
                Some(away) => out.line(format_args!(
                    "  at {},{},{} · {away} tiles away",
                    tile.x, tile.z, tile.level
                )),
                None => out.line(format_args!("  at {},{},{}", tile.x, tile.z, tile.level)),
            },
            None => out.line(format_args!("")),
        }
        out.line(format_args!("{mode}"));
    }

    fn target_name(&self, target: Target) -> &str {
        match (target, self.entry_of(target)) {
            (_, Some(entry)) => &entry.name,
            (Target::Tile(_), None) => "ground",
            (Target::Entity(_), None) => "?",
        }
    }

    pub(super) fn open_minimenu(&mut self, target: Target, at: Option<(u16, u16)>) {
        let rows = self.menu_rows(target);
        let title = match target {
            Target::Tile(tile) => format!("{},{}", tile.x, tile.z),
            Target::Entity(_) => self
                .entry_of(target)
                .map_or_else(|| "Target".to_owned(), |entry| entry.name.clone()),
        };
        let at = at.unwrap_or_else(|| self.menu_anchor(target));
        self.open_modal(Modal::Context(ContextMenu {
            title,
            items: rows.into_iter().map(ContextItem::Scene).collect(),
            cursor: 0,
            at,
        }));
    }

    /// Where a keyboard-opened minimenu goes: at the target's mark, else the
    /// scope's corner.
    fn menu_anchor(&self, target: Target) -> (u16, u16) {
        let area: Rect = self.scene.area;
        let (col, row) = match self.scene.reticle(target) {
            Some(Reticle::Frame(rect)) => (rect.col, rect.row + rect.rows),
            Some(Reticle::Mark(col, row)) => (col, row + 1),
            None => (1, 1),
        };
        (
            area.x
                .saturating_add(col.clamp(0, i32::from(area.width)) as u16),
            area.y
                .saturating_add(row.clamp(0, i32::from(area.height)) as u16),
        )
    }

    /// CONTROL's click and Enter: the first row of the target's menu.
    pub(super) fn first_action(&mut self, target: Target) -> AppAction {
        match self.menu_rows(target).into_iter().next() {
            Some(row) => self.run_scene_act(row.act),
            None => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// Run what a minimenu row, a click or a key chose.
    pub(crate) fn run_scene_act(&mut self, act: SceneAct) -> AppAction {
        match act {
            SceneAct::Cancel => AppAction::Terminal(TerminalAction::None),
            SceneAct::Game(act) => self.run_game(act),
            SceneAct::Follow(target) => {
                self.scene.follow(Some(target));
                AppAction::Terminal(TerminalAction::None)
            }
            SceneAct::Examine(target) => {
                self.error = Some(self.examine_text(target));
                AppAction::Terminal(TerminalAction::None)
            }
        }
    }

    fn examine_text(&self, target: Target) -> String {
        let Some(entry) = self.entry_of(target) else {
            return "Nothing to examine".to_owned();
        };
        let mut text = format!("Examine {}", entry.name);
        if let Some(note) = entry.note.as_deref().filter(|note| !note.is_empty()) {
            text.push_str(": ");
            text.push_str(note);
        }
        text.push_str(&format!(
            " · at {},{},{}",
            entry.tile.x, entry.tile.z, entry.tile.level
        ));
        if let Some(away) = self.tiles_away(entry.tile) {
            text.push_str(&format!(" · {away} tiles away"));
        }
        text
    }

    /// An action that reaches the game: asks first when the bot is only
    /// watched, or when it runs a script whose interruption was not agreed.
    pub(crate) fn run_game(&mut self, act: GameAct) -> AppAction {
        let watch = self.interact.mode == Control::Watch;
        let script =
            (self.script_active() && !self.interact.script_ok).then(|| self.interruption_note());
        if !watch && script.is_none() {
            return self.send_game(&act);
        }
        self.confirm(ConfirmKind::TakeControl { act, watch, script });
        AppAction::Terminal(TerminalAction::None)
    }

    fn interruption_note(&self) -> String {
        let who = self.focused_name().unwrap_or_default();
        let run = self
            .focused_detail()
            .and_then(|detail| detail.card())
            .map_or_else(|| "a script".to_owned(), |card| format!("script {card}"));
        if self.pause_script_on_manual_walk_abort {
            format!("BOT {who} is running {run}: acting by hand cancels the script's walk and pauses the script.")
        } else {
            format!("BOT {who} is running {run}: acting by hand leaves the script running.")
        }
    }

    /// The prompt was agreed to: the bot is now under CONTROL, and the
    /// script's interruption is accepted for this run.
    pub(crate) fn take_control_and_send(&mut self, act: &GameAct) -> AppAction {
        self.sync_interaction();
        self.interact.mode = Control::Control;
        self.interact.script_ok = self.script_active();
        self.send_game(act)
    }

    fn send_game(&mut self, act: &GameAct) -> AppAction {
        match act.kind {
            ActKind::Op { target, operation } => {
                AppAction::Map(crate::app::MapAction::Op(target, operation))
            }
            ActKind::Walk(tile) => {
                AppAction::Map(crate::app::MapAction::WalkNearest(tile_of(tile)))
            }
            ActKind::Step(tile) => AppAction::Map(crate::app::MapAction::WalkTile(tile_of(tile))),
            ActKind::Routed(tile) => {
                self.map_model.clear_selection();
                AppAction::Map(crate::app::MapAction::ArmWalk(tile_of(tile)))
            }
        }
    }
}

fn game_row(label: &str, kind: ActKind) -> SceneRow {
    SceneRow {
        label: label.to_owned(),
        act: SceneAct::Game(GameAct {
            kind,
            label: label.to_owned(),
        }),
    }
}

fn tile_of(tile: WorldTile) -> Tile {
    Tile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}
