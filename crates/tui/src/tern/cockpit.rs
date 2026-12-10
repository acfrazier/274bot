//! The cockpit's facts: everything the view shows, copied out of the app
//! once a frame into plain data. The view builder is a function of this
//! alone, so a tree can be built and checked without a session.

use frontend_core::views::{run_state_label, FleetRow};
use frontend_core::{state_label, OpRef, Phase, ThemePreset};

use super::svg_inventory::Slot;
use super::viewport::{Chip, Viewport};
use crate::app::{Control, TuiApp};
use crate::layout::Screen;
use crate::overlay::{ContextMenu, Modal};
use crate::script_shape::{card_selection, kind_badge};
use crate::vector::scene::Target;

/// Lines the log and chat panes keep.
const TAIL: usize = 200;

/// How a status reads: the tone of its dot or badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Good,
    Busy,
    Bad,
    Quiet,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FleetEntry {
    pub name: String,
    pub loaded: bool,
    pub state: String,
    pub look: Look,
    /// The bot's hitpoints as a share, known for the selected bot.
    pub hp: Option<f64>,
    pub script: String,
    pub world: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatLine {
    pub label: &'static str,
    pub value: String,
    pub sub: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetCard {
    /// The entity the primary action belongs to; none for a ground tile.
    pub op: Option<OpRef>,
    pub name: String,
    pub place: String,
    pub primary: String,
    pub more: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptEntry {
    pub index: usize,
    pub name: String,
    pub category: String,
    pub kind: &'static str,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapFacts {
    pub tile: Option<String>,
    pub region: Option<String>,
    pub destination: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub key: u64,
    pub text: String,
    pub severity: u8,
}

/// An open overlay of the app: a confirmation (with its buttons) or any
/// other, shown as its title, its lines and its keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModalStrip {
    pub title: String,
    pub lines: Vec<String>,
    pub hints: String,
    pub confirm: Option<(String, String)>,
}

/// What the centre pane holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Centre {
    Scope,
    Waiting(String),
    Simple,
    Off,
}

pub struct Cockpit {
    pub theme: ThemePreset,
    pub simple: bool,
    pub xray: bool,
    pub control: bool,
    pub bot: Option<String>,
    pub status: (String, Look),
    pub fleet: Vec<FleetEntry>,
    pub tab: Screen,
    pub centre: Centre,
    pub chips: Vec<Chip>,
    pub hud: String,
    pub stats: Vec<StatLine>,
    pub target: Option<TargetCard>,
    pub inventory: Vec<(Slot, Option<String>)>,
    pub skills: Vec<(String, i32)>,
    pub scripts: Vec<ScriptEntry>,
    pub script_state: String,
    pub map: MapFacts,
    pub chat: Vec<(i32, String)>,
    pub log: Vec<LogLine>,
    pub config: Vec<(&'static str, String)>,
    pub modal: Option<ModalStrip>,
    pub message: Option<String>,
}

fn look_of(row: &FleetRow) -> Look {
    match row.phase() {
        _ if !row.loaded() => Look::Quiet,
        Phase::Ready => Look::Good,
        Phase::LoginError => Look::Bad,
        Phase::Offline | Phase::LoggedOut => Look::Quiet,
        _ => Look::Busy,
    }
}

fn hp_share(app: &TuiApp) -> Option<f64> {
    let (now, max) = app.scene.input.vitals.hitpoints?;
    (max > 0).then(|| f64::from(now.clamp(0, max)) / f64::from(max))
}

fn world_label(row: &FleetRow) -> String {
    match (row.loaded(), row.world()) {
        (false, _) => "-".to_owned(),
        (true, Some(world)) => format!("w{world}"),
        (true, None) => "local".to_owned(),
    }
}

fn entry(app: &TuiApp, row: &FleetRow, bot: Option<&str>) -> FleetEntry {
    let selected = bot == Some(row.name());
    FleetEntry {
        name: row.name().to_owned(),
        loaded: row.loaded(),
        state: state_label(Some(row)).to_owned(),
        look: look_of(row),
        hp: if selected { hp_share(app) } else { None },
        script: if row.loaded() {
            run_state_label(row.script()).to_owned()
        } else {
            "-".to_owned()
        },
        world: world_label(row),
        selected,
    }
}

fn fleet(app: &TuiApp) -> Vec<FleetEntry> {
    let bot = app.focused_name();
    app.fleet_model
        .shown_rows()
        .map(|(_, row)| entry(app, row, bot.as_deref()))
        .collect()
}

fn level(app: &TuiApp, skill: &str) -> Option<i32> {
    app.stats_rows
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(skill))
        .map(|(_, level)| *level)
}

fn combat_level(app: &TuiApp) -> Option<i32> {
    let get = |skill: &str, default: i32| level(app, skill).unwrap_or(default);
    level(app, "Hitpoints")?;
    let base = (get("Defence", 1) + get("Hitpoints", 10) + get("Prayer", 1) / 2) as f32 * 0.25;
    let melee = (get("Attack", 1) + get("Strength", 1)) as f32 * 0.325;
    let ranged = (get("Ranged", 1) * 3 / 2) as f32 * 0.325;
    let magic = (get("Magic", 1) * 3 / 2) as f32 * 0.325;
    Some((base + melee.max(ranged).max(magic)) as i32)
}

fn stat(label: &'static str, value: Option<String>, sub: Option<String>) -> StatLine {
    StatLine {
        label,
        value: value.unwrap_or_else(|| "-".to_owned()),
        sub,
    }
}

fn stats(app: &TuiApp) -> Vec<StatLine> {
    let vitals = app.scene.input.vitals;
    let hp = vitals.hitpoints;
    vec![
        stat(
            "HP",
            hp.map(|(now, _)| now.to_string()),
            hp.map(|(_, max)| format!("of {max}")),
        ),
        stat("Prayer", level(app, "Prayer").map(|v| v.to_string()), None),
        stat("Energy", vitals.run.map(|v| format!("{v}%")), None),
        stat("Combat", combat_level(app).map(|v| v.to_string()), None),
        stat(
            "Tile",
            app.here.map(|t| format!("{}, {}", t.x, t.z)),
            app.here.map(|t| format!("plane {}", t.level)),
        ),
    ]
}

fn target_card(app: &TuiApp) -> Option<TargetCard> {
    let target = app.hover().or(app.selected())?;
    let rows = app.menu_rows(target);
    let (op, name) = match target {
        Target::Tile(_) => (None, "Ground".to_owned()),
        Target::Entity(op) => (Some(op), app.scene.input.book.entry(op)?.name.clone()),
    };
    let place = app
        .target_lines()
        .into_iter()
        .map(|line| line.trim().to_owned())
        .find(|line| line.starts_with("at "))
        .unwrap_or_default();
    Some(TargetCard {
        op,
        name,
        place,
        primary: rows.first().map(|row| row.label.clone())?,
        more: rows.len().saturating_sub(1),
    })
}

fn inventory(app: &TuiApp) -> Vec<(Slot, Option<String>)> {
    app.inv_objs
        .iter()
        .zip(&app.inv_items)
        .map(|(&(obj, count), (name, _))| {
            let slot = Slot {
                obj,
                count,
                name: name.clone(),
            };
            (slot, None)
        })
        .collect()
}

fn scripts(app: &TuiApp) -> Vec<ScriptEntry> {
    app.script_cards
        .iter()
        .enumerate()
        .filter(|(_, card)| card.filter_match)
        .map(|(index, card)| ScriptEntry {
            index,
            name: card.name.clone(),
            category: card.category.clone(),
            kind: kind_badge(card.kind),
            selected: card_selection(card).as_ref() == app.script_sel.as_ref(),
        })
        .collect()
}

fn map_facts(app: &TuiApp) -> MapFacts {
    MapFacts {
        tile: app
            .here
            .map(|t| format!("{}, {}, plane {}", t.x, t.z, t.level)),
        region: app.here.map(|t| {
            format!(
                "{} ({}, {})",
                ((t.x >> 6) << 8) | (t.z >> 6),
                t.x >> 6,
                t.z >> 6
            )
        }),
        destination: app
            .walk_dest
            .map(|t| format!("{}, {}, plane {}", t.x, t.z, t.level)),
    }
}

fn chat(app: &TuiApp) -> Vec<(i32, String)> {
    let mut lines: Vec<(i32, String)> = app
        .chat_data
        .lines
        .iter()
        .take(TAIL)
        .map(|line| match &line.username {
            Some(user) => (line.sequence, format!("{user}: {}", line.text)),
            None => (line.sequence, line.text.clone()),
        })
        .collect();
    lines.reverse();
    lines
}

fn log(app: &TuiApp) -> Vec<LogLine> {
    use frontend_core::log::Level;
    let rows = app.log.view.rows();
    let from = rows.len().saturating_sub(TAIL);
    rows.range(from..)
        .map(|entry| LogLine {
            key: entry.seq(),
            text: format!(
                "{} {} {}",
                entry.clock().as_str(),
                entry.source().label(),
                entry.message()
            ),
            severity: match entry.level() {
                Level::Error => 2,
                Level::Warn => 1,
                _ => 0,
            },
        })
        .collect()
}

fn config(app: &TuiApp) -> Vec<(&'static str, String)> {
    let yes = |on: bool| if on { "on" } else { "off" }.to_owned();
    vec![
        ("Theme", app.look.theme.as_str().to_owned()),
        ("Simple layout", yes(app.look.simple_mode)),
        (
            "Pause script on manual walk abort",
            yes(app.pause_script_on_manual_walk_abort),
        ),
        (
            "Route through danger zones",
            yes(app.map_route_through_zones),
        ),
    ]
}

fn modal(app: &TuiApp) -> Option<ModalStrip> {
    let modal = app.modal.as_ref()?;
    let (title, lines, confirm) = match modal {
        Modal::Confirm(confirm) => (
            confirm.title().to_owned(),
            confirm.lines(app),
            Some((confirm.yes().to_owned(), confirm.no().to_owned())),
        ),
        Modal::Context(menu) => (menu.title.clone(), context_lines(app, menu), None),
        Modal::Message { title, text, .. } => (
            title.clone(),
            text.lines().map(str::to_owned).collect(),
            None,
        ),
        other => (other.scope().to_owned(), modal_lines(other), None),
    };
    Some(ModalStrip {
        title,
        lines,
        hints: modal.hints().to_owned(),
        confirm,
    })
}

fn context_lines(app: &TuiApp, menu: &ContextMenu) -> Vec<String> {
    menu.items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let mark = if index == menu.cursor { "> " } else { "  " };
            format!("{mark}{}", item.label(app))
        })
        .collect()
}

