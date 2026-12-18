//! Panel preference write bookkeeping: pending members, launch previews, write errors and setting drafts.

use super::*;
use frontend_core::nav_prefs::{NavInterface, NavWalk};

/// One accepted panel-owned write: the request that carries it (its
/// identity, unique in this session), the member it changes, the value it
/// asks for (`None` removes the member) and the view its feedback belongs to.
#[derive(Clone)]
pub(crate) struct PanelPreferenceMember {
    pub(super) request: u64,
    pub(super) path: Vec<String>,
    pub(super) value: Option<serde_json::Value>,
    pub(super) owner: FeedbackOwner,
}

/// The view where a panel-owned write shows its "Saving…" and its failure.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum FeedbackOwner {
    /// Every view: a setting of the panel itself.
    Panel,
    /// The raster or memory choice made for this bot (`None`: no bot was
    /// focused). Its feedback shows only while that bot is focused.
    Bot(Option<String>),
}

impl FeedbackOwner {
    pub(super) fn of(effect: Option<&LaunchEffect>) -> Self {
        match effect {
            Some(LaunchEffect::Raster { profile, .. } | LaunchEffect::Lowmem { profile, .. }) => {
                Self::Bot(profile.clone())
            }
            Some(LaunchEffect::ServerRevision(_)) | None => Self::Panel,
        }
    }

    pub(super) fn shows_for(&self, focused: Option<&str>) -> bool {
        match self {
            Self::Panel => true,
            Self::Bot(bot) => bot.as_deref() == focused,
        }
    }
}

/// Whether the member at `path` lies under `prefix`.
pub(super) fn under_prefix(path: &[String], prefix: &[&str]) -> bool {
    path.len() >= prefix.len() && path.iter().zip(prefix).all(|(a, b)| a == b)
}

pub(crate) struct PanelPreferenceWrite {
    pub(super) update: Update,
    pub(super) members: Vec<PanelPreferenceMember>,
    /// What a remembered launch choice does once this write is durable.
    pub(super) effect: Option<LaunchEffect>,
}

/// What a panel-owned write became on submit.
pub(super) enum PanelSubmit {
    /// Durable already: there was nothing to wait for.
    Done,
    /// Queued under this request identity.
    Pending(u64),
}

/// A remembered launch choice and what it does once its write is durable.
/// `profile` is the bot that was focused when the choice was made.
#[derive(Clone)]
pub(super) enum LaunchEffect {
    /// The Game-pane raster: the profile's saved raster, the focused
    /// client's renderer and the slot's GPU/CPU latch.
    Raster {
        raster: RasterMode,
        profile: Option<String>,
    },
    /// The memory mode of the profile's next login.
    Lowmem {
        lowmem: bool,
        profile: Option<String>,
    },
    /// The server revision the next session binds with.
    ServerRevision(u16),
}

impl LaunchEffect {
    /// Whether this (newer) durable choice replaces `older`: the same
    /// setting for the same bot.
    pub(super) fn supersedes(&self, older: &Self) -> bool {
        match (self, older) {
            (Self::Raster { profile, .. }, Self::Raster { profile: other, .. })
            | (Self::Lowmem { profile, .. }, Self::Lowmem { profile: other, .. }) => {
                profile == other
            }
            (Self::ServerRevision(_), Self::ServerRevision(_)) => true,
            _ => false,
        }
    }
}

/// What the launch controls show while their save is pending: each pending
/// request's choice under its identity (a result ends only its own
/// preview). A raster or memory choice shows only while the bot it was made
/// for is focused; the newest one for that bot wins.
#[derive(Default)]
pub(crate) struct LaunchPreviews(Vec<(u64, LaunchEffect)>);

impl LaunchPreviews {
    pub(super) fn show(&mut self, request: u64, effect: LaunchEffect) {
        self.0.push((request, effect));
    }

    /// The request ended (durable or failed): its preview goes.
    pub(super) fn settle(&mut self, request: u64) {
        self.0.retain(|(shown, _)| *shown != request);
    }

