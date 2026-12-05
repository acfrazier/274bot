//! Mapping the file onto the vault: what each account carries, and the
//! preview lines that describe it.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use script::bank_hints::MAX_ACCOUNT_CHARS;
use serde_json::Value;
use vault::{ProfileSettings, RasterMode, ScriptAssignment};

use super::convert::convert_setting;
use super::parse::{BoxStorage, ExportAccount};
use super::redact::{shown, skipped, Skipped};
use super::MAX_PASSWORD_CHARS;

/// Why the 289 client cannot log in with an account's credentials as the
/// export holds them. Never carries the credential; the import never
/// shortens one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialProblem {
    UsernameTooLong,
    UsernameCharacters,
    PasswordEmpty,
    PasswordTooLong,
    PasswordCharacters,
}

impl CredentialProblem {
    pub fn reason(self) -> &'static str {
        match self {
            Self::UsernameTooLong => {
                "the username is longer than 12 characters, which the 289 server refuses at login"
            }
            Self::UsernameCharacters => {
                "the username has a character the 289 login cannot carry (a line break, or a character beyond Latin-1)"
            }
            Self::PasswordEmpty => "the password is empty, which the 289 server refuses at login",
            Self::PasswordTooLong => {
                "the password is longer than 20 characters, which the 289 server refuses at login"
            }
            Self::PasswordCharacters => {
                "the password has a character the 289 login cannot carry (a line break, or a character beyond Latin-1)"
            }
        }
    }
}

/// Whether one login field survives the 289 login: the client writes each
/// character as one byte ending at a line break (`vendor/fr-client-rust`
/// `crates/client/src/io/packet.rs:319-326`), and the server reads each
/// byte back as one character (lostcity-289 `engine/src/io/Packet.ts:267-276`).
fn carried_by_login(field: &str) -> bool {
    field.chars().all(|c| c != '\n' && u32::from(c) <= 0xff)
}

/// What keeps the 289 client from logging in with `username` (already
/// trimmed, not empty) and `password`.
pub(crate) fn credential_problem(username: &str, password: &str) -> Option<CredentialProblem> {
    username_problem(username).or_else(|| password_problem(password))
}

fn username_problem(username: &str) -> Option<CredentialProblem> {
    if username.chars().count() > MAX_ACCOUNT_CHARS {
        return Some(CredentialProblem::UsernameTooLong);
    }
    if !carried_by_login(username) {
        return Some(CredentialProblem::UsernameCharacters);
    }
    None
}

fn password_problem(password: &str) -> Option<CredentialProblem> {
    if password.is_empty() {
        return Some(CredentialProblem::PasswordEmpty);
    }
    if password.chars().count() > MAX_PASSWORD_CHARS {
        return Some(CredentialProblem::PasswordTooLong);
    }
    if !carried_by_login(password) {
        return Some(CredentialProblem::PasswordCharacters);
    }
    None
}

/// A catalog card the import can assign and fill.
pub struct CatalogCard<'a> {
    schema: &'a [script::SettingDef],
    /// Only a JS catalog can dim a card: without the `js` feature there is
    /// no `script_js` and no `ImportCatalog` implementation that dims.
    #[cfg(feature = "js")]
    unloadable: Option<&'a script_js::UnloadReason>,
    assignment: ScriptAssignment,
}

impl<'a> CatalogCard<'a> {
    pub fn new(
        schema: &'a [script::SettingDef],
        #[cfg(feature = "js")] unloadable: Option<&'a script_js::UnloadReason>,
        assignment: ScriptAssignment,
    ) -> Self {
        Self {
            schema,
            #[cfg(feature = "js")]
            unloadable,
            assignment,
        }
    }

    pub fn schema(&self) -> &'a [script::SettingDef] {
        self.schema
    }

    /// Why the card cannot run in 274bot (it is dimmed in Browse).
    #[cfg(feature = "js")]
    pub fn unloadable(&self) -> Option<&'a script_js::UnloadReason> {
        self.unloadable
    }

    pub fn assignment(&self) -> &ScriptAssignment {
        &self.assignment
    }
}

