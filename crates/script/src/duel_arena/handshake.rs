//! Challenge, stake validation and obstacle-only duel acceptance.
use super::{duel_name, duel_partner_name, pen_at};
use crate::interact::InteractReq;
use crate::pair::partner::PlayerRef;
use crate::tile::Tile;
use api::game_data::DuelControls;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

pub trait View {
    fn for_each_player(&self, f: &mut dyn FnMut(PlayerRef<'_>) -> ControlFlow<()>);
    fn widget(&self, id: i32) -> Option<(&str, i32)>;
    fn varp(&self, id: i32) -> Option<i32>;
}

/// Frozen `CLUE_DUEL_OPTIONS`: obstacles only.
pub const RULES: i32 = 1024;
/// Frozen `CLUE_DUEL_LOBBY`.
pub const LOBBY: Tile = Tile {
    x: 3368,
    z: 3274,
    level: 0,
};
pub fn in_challenge_area(tile: Tile) -> bool {
    tile.level == 0
        && (3328..=3393).contains(&tile.x)
        && (3203..=3325).contains(&tile.z)
        && pen_at(tile.x, tile.z, tile.level).is_none()
}

pub fn within(here: Tile, dest: Tile, radius: i32) -> bool {
    here.level == dest.level && (here.x - dest.x).abs().max((here.z - dest.z).abs()) <= radius
}

/// Frozen `!partner || clueDuelName(partner) === clueDuelName(localPlayerName())`
/// refuses; anything else is a partner to enter a pen with.
pub fn valid_partner(partner: &str, self_name: &str) -> bool {
    !partner.trim().is_empty() && duel_name(partner) != duel_name(self_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Closed,
    Offer,
    Confirm,
    Win,
    Other,
}

pub fn screen(modal: Option<i32>, controls: DuelControls) -> Screen {
    match modal.unwrap_or(-1) {
        id if id == controls.select_modal => Screen::Offer,
        id if id == controls.confirm_modal => Screen::Confirm,
        id if id == controls.win_modal => Screen::Win,
        -1 => Screen::Closed,
        _ => Screen::Other,
    }
}

fn widget<T>(pages: &dyn View, id: i32, read: impl FnOnce(&str, i32) -> T) -> Option<T> {
    let (text, count) = pages.widget(id)?;
    Some(read(text, count))
}

fn widget_starts(pages: &dyn View, component_id: i32, prefix: &str) -> bool {
    widget(pages, component_id, |text, _| {
        text.trim().to_ascii_lowercase().starts_with(prefix)
    })
    .unwrap_or(false)
}

pub fn waiting(pages: &dyn View, component_id: i32) -> bool {
    widget_starts(pages, component_id, "waiting for other player")
}

fn other_accepted(pages: &dyn View, component_id: i32) -> bool {
    widget_starts(pages, component_id, "other player has accepted")
}

/// The partner the offer screen names.
pub fn offer_partner(pages: &dyn View, controls: DuelControls) -> Option<String> {
    widget(pages, controls.select_partner, |text, _| {
        duel_partner_name(text)
    })
    .flatten()
}

const CHALLENGE_COOLDOWN: Duration = Duration::from_secs(5);
const OFFER_TIMEOUT: Duration = Duration::from_secs(30);

const MISMATCHED: &str = "rejecting a mismatched, staked or stalled clue duel";
const UNSAFE_RULES: &str = "rejecting unsafe clue duel rules";

#[derive(Default)]
pub struct HandshakeMemory {
    partner: String,
    opened_at: Option<Instant>,
    challenged_at: Option<Instant>,
    option_sent_at: Option<Instant>,
    validated_offer: bool,
}

/// One handshake read's inputs.
pub struct Ask<'a> {
    partner: &'a str,
    expected: String,
    initiator: bool,
    controls: DuelControls,
    now: Instant,
}

impl<'a> Ask<'a> {
    pub fn new(partner: &'a str, initiator: bool, controls: DuelControls) -> Self {
        Self {
            partner,
            expected: duel_name(partner),
            initiator,
            controls,
            now: Instant::now(),
        }
    }
}

/// What one handshake read decided: its result, the op to send and the
/// line to log.
pub struct Shake {
    pub ok: bool,
    pub op: Option<InteractReq>,
    pub log: Option<&'static str>,
}

impl Shake {
    fn wait() -> Self {
        Self::send(None)
    }

    fn send(op: Option<InteractReq>) -> Self {
        Self {
            ok: true,
            op,
            log: None,
        }
    }
}

fn reject(line: &'static str, detail: &str, state: &mut HandshakeMemory) -> Shake {
    api::host_log!(
        api::hostlog::Category::ScriptTrace,
        api::hostlog::Level::Debug,
        "[clue-duel] rejecting handshake: {detail}",
    );
    state.opened_at = None;
    state.validated_offer = false;
    Shake {
        ok: false,
        op: Some(InteractReq::CloseModal),
        log: Some(line),
    }
}

fn offer_stalled(opened_at: &mut Option<Instant>, now: Instant) -> bool {
    let opened = *opened_at.get_or_insert(now);
    now.saturating_duration_since(opened) >= OFFER_TIMEOUT
}

fn cooling(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|last| now.saturating_duration_since(last) < CHALLENGE_COOLDOWN)
}

impl HandshakeMemory {
    pub fn new(partner: &str) -> Self {
        Self {
            partner: duel_name(partner),
            ..Self::default()
        }
    }
    pub fn step(
        &mut self,
        pages: &dyn View,
        current: Screen,
        here: Option<Tile>,
        ask: &Ask<'_>,
    ) -> Shake {
        if self.partner != ask.expected {
            *self = Self {
                partner: ask.expected.clone(),
                ..Self::default()
            };
        }
        match current {
            Screen::Offer | Screen::Confirm => open(self, pages, ask, current),
            _ => closed(self, pages, ask, here),
        }
    }
}

fn closed(
    state: &mut HandshakeMemory,
    pages: &dyn View,
    ask: &Ask<'_>,
    here: Option<Tile>,
) -> Shake {
    state.opened_at = None;
    state.validated_offer = false;
    let idle = outside_pens(here);
    if !idle || cooling(state.challenged_at, ask.now) {
        return Shake::wait();
    }
    let Some(name) = challenge_target(pages, &ask.expected) else {
        return Shake::wait();
    };
    state.challenged_at = Some(ask.now);
    Shake::send(Some(InteractReq::Player {
        name,
        action: "Challenge".into(),
    }))
}

fn outside_pens(tile: Option<Tile>) -> bool {
    tile.is_some_and(|tile| pen_at(tile.x, tile.z, tile.level).is_none())
}

fn challenge_target(pages: &dyn View, expected: &str) -> Option<String> {
    let mut found = None;
    pages.for_each_player(&mut |player| {
        let free = !player.in_combat && outside_pens(player.network_tile());
        if !free || duel_name(player.name) != expected {
            return ControlFlow::Continue(());
        }
        found = Some(player.name.to_string());
        ControlFlow::Break(())
    });
    found
}

struct Widgets {
    mine: i32,
    theirs: i32,
    status: i32,
}

impl Widgets {
    fn of(current: Screen, controls: DuelControls) -> Self {
        match current {
            Screen::Offer => Self {
                mine: controls.select_mine,
                theirs: controls.select_theirs,
                status: controls.select_status,
            },
            _ => Self {
                mine: controls.confirm_mine,
                theirs: controls.confirm_theirs,
                status: controls.confirm_status,
            },
        }
    }
}

fn open(state: &mut HandshakeMemory, pages: &dyn View, ask: &Ask<'_>, current: Screen) -> Shake {
    let widgets = Widgets::of(current, ask.controls);
    if offer_stalled(&mut state.opened_at, ask.now) {
        let detail = format!(
            "offer timed out initiator={} screen={current:?} options={:?} status={:?}",
            ask.initiator,
            pages.varp(ask.controls.options_varp),
            widget(pages, widgets.status, |text, _| text.to_string())
        );
        return reject(MISMATCHED, &detail, state);
    }
    if let Some(shake) = validate(state, pages, ask, current, &widgets) {
        return shake;
    }
    rules(state, pages, ask, current, widgets.status)
}

fn validate(
    state: &mut HandshakeMemory,
    pages: &dyn View,
    ask: &Ask<'_>,
    current: Screen,
    widgets: &Widgets,
) -> Option<Shake> {
    let mine = widget(pages, widgets.mine, |_, count| count);
    let theirs = widget(pages, widgets.theirs, |_, count| count);
    let offer = current == Screen::Offer;
    if offer && (mine.is_none() || theirs.is_none()) {
        return Some(Shake::wait());
    }
    if mine.is_some_and(|count| count != 0) || theirs.is_some_and(|count| count != 0) {
        return Some(reject(MISMATCHED, "stake container is not empty", state));
    }
    if !offer {
        return (!state.validated_offer).then(|| {
            reject(
                MISMATCHED,
                "confirm arrived without a validated offer",
                state,
            )
        });
    }
    let actual = offer_partner(pages, ask.controls).map(|name| duel_name(&name));
    if actual.as_deref() != Some(ask.expected.as_str()) {
        return Some(reject(MISMATCHED, "offer partner does not match", state));
    }
    state.validated_offer = true;
    None
}

fn rules(
    state: &mut HandshakeMemory,
    pages: &dyn View,
    ask: &Ask<'_>,
    current: Screen,
    status: i32,
) -> Shake {
    let options = pages.varp(ask.controls.options_varp);
    if current == Screen::Offer && options.unwrap_or(0) == 0 {
        return Shake::send(obstacles(state, ask));
    }
    match options {
        None => Shake::wait(),
        Some(options) if options != RULES => {
            reject(UNSAFE_RULES, "duel rules are not obstacle-only", state)
        }
        Some(_) if !waiting(pages, status) && (ask.initiator || other_accepted(pages, status)) => {
            Shake::send(Some(InteractReq::DuelAccept {
                screen: if current == Screen::Offer {
                    "offer".into()
                } else {
                    "confirm".into()
                },
                partner: ask.partner.to_string(),
                rules: RULES,
            }))
        }
        Some(_) => Shake::wait(),
    }
}

fn obstacles(state: &mut HandshakeMemory, ask: &Ask<'_>) -> Option<InteractReq> {
    if !ask.initiator || cooling(state.option_sent_at, ask.now) {
        return None;
    }
    state.option_sent_at = Some(ask.now);
    Some(InteractReq::IfButton {
        component_id: ask.controls.obstacles,
    })
}