    /// The pending raster choice made for `focused`.
    pub(super) fn raster(&self, focused: Option<&str>) -> Option<RasterMode> {
        self.0.iter().rev().find_map(|(_, effect)| match effect {
            LaunchEffect::Raster { raster, profile } if profile.as_deref() == focused => {
                Some(*raster)
            }
            _ => None,
        })
    }

    /// The pending memory choice made for `focused`.
    pub(super) fn lowmem(&self, focused: Option<&str>) -> Option<bool> {
        self.0.iter().rev().find_map(|(_, effect)| match effect {
            LaunchEffect::Lowmem { lowmem, profile } if profile.as_deref() == focused => {
                Some(*lowmem)
            }
            _ => None,
        })
    }

    /// The pending server revision choice.
    pub(super) fn server_revision(&self) -> Option<u16> {
        self.0.iter().rev().find_map(|(_, effect)| match effect {
            LaunchEffect::ServerRevision(revision) => Some(*revision),
            _ => None,
        })
    }
}

/// A failed panel-owned write kept at its setting, in the view it belongs
/// to: the request that failed (a later request's success ends it, an older
/// one's never does).
pub(crate) struct PanelWriteError {
    pub(super) path: Vec<String>,
    pub(super) owner: FeedbackOwner,
    pub(super) request: u64,
    pub(super) text: String,
    /// The save's outcome is unknown: a COMMIT disk error the database could
    /// not settle.
    pub(super) outcome_unknown: bool,
    pub(super) since: Instant,
}

/// The newest panel-write failure of the focused view, as the General config
/// shows it: the text, and the heading that says what became of the save.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PanelWriteFailure<'a> {
    pub(crate) text: &'a str,
    pub(super) outcome_unknown: bool,
}

impl PanelWriteFailure<'_> {
    /// "Preference save failed:", or, for a save whose outcome is unknown
    /// (it may be stored), "Preference save outcome unknown:".
    pub(crate) fn heading(&self) -> &'static str {
        if self.outcome_unknown {
            "Preference save outcome unknown:"
        } else {
            "Preference save failed:"
        }
    }
}

/// The operator's unsettled change of each saved operational setting
/// (`None`: the control shows the saved value). Set when the command is
/// submitted; dropped once the core no longer holds a write for the setting
/// pending, whichever way it ended, so the control then shows the saved
/// value ([`Session::settle_setting_drafts`]).
#[derive(Debug, Default, Clone)]
pub(crate) struct SettingDrafts {
    pub(crate) capture: Option<bool>,
    pub(crate) sidecar_50: Option<bool>,
    pub(crate) focused_50: Option<bool>,
    pub(crate) quester_enabled: Option<bool>,
    pub(crate) map_bake: Option<MapBakeChoice>,
    pub(crate) viewport_residency: Option<frontend_core::ViewportResidency>,
    pub(crate) session_log: Option<bool>,
    pub(crate) treat_vault_friendly: Option<bool>,
    pub(crate) friendly_name_edit: String,
    /// The combat engine just submitted, shown until its write settles.
    pub(crate) combat_engine: Option<frontend_core::CombatEnginePreference>,
    /// The policy path text field; follows the saved path until the operator edits it.
    pub(crate) combat_policy_path_edit: String,
    /// Whether `combat_policy_path_edit` holds typing that is not yet saved.
    pub(crate) combat_policy_path_dirty: bool,
}

impl SettingDrafts {
    /// Drop each unsettled draft whose write is no longer pending.
    pub(crate) fn settle(&mut self, pending: frontend_core::PendingSettingMap) {
        use frontend_core::Setting;
        pending.settle_draft(Setting::Draw(DrawSwitch::CaptureInput), &mut self.capture);
        pending.settle_draft(
            Setting::Draw(DrawSwitch::SidecarFullRate),
            &mut self.sidecar_50,
        );
        pending.settle_draft(
            Setting::Draw(DrawSwitch::FocusedFullRate),
            &mut self.focused_50,
        );
        pending.settle_draft(Setting::QuesterPaths, &mut self.quester_enabled);
        pending.settle_draft(Setting::MapBake, &mut self.map_bake);
        pending.settle_draft(Setting::ViewportResidency, &mut self.viewport_residency);
        pending.settle_draft(Setting::SessionLog, &mut self.session_log);
        pending.settle_draft(Setting::FriendlyTargets, &mut self.treat_vault_friendly);
        pending.settle_draft(Setting::CombatEngine, &mut self.combat_engine);
    }
}