/// The script catalog as the import sees it: rs2b0t script names are
/// catalog register names.
pub trait ImportCatalog {
    /// Whether the rs2b0t catalog is registered in this session.
    fn loaded(&self) -> bool;
    fn card(&self, name: &str) -> Option<CatalogCard<'_>>;
}

#[cfg(feature = "js")]
impl ImportCatalog for script_js::JsLibrary {
    fn loaded(&self) -> bool {
        self.cards()
            .iter()
            .any(|card| card.source == script::ScriptSource::Catalog)
    }

    fn card(&self, name: &str) -> Option<CatalogCard<'_>> {
        self.get(script::ScriptSource::Catalog, name).map(|card| {
            CatalogCard::new(
                &card.settings_schema,
                card.unloadable.as_ref(),
                card.assignment(),
            )
        })
    }
}

/// One script parameter the export carries, converted.
struct ParamImport {
    /// The card's bag key in the profile.
    card: String,
    /// `<Script>.<key>` as rs2b0t names it.
    item: String,
    setting: String,
    value: Value,
    note: Option<String>,
}

/// One script parameter of a known card the export carries but the import
/// refused; `skip` indexes [`Mapped::skipped`].
struct ParamRefused {
    card: String,
    setting: String,
    skip: usize,
}

/// The 274bot side of one account's mapped fields.
#[derive(Default)]
pub(crate) struct Mapped {
    world: Option<u16>,
    lamp_skill: Option<String>,
    clue_duel_partner: Option<String>,
    renderer_on: Option<bool>,
    assignment: Option<ScriptAssignment>,
    params: Vec<ParamImport>,
    refused: Vec<ParamRefused>,
    imported: Vec<String>,
    skipped: Vec<Skipped>,
}

impl Mapped {
    /// Write what the export carries into `settings`. Nothing the export
    /// lacks is changed: a card's parameters are merged key by key, and a
    /// refused value never reaches its bag.
    pub(crate) fn apply(&self, settings: &mut ProfileSettings) {
        if let Some(world) = self.world {
            settings.world = Some(world);
        }
        if let Some(skill) = &self.lamp_skill {
            settings.lamp_skill.clone_from(skill);
        }
        if let Some(partner) = &self.clue_duel_partner {
            settings.clue_duel_partner.clone_from(partner);
        }
        match self.renderer_on {
            Some(false) => settings.raster = RasterMode::Off,
            Some(true) if settings.raster == RasterMode::Off => settings.raster = RasterMode::Gpu,
            _ => {}
        }
        if let Some(assignment) = &self.assignment {
            settings.script_assignment = Some(assignment.clone());
        }
        for param in &self.params {
            settings
                .script_settings
                .entry(param.card.clone())
                .or_default()
                .insert(param.setting.clone(), param.value.clone());
        }
    }

    /// The preview lines for what is imported and kept, and the skips,
    /// against the profile's settings `before` (an existing profile): per
    /// parameter, its new value against the current one; every other
    /// parameter of an imported card that stays; and, for a refused value,
    /// the current value that stays. Every line is redacted as it is built.
    pub(crate) fn describe(mut self, before: Option<&ProfileSettings>) -> Described {
        let imported = self.take_imported(before);
        self.describe_refused(before);
        let kept = self.describe_kept(before);
        Described {
            imported,
            kept,
            skipped: self.skipped,
        }
    }

    fn take_imported(&mut self, before: Option<&ProfileSettings>) -> Vec<String> {
        let mut imported: Vec<String> = std::mem::take(&mut self.imported)
            .into_iter()
            .map(shown)
            .collect();
        for param in &self.params {
            let mut line = format!(
                "{} = {}",
                param.item,
                script::format_setting_value(&param.value)
            );
            if let Some(note) = &param.note {
                let _ = write!(line, " ({note})");
            }
            if before.is_some() {
                match current_value(before, &param.card, &param.setting) {
                    None => line.push_str(" [new]"),
                    Some(old) if *old == param.value => line.push_str(" [unchanged]"),
                    Some(old) => {
                        let _ = write!(line, " [was {}]", script::format_setting_value(old));
                    }
                }
            }
            imported.push(shown(line));
        }
        imported
    }