fn modal_lines(modal: &Modal) -> Vec<String> {
    match modal {
        Modal::Palette(state) => vec![format!("> {}", state.query)],
        Modal::Help(state) => vec![format!("search: {}", state.query)],
        Modal::NewProfile(view) => {
            let mut lines = vec![
                format!("username: {}", view.username),
                format!("password: {}", "*".repeat(view.password_len)),
            ];
            lines.extend(view.error.clone());
            lines
        }
        Modal::Manual => vec!["W A S D / arrows: walk one tile".to_owned()],
        _ => Vec::new(),
    }
}

fn centre(app: &TuiApp, viewport: &Viewport) -> Centre {
    use crate::arrange::ViewMode;
    if app.look.simple_mode {
        return Centre::Simple;
    }
    if app.arrange.view_mode != ViewMode::ThreeD {
        return Centre::Off;
    }
    if app.viewport_residency == frontend_core::ViewportResidency::Headless {
        return Centre::Waiting(crate::app::HEADLESS_VIEWPORT_BANNER.to_owned());
    }
    if viewport.svg().is_some() {
        return Centre::Scope;
    }
    if app.focused_name().is_some() {
        Centre::Waiting("Waiting for the scene: the BOT must be in game.".to_owned())
    } else {
        Centre::Waiting("No BOT selected: pick a row in the Fleet.".to_owned())
    }
}

impl Cockpit {
    /// The cockpit as the app and the viewport stand now.
    pub fn of(app: &TuiApp, viewport: &Viewport) -> Self {
        let status = match app.focused_detail() {
            Some(detail) => (detail.state().to_owned(), look_of(detail.row())),
            None => ("no bot".to_owned(), Look::Quiet),
        };
        Self {
            theme: app.look.theme,
            simple: app.look.simple_mode,
            xray: app.scene.xray(),
            control: app.control() == Control::Control,
            bot: app.focused_name(),
            status,
            fleet: fleet(app),
            tab: app.screen,
            centre: centre(app, viewport),
            chips: viewport.chips().to_vec(),
            hud: viewport.hud().to_owned(),
            stats: stats(app),
            target: target_card(app),
            inventory: inventory(app),
            skills: app.stats_rows.clone(),
            scripts: scripts(app),
            script_state: format!("{:?}", app.script_state).to_lowercase(),
            map: map_facts(app),
            chat: chat(app),
            log: log(app),
            config: config(app),
            modal: modal(app),
            message: app.error.clone(),
        }
    }
}

#[cfg(test)]
#[path = "cockpit_tests.rs"]
mod tests;
