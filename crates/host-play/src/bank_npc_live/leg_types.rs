use super::super::{NavBot, ProfileOptions, SlotStatus, WalkArm};
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::MiniMenuAction;
use nav_planner::bank_fetch::BankStep;
use nav_planner::world::NavWorld;
#[cfg(test)]
use script::bank::Withdraw;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Bronze dagger: wieldable, seeded into the bank each leg.
pub(super) const DAGGER: i32 = 1205;

/// Bones: unrelated backpack items a fetch must retain.
pub(super) const BONES: i32 = 526;

pub(super) const SEED: [&str; 4] = [
    "~clearinv",
    "~clearinv worn",
    "givebank bronze_dagger 1",
    "give bones 3",
];

pub(super) const LEG_TIMEOUT: Duration = Duration::from_secs(90);

/// Street tiles outside each bank, never in a bankers' aisle.
pub(super) const BANKS: [(&str, WorldTile); 4] = [
    (
        "Varrock West",
        WorldTile {
            x: 3180,
            z: 3430,
            level: 0,
        },
    ),
    (
        "Draynor",
        WorldTile {
            x: 3105,
            z: 3250,
            level: 0,
        },
    ),
    (
        "Falador East",
        WorldTile {
            x: 3008,
            z: 3352,
            level: 0,
        },
    ),
    (
        "Al Kharid",
        WorldTile {
            x: 3264,
            z: 3163,
            level: 0,
        },
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Booth,
    Banker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    /// The script `walk_with` pump (`NavBot`).
    Script,
    /// The panel/TUI WalkTo pump (`WalkArm`).
    Panel,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LegSpec {
    pub(super) bank: usize,
    pub(super) access: Access,
    pub(super) owner: Owner,
}

pub(super) fn legs() -> Vec<LegSpec> {
    let mut legs = Vec::new();
    for bank in 0..BANKS.len() {
        for access in [Access::Booth, Access::Banker] {
            for owner in [Owner::Script, Owner::Panel] {
                legs.push(LegSpec {
                    bank,
                    access,
                    owner,
                });
            }
        }
    }
    legs
}

/// The fixture logs its bot out to bind the tutorial side tabs. Post a real
/// one-shot Login once per account when its preparation reaches the relog
/// wait; an unlatched slot with auto-login would also reconnect by itself.
pub(super) fn post_relog_login(play: &super::super::Play, account: &str) {
    if let Some(arm) = play.arm(account) {
        arm.arm_explicit_login();
    }
}

#[derive(Debug, Clone)]
pub(super) enum Phase {
    Relog,
    WaitRelog,
    WaitReady,
    TutSkip,
    TutorialReseed,
    WaitTutorialReseed,
    Tele { leg: usize },
    WaitStreet { leg: usize },
    Seed { leg: usize, next: usize },
    WaitSeeded { leg: usize },
    Run { leg: usize },
    Pass,
    Fail(String),
}

/// The Open pump's actual menu send and the player tick that emitted it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OpenSend {
    pub(super) action: (i32, i32, i32, i32),
    pub(super) from: (i32, i32, i32),
    pub(super) tick: u64,
}

pub(super) fn open_send_after_pump(
    open_step_active: bool,
    access: Access,
    action: (i32, i32, i32, i32),
    from: (i32, i32, i32),
    tick: u64,
) -> Option<OpenSend> {
    (open_step_active && is_open_action(action.0, access)).then_some(OpenSend {
        action,
        from,
        tick,
    })
}

/// Per-leg observations.
#[derive(Default)]
pub(super) struct LegRun {
    pub(super) started: Option<Instant>,
    pub(super) latch: Option<(u64, (i32, i32, i32))>,
    pub(super) pumps: u32,
    pub(super) front: Option<BankStep>,
    pub(super) open: Option<OpenSend>,
    pub(super) bank_facts_logged: bool,
}

pub(super) struct ScratchHome {
    pub(super) path: PathBuf,
    previous: Option<String>,
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        match &self.previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Point `HOME` at a fresh temp directory for the whole run; the guard
/// restores it and removes the directory.
pub(super) fn install_throwaway_home() -> ScratchHome {
    let previous = std::env::var("HOME").ok();
    let path = std::env::temp_dir().join(format!(
        "274bot-m279-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&path).expect("throwaway HOME");
    std::env::set_var("HOME", &path);
    ScratchHome { path, previous }
}

pub(super) struct Live {
    pub(super) phase: Phase,
    pub(super) last_cheat: Instant,
    pub(super) full: Arc<NavWorld>,
    pub(super) booths: Arc<NavWorld>,
    pub(super) snap: GameSnapshot,
    pub(super) navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(super) statuses: Arc<std::sync::Mutex<Vec<SlotStatus>>>,
    pub(super) arm: WalkArm,
    pub(super) run: LegRun,
    pub(super) name: String,
    pub(super) passed: Vec<String>,
    pub(super) tutorial_reseed: Option<scenario::tutorial::PostRelogTutorial>,
}

impl Live {
    pub(super) fn world(&self, spec: LegSpec) -> Arc<NavWorld> {
        match spec.access {
            Access::Booth => Arc::clone(&self.booths),
            Access::Banker => Arc::clone(&self.full),
        }
    }

    pub(super) fn session_front(&self, owner: Owner) -> Option<Option<BankStep>> {
        match owner {
            Owner::Script => self
                .navs
                .lock()
                .expect("navs mutex poisoned")
                .get(&self.name)
                .and_then(|bot| bot.bank_fetch.as_ref())
                .map(|p| p.steps.front().cloned()),
            Owner::Panel => self
                .arm
                .bank_fetch
                .as_ref()
                .map(|p| p.steps.front().cloned()),
        }
    }
}

pub(super) fn live() -> bool {
    std::env::var("LIVE").as_deref() == Ok("1")
}

/// A port from the environment, or the default when unset or unparsable.
pub(super) fn env_port<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(default)
}

/// The 289 nav pack beside the build, when it exists.
fn live_nav_pack() -> Option<PathBuf> {
    let nav_pack =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/nav/289/274bot.navpack");
    nav_pack.exists().then_some(nav_pack)
}

pub(super) fn live_profile(scratch: &Path) -> ProfileOptions {
    ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(env_port("BOT_GAME_PORT", 45594)),
        http_port: Some(env_port("BOT_HTTP_PORT", 2080)),
        #[cfg(feature = "test-support")]
        vault_path: Some(scratch.join("vault")),
        unpack_dir: Some(scratch.join("unpack")),
        nav_pack: live_nav_pack(),
        cache_dir: std::env::var_os("BOT_CACHE_DIR").map(PathBuf::from),
        engine_dir: std::env::var_os("BOT_ENGINE_DIR").map(PathBuf::from),
        ..ProfileOptions::default()
    }
}

pub(super) fn near(tile: Option<(i32, i32, i32)>, dest: WorldTile, radius: i32) -> bool {
    tile.is_some_and(|(x, z, level)| {
        level == dest.level && (x - dest.x).abs().max((z - dest.z).abs()) <= radius
    })
}

pub(super) fn on_packed_stand(world: &NavWorld, here: Option<(i32, i32, i32)>) -> bool {
    let Some((x, z, level)) = here else {
        return false;
    };
    world
        .banks()
        .iter()
        .any(|stand| stand.tile.x == x && stand.tile.z == z && stand.tile.level == level)
}

pub(super) fn is_loc_op(action: i32) -> bool {
    [
        MiniMenuAction::OP_LOC1,
        MiniMenuAction::OP_LOC2,
        MiniMenuAction::OP_LOC3,
        MiniMenuAction::OP_LOC4,
        MiniMenuAction::OP_LOC5,
    ]
    .contains(&action)
}

pub(super) fn is_npc_op(action: i32) -> bool {
    [
        MiniMenuAction::OP_NPC1,
        MiniMenuAction::OP_NPC2,
        MiniMenuAction::OP_NPC3,
        MiniMenuAction::OP_NPC4,
        MiniMenuAction::OP_NPC5,
    ]
    .contains(&action)
}

fn is_open_action(action: i32, access: Access) -> bool {
    match access {
        Access::Booth => is_loc_op(action),
        Access::Banker => is_npc_op(action),
    }
}

#[cfg(test)]
mod open_witness_tests {
    use super::*;

    #[test]
    fn expected_open_send_is_captured_for_each_access() {
        let from = (3127, 8758, 0);
        for (access, action_code) in [
            (Access::Booth, MiniMenuAction::OP_LOC1),
            (Access::Banker, MiniMenuAction::OP_NPC1),
        ] {
            let action = (action_code, 0, 3128, 8758);
            let witness = open_send_after_pump(true, access, action, from, 17)
                .expect("the player's expected Open send");
            assert_eq!(
                witness,
                OpenSend {
                    action,
                    from,
                    tick: 17
                }
            );
        }
    }

    #[test]
    fn missing_or_stale_open_send_is_not_a_witness() {
        assert!(
            open_send_after_pump(
                false,
                Access::Booth,
                (MiniMenuAction::OP_LOC1, 0, 3128, 8758),
                (0, 0, 0),
                17,
            )
            .is_none(),
            "an Open from before this leg cannot witness its Open"
        );
        assert!(
            open_send_after_pump(true, Access::Booth, (-1, 0, 0, 0), (0, 0, 0), 17).is_none(),
            "a missing menu send cannot witness Open"
        );
        assert!(
            open_send_after_pump(
                true,
                Access::Booth,
                (MiniMenuAction::INV_BUTTON1, 0, 0, 0),
                (3185, 3436, 0),
                18,
            )
            .is_none(),
            "Withdraw observed while Open is the old front is not an Open send"
        );
        assert!(
            open_send_after_pump(
                true,
                Access::Banker,
                (MiniMenuAction::OP_LOC1, 0, 3128, 8758),
                (0, 0, 0),
                18,
            )
            .is_none(),
            "a booth action cannot witness a banker Open"
        );
    }
}

pub(super) fn rows(items: &[api::snapshot::ItemView]) -> Vec<(i32, i32)> {
    items.iter().map(|it| (it.def.id, it.count)).collect()
}

pub(super) fn wearing(snap: &GameSnapshot, id: i32) -> bool {
    snap.equipment()
        .iter()
        .any(|it| it.def.id == id && it.count >= 1)
}

pub(super) fn holding(snap: &GameSnapshot, id: i32) -> bool {
    snap.inventory()
        .iter()
        .any(|it| it.def.id == id && it.count >= 1)
}