    fn describe_refused(&mut self, before: Option<&ProfileSettings>) {
        for refused in &self.refused {
            let Some(old) = current_value(before, &refused.card, &refused.setting) else {
                continue;
            };
            let skip = &mut self.skipped[refused.skip];
            let _ = write!(
                skip.reason,
                "; the profile keeps its current value {}",
                script::format_setting_value(old)
            );
            skip.reason = shown(std::mem::take(&mut skip.reason));
        }
    }

    fn describe_kept(&self, before: Option<&ProfileSettings>) -> Vec<String> {
        let Some(before) = before else {
            return Vec::new();
        };
        let mut cards = BTreeMap::<&str, &str>::new();
        for param in &self.params {
            let script = param.item.split_once('.').map_or("", |(s, _)| s);
            cards.insert(&param.card, script);
        }
        let mut kept = Vec::new();
        for (card, script) in cards {
            let Some(bag) = before.script_settings.get(card) else {
                continue;
            };
            for (key, value) in bag {
                if !carried_by(&self.params, &self.refused, card, key) {
                    kept.push(shown(format!(
                        "{script}.{key} = {} (not in the export)",
                        script::format_setting_value(value)
                    )));
                }
            }
        }
        kept
    }
}

/// [`Mapped::describe`]'s lines.
pub(crate) struct Described {
    pub(crate) imported: Vec<String>,
    pub(crate) kept: Vec<String>,
    pub(crate) skipped: Vec<Skipped>,
}

fn current_value<'a>(
    before: Option<&'a ProfileSettings>,
    card: &str,
    setting: &str,
) -> Option<&'a Value> {
    before
        .and_then(|s| s.script_settings.get(card))
        .and_then(|bag| bag.get(setting))
}

fn carried_by(params: &[ParamImport], refused: &[ParamRefused], card: &str, key: &str) -> bool {
    params
        .iter()
        .map(|p| (&p.card, &p.setting))
        .chain(refused.iter().map(|r| (&r.card, &r.setting)))
        .any(|(c, s)| c == card && s == key)
}

/// rs2b0t `Global` settings 274bot has no per-account equivalent for, with
/// the reason each is skipped (rs2b0t `src/bot/runtime/Settings.ts`,
/// `GLOBAL_SETTINGS_CORE` and `NAV_SETTINGS`). `lampSkill` and
/// `clueDuelPartner` are mapped in [`map_global`]. The route-drawing ones
/// have app-wide panel equivalents (`panel` `NavSettings`), which one
/// account's import does not change.
const GLOBAL_NOT_SUPPORTED: [(&str, &str); 20] = [
    (
        "bankCommonJunk",
        GLOBAL_SCRIPT_DEFAULT,
    ),
    (
        "useZanarisBank",
        "274bot uses this bank when the account completes Lost City",
    ),
    (
        "useMageBank",
        "274bot uses this bank when wilderness routing is allowed",
    ),
    (
        "runAuto",
        "274bot turns run back on by itself (scripts may change that); there is no per-account setting",
    ),
    (
        "runEnergyMin",
        "274bot turns run back on at 20% energy (scripts may change that); there is no per-account setting",
    ),
    (
        "navTeleports",
        "274bot's teleport permission is one app-wide switch (Nav config: allow teleports), not per account",
    ),
    ("navPathStallTicks", "274bot's walker repaths by its own rules; there is no setting"),
    ("navPathDeviation", "274bot's walker repaths by its own rules; there is no setting"),
    (
        "navCameraFollow",
        "app-wide in 274bot (panel Nav settings: camera follows path), not per account",
    ),
    ("showNavPath", PANEL_PATH_PAINT),
    ("navPathShowText", PANEL_PATH_PAINT),
    ("navPathTextSize", PANEL_PATH_PAINT),
    ("navPathColorPath", PANEL_PATH_PAINT),
    ("navPathColorTransport", PANEL_PATH_PAINT),
    ("navPathColorClick", PANEL_PATH_PAINT),
    ("navPathColorText", PANEL_PATH_PAINT),
    (
        "navPathSceneExpand",
        "rs2b0t experimental route-drawing option; 274bot has no equivalent",
    ),
    ("navPathClientSegment", PANEL_PATH_PAINT),
    ("navPathColorClient", PANEL_PATH_PAINT),
    ("navPathColorClientRunAlt", PANEL_PATH_PAINT),
];