/// The saved setting a shared Nav member belongs to.
pub(super) fn nav_member_setting(key: &str) -> frontend_core::Setting {
    use frontend_core::{NavPreference as N, Setting};
    match key {
        "allow_teleports" => Setting::Nav(N::Walk(NavWalk::AllowTeleports)),
        "allow_wilderness" => Setting::Nav(N::Walk(NavWalk::AllowWilderness)),
        "allow_bank_fetch" => Setting::Nav(N::Walk(NavWalk::AllowBankFetch)),
        "allow_prereq_dialogue" => Setting::Nav(N::Walk(NavWalk::AllowPrereqDialogue)),
        "allow_quest_start" => Setting::Nav(N::Walk(NavWalk::AllowQuestStart)),
        "allow_danger_zones" => Setting::DangerRouting,
        "show_special_areas" => Setting::Nav(N::Interface(NavInterface::ShowSpecialAreas)),
        "pause_script_on_manual_walk_abort" => {
            Setting::Nav(N::Interface(NavInterface::PauseScriptOnManualWalkAbort))
        }
        _ => unreachable!("only shared Nav members are retained"),
    }
}

pub(super) fn apply_walk_permissions_to_nav(
    nav: &mut NavSettings,
    view: frontend_core::WalkGlobalsView,
    pending: &mut HashMap<&'static str, bool>,
) {
    let globals = view.globals();
    apply_walk_permission(nav, "allow_teleports", globals.allow_teleports(), pending);
    apply_walk_permission(nav, "allow_wilderness", globals.allow_wilderness(), pending);
    apply_walk_permission(nav, "allow_bank_fetch", globals.allow_bank_fetch(), pending);
    apply_walk_permission(
        nav,
        "allow_prereq_dialogue",
        globals.allow_prereq_dialogue(),
        pending,
    );
    apply_walk_permission(
        nav,
        "allow_quest_start",
        globals.allow_quest_start(),
        pending,
    );
    apply_walk_permission(
        nav,
        "allow_danger_zones",
        globals.allow_danger_zones(),
        pending,
    );
}

fn apply_walk_permission(
    nav: &mut NavSettings,
    key: &'static str,
    durable: bool,
    pending: &mut HashMap<&'static str, bool>,
) {
    let value = match pending.get(key).copied() {
        Some(value) if value == durable => {
            pending.remove(key);
            durable
        }
        Some(value) => value,
        None => durable,
    };
    *nav_member_mut(nav, key) = value;
}

fn nav_member_mut<'a>(nav: &'a mut NavSettings, key: &'static str) -> &'a mut bool {
    match key {
        "allow_teleports" => &mut nav.allow_teleports,
        "allow_wilderness" => &mut nav.allow_wilderness,
        "allow_bank_fetch" => &mut nav.allow_bank_fetch,
        "allow_prereq_dialogue" => &mut nav.allow_prereq_dialogue,
        "allow_quest_start" => &mut nav.allow_quest_start,
        "allow_danger_zones" => &mut nav.allow_danger_zones,
        _ => unreachable!("only shared Nav members are refreshed"),
    }
}

pub(super) fn apply_pending_nav_members(
    nav: &mut NavSettings,
    pending: &HashMap<&'static str, bool>,
) {
    for (key, value) in pending {
        match *key {
            "allow_teleports" => nav.allow_teleports = *value,
            "allow_wilderness" => nav.allow_wilderness = *value,
            "allow_bank_fetch" => nav.allow_bank_fetch = *value,
            "allow_prereq_dialogue" => nav.allow_prereq_dialogue = *value,
            "allow_quest_start" => nav.allow_quest_start = *value,
            "allow_danger_zones" => nav.allow_danger_zones = *value,
            "show_special_areas" => nav.show_special_areas = *value,
            "pause_script_on_manual_walk_abort" => {
                nav.pause_script_on_manual_walk_abort = *value;
            }
            _ => unreachable!("only shared Nav members are retained"),
        }
    }
}
