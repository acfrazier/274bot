use super::types::{AppAction, Refusal};
use crate::chat::ChatAction;
use crate::settings::SettingsEdit;
use crossterm::event::KeyEvent;
use nav_planner::tile::Tile;

#[derive(Debug, PartialEq, Eq)]
pub enum SessionAction {
    Quit,
    Refused(Refusal),
    Focus(String),
    Chat(ChatAction),
    Login,
    Logout,
    MemoryRelog(String),
    MemoryRelogNow(String),
    Remove(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapAction {
    MapOpen,
    MapClose,
    ArmWalk(Tile),
    WalkTile(Tile),
    WalkNearest(Tile),
    Op(frontend_core::OpRef, u8),
    Camera { yaw: i32, pitch: i32 },
    MapTeleport(Tile),
    MapWilderness(bool),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PathAction {
    MapWalkGroup,
    ReloadPaths,
    DismissPathsNotice,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MarkAction {
    SetMark(String, bool),
    MarkAll(Vec<frontend_core::ProfileIdentity>),
    ClearMarks,
    MarkFleet(frontend_core::MarkOp),
}

#[derive(Debug, PartialEq, Eq)]
pub enum FleetAction {
    PickFleetCard(frontend_core::FleetCard),
    ReorderProfiles(frontend_core::ReorderOp),
    FleetFilter(crate::fleet::FilterEdit),
    SetFleetSort(frontend_core::FleetOrder),
    PlanFleet(frontend_core::FleetAction),
    PickWorld(Option<String>),
    PlanSwitchWorld(Option<String>, u16),
    RunFleetPlan(frontend_core::FleetAction),
    CancelFleetPlan,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScriptsAction {
    Runs(ScriptRunAction),
    Settings(ScriptSettingsAction),
    #[cfg(any(feature = "js", feature = "luau"))]
    Catalog(ScriptCatalogAction),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScriptRunAction {
    ScriptStart(frontend_core::scripts::ScriptChoice),
    ScriptPause,
    ScriptStop,
    ScriptBrowse,
    ScriptParams,
    #[cfg(feature = "js")]
    ScriptReload,
    #[cfg(feature = "js")]
    ScriptReloadCancel,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScriptSettingsAction {
    ScriptSyncPrepare,
    ScriptSyncApply,
    ScriptSyncCancel,
    ScriptRestartSettings,
    ScriptRestartLater,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScriptCatalogAction {
    #[cfg(feature = "js")]
    ScriptImportCatalog,
    #[cfg(feature = "js")]
    ScriptHideCatalog,
    #[cfg(feature = "js")]
    ScriptDeferCatalog,
    #[cfg(feature = "js")]
    ScriptUseCatalog,
    #[cfg(any(feature = "js", feature = "luau"))]
    ScriptLoad(std::path::PathBuf),
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsAction {
    AckBackground,
    SkipTutorial,
    SettingsDraftEdited(SettingsEdit),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProfileAction {
    #[cfg(feature = "js")]
    ProfileImport(crate::profile_import::ImportAction),
    OpenNewProfile,
    NewProfileKey(KeyEvent),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParamsAction {
    ParamsKey(KeyEvent),
    LoadoutsKey(KeyEvent),
    ServersKey(KeyEvent),
}

#[derive(Debug, PartialEq, Eq)]
pub enum TerminalAction {
    SaveLog,
    SetSessionLog(bool),
    MouseCapture(bool),
    Batch(Vec<AppAction>),
    None,
}