/// rs2b0t `Settings.ts` `winningRaw`: a script parameter with no saved value
/// of its own falls back to the `Global` value of the same key.
const GLOBAL_SCRIPT_DEFAULT: &str = "in rs2b0t this is the account-wide default for scripts that have this parameter; 274bot has no account-wide default, so set it in each script's parameters";

const PANEL_PATH_PAINT: &str =
    "route drawing is app-wide in 274bot (panel Nav settings), not per account";

const CATALOG_NOT_LOADED: &str = "the rs2b0t script catalog is not loaded in 274bot (import it from Scripts first, then preview again)";

pub(crate) fn map_account(
    account: &ExportAccount,
    storage: Option<&BoxStorage>,
    catalog: &dyn ImportCatalog,
) -> Mapped {
    let mut mapped = Mapped {
        world: account.world.map(u16::from),
        ..Mapped::default()
    };
    if let Some(world) = account.world {
        mapped.imported.push(format!(
            "world: w{world} (used when the server's world list offers it)"
        ));
    }
    if let Some(tab) = &account.tab {
        mapped.skipped.push(skipped(
            format!("tab '{tab}'"),
            "274bot has no profile tabs or groups",
        ));
    }
    let Some(storage) = storage else {
        return mapped;
    };
    for (key, value) in storage {
        map_storage_key(&mut mapped, key, value, catalog);
    }
    mapped
}

fn map_storage_key(mapped: &mut Mapped, key: &str, value: &str, catalog: &dyn ImportCatalog) {
    if key == "selectedScript" {
        map_selected_script(mapped, value, catalog);
        return;
    }
    if key == "rendererEnabled" {
        map_renderer(mapped, value);
        return;
    }
    if key == super::CREDS_KEY {
        mapped.skipped.push(skipped(
            "creds",
            "rs2b0t's per-tab copy of the login; the password comes from the account list (value not shown)",
        ));
        return;
    }
    if let Some(rest) = key.strip_prefix("set:") {
        map_set_key(mapped, key, rest, value, catalog);
        return;
    }
    mapped
        .skipped
        .push(skipped(key, "unrecognized rs2b0t storage key"));
}

fn map_renderer(mapped: &mut Mapped, value: &str) {
    match value {
        "0" => {
            mapped.renderer_on = Some(false);
            mapped
                .imported
                .push("display: off (rs2b0t renderer disabled)".into());
        }
        "1" => {
            mapped.renderer_on = Some(true);
            mapped
                .imported
                .push("display: on (rs2b0t renderer enabled)".into());
        }
        other => mapped.skipped.push(skipped(
            "rendererEnabled",
            format!("unrecognized value '{other}'"),
        )),
    }
}

fn map_set_key(
    mapped: &mut Mapped,
    key: &str,
    rest: &str,
    value: &str,
    catalog: &dyn ImportCatalog,
) {
    match rest.split_once(':') {
        Some(("Global", setting)) => map_global(mapped, setting, value),
        Some(("MapPicker", setting)) => mapped.skipped.push(skipped(
            format!("MapPicker.{setting}"),
            "rs2b0t tile-map picker display option; 274bot's map has its own settings",
        )),
        Some(("Loadouts", setting)) => mapped.skipped.push(skipped(
            format!("Loadouts.{setting}"),
            "rs2b0t loadouts are not imported; 274bot keeps one loadout list for all accounts in its Loadouts window",
        )),
        Some(("PriceBooks", setting)) => mapped.skipped.push(skipped(
            format!("PriceBooks.{setting}"),
            "order books are not supported in 274bot",
        )),
        Some((script, setting)) => {
            map_script_setting(mapped, script, setting, value, catalog)
        }
        None => mapped.skipped.push(skipped(key, "unrecognized rs2b0t storage key")),
    }
}

fn map_selected_script(mapped: &mut Mapped, name: &str, catalog: &dyn ImportCatalog) {
    let item = format!("selected script '{name}'");
    if name.is_empty() {
        mapped.skipped.push(skipped(item, "no script selected"));
        return;
    }
    if !catalog.loaded() {
        mapped.skipped.push(skipped(item, CATALOG_NOT_LOADED));
        return;
    }
    match catalog.card(name) {
        None => mapped
            .skipped
            .push(skipped(item, "274bot's catalog has no script of this name")),
        Some(card) => {
            #[cfg(feature = "js")]
            if let Some(reason) = card.unloadable {
                mapped.skipped.push(skipped(
                    item,
                    format!(
                        "dimmed in 274bot, it cannot run here ({}); its parameters are still imported",
                        reason.line()
                    ),
                ));
                return;
            }
            mapped.imported.push(format!("script: {name}"));
            mapped.assignment = Some(card.assignment);
        }
    }
}

fn map_global(mapped: &mut Mapped, setting: &str, value: &str) {
    let item = format!("Global.{setting}");
    match setting {
        "lampSkill" => {
            let skill = value.trim().to_ascii_lowercase();
            if host::is_lamp_skill(&skill) {
                mapped.imported.push(format!("lamp skill: {skill}"));
                mapped.lamp_skill = Some(skill);
            } else {
                mapped.skipped.push(skipped(
                    item,
                    format!("'{value}' is not a skill the genie lamp offers"),
                ));
            }
        }
        "clueDuelPartner" => {
            let partner = value.trim().to_owned();
            mapped.imported.push(if partner.is_empty() {
                "clue duel partner: (none)".to_string()
            } else {
                format!("clue duel partner: {partner}")
            });
            mapped.clue_duel_partner = Some(partner);
        }
        _ => {
            let reason = GLOBAL_NOT_SUPPORTED
                .iter()
                .find(|(key, _)| *key == setting)
                .map_or("not a Global setting this importer knows", |(_, reason)| {
                    reason
                });
            mapped.skipped.push(skipped(item, reason));
        }
    }
}

fn map_script_setting(
    mapped: &mut Mapped,
    script: &str,
    setting: &str,
    raw: &str,
    catalog: &dyn ImportCatalog,
) {
    let item = format!("{script}.{setting}");
    if !catalog.loaded() {
        mapped.skipped.push(skipped(item, CATALOG_NOT_LOADED));
        return;
    }
    let Some(card) = catalog.card(script) else {
        mapped.skipped.push(skipped(
            item,
            format!("274bot's catalog has no script named '{script}'"),
        ));
        return;
    };
    let refuse = |mapped: &mut Mapped, reason: String| {
        mapped.refused.push(ParamRefused {
            card: card.assignment.key(),
            setting: setting.to_owned(),
            skip: mapped.skipped.len(),
        });
        mapped.skipped.push(skipped(item.clone(), reason));
    };
    let Some(def) = card.schema.iter().find(|def| def.id == setting) else {
        refuse(
            mapped,
            format!("'{script}' has no parameter '{setting}' in 274bot's catalog"),
        );
        return;
    };
    match convert_setting(def, raw) {
        Ok(converted) => {
            for entry in converted.dropped {
                mapped.skipped.push(skipped(
                    format!("{item} entry '{entry}'"),
                    "not one of this parameter's options",
                ));
            }
            let value = script::migrate_legacy_setting_value(script, setting, &converted.value);
            mapped.params.push(ParamImport {
                card: card.assignment.key(),
                item,
                setting: setting.to_owned(),
                value,
                note: converted.note,
            });
        }
        Err(reason) => refuse(mapped, reason),
    }
}
