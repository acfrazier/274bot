use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::session::OperatorSession;

use super::live::LiveSettings;
use super::sync::RestartTarget;
#[cfg(feature = "luau")]
use super::util::is_luau_identity;
#[cfg(any(feature = "js", feature = "luau"))]
use super::util::lookup_name;
use super::util::{arm_flags, live_fence, sel_from_assignment, wall_member};
#[cfg(any(feature = "js", feature = "luau"))]
use super::{CardRuntime, CardSource, SchemaRef};
use super::{CompiledCardId, RestartPrompt, ScriptChoice, Scripts};
#[cfg(any(feature = "js", feature = "luau"))]
use crate::operations::OperationId;
#[cfg(any(feature = "js", feature = "luau"))]
use crate::session::ArmMirror;

/// One parameter of a card: the card's name and path, and the setting id.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Copy)]
pub(crate) struct SettingRef<'a> {
    pub(crate) name: &'a str,
    pub(crate) path: &'a Path,
    pub(crate) id: &'a str,
}

/// How a loaded card is looked up: its source, name and path.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Copy)]
struct CardLookup<'a> {
    source: script::ScriptSource,
    name: &'a str,
    path: &'a Path,
}

impl Scripts {
    pub fn pending_restart_prompt(&self) -> Option<&RestartPrompt> {
        self.sync.pending_restart_prompt()
    }

    pub(crate) fn dismiss_restart_prompt(&mut self) {
        self.sync.dismiss_restart_prompt();
    }

    pub fn restart_required_for(&self, profile: &str, selection: &ScriptChoice) -> bool {
        let selection = selection.as_script();
        self.sync
            .restart_card(profile)
            .is_some_and(|required| required == selection)
    }

    pub fn has_restart_badge(&self, profile: &str) -> bool {
        self.sync.has_restart_badge(profile)
    }

    pub fn restart_generation(&self) -> u64 {
        self.sync.restart_generation()
    }

    pub(crate) fn restart_pending_settings<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        catalog_root: Option<&Path>,
    ) -> Result<(), String> {
        self.restart_pending_settings_with_after_check(core, catalog_root, |_, _| {})
    }

    /// Keep the check-to-stop boundary deterministic in tests.
    fn restart_pending_settings_with_after_check<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        catalog_root: Option<&Path>,
        mut after_check: impl FnMut(&mut OperatorSession<Io>, &RestartTarget),
    ) -> Result<(), String> {
        let prompt = self
            .sync
            .take_restart_prompt()
            .ok_or_else(|| "no restart prompt".to_string())?;
        let mut skipped = Vec::new();
        for target in prompt.targets() {
            if let Err(reason) = self.restart_target_result(core, target, &mut after_check) {
                skipped.push((target.profile.clone(), reason));
            }
        }
        self.admit_starts(core, catalog_root);
        if !skipped.is_empty() {
            self.show(
                skipped
                    .iter()
                    .map(|(profile, reason)| format!("Skipped {profile}: {reason}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            );
        }
        Ok(())
    }

    fn restart_target_result<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        target: &RestartTarget,
        after_check: &mut impl FnMut(&mut OperatorSession<Io>, &RestartTarget),
    ) -> Result<(), String> {
        let (identity, generation) = match self.restart_target_skip(core, target) {
            Ok(run) => run,
            Err(reason) => {
                self.sync.clear_restart_badge(&target.profile);
                return Err(reason.to_string());
            }
        };
        if self.admit.contains(&target.profile) {
            return Err("start already queued".to_string());
        }
        after_check(core, target);
        let stopped = core.play().is_some_and(|play| {
            play.script_stop_if_identity_generation(&target.profile, &identity, generation)
        });
        if !stopped {
            self.sync.clear_restart_badge(&target.profile);
            return Err("not running".to_string());
        }
        self.queue_pending_restart_settings(core, &target.profile, target.selection.clone())
    }

    fn restart_target_skip<Io>(
        &self,
        core: &OperatorSession<Io>,
        target: &RestartTarget,
    ) -> Result<(String, u64), &'static str> {
        let profile = &target.profile;
        let generation = self.restart_target_generation(core, target)?;
        let run_identity = self.restart_target_source_identity(core, target)?;
        let (has_arm, logged_out) = arm_flags(core, profile);
        if !has_arm || logged_out {
            return Err("logged out");
        }
        self.restart_target_assignment_matches(core, target, &run_identity)?;
        self.restart_settings_pending(core, target)?;
        Ok((run_identity, generation))
    }

    fn restart_target_generation<Io>(
        &self,
        core: &OperatorSession<Io>,
        target: &RestartTarget,
    ) -> Result<u64, &'static str> {
        let profile = &target.profile;
        if !wall_member(core, profile) {
            return Err("not loaded");
        }
        let Some(play) = core.play() else {
            return Err("not running");
        };
        let Some(generation) = play.script_runtime_generation(profile) else {
            return Err("not running");
        };
        if !matches!(
            play.script_state(profile),
            script::RunState::Running | script::RunState::Paused
        ) {
            return Err("not running");
        }
        Ok(generation)
    }

    fn restart_target_source_identity<Io>(
        &self,
        core: &OperatorSession<Io>,
        target: &RestartTarget,
    ) -> Result<String, &'static str> {
        let profile = &target.profile;
        let Some(play) = core.play() else {
            return Err("not running");
        };
        let Some(run_identity) = play.script_source_identity(profile) else {
            return Err("different script");
        };
        Ok(run_identity)
    }

    fn restart_target_assignment_matches<Io>(
        &self,
        core: &OperatorSession<Io>,
        target: &RestartTarget,
        run_identity: &str,
    ) -> Result<(), &'static str> {
        let profile = &target.profile;
        let Some(assignment) = Self::assignment(core, profile) else {
            return Err("reassigned");
        };
        if sel_from_assignment(&assignment).as_ref() != Some(&target.selection) {
            return Err("reassigned");
        }
        let identity = vault::assignment_key(&assignment.source_kind, &assignment.identity);
        if run_identity != identity {
            return Err("different script");
        }
        Ok(())
    }

    fn restart_settings_pending<Io>(
        &self,
        core: &OperatorSession<Io>,
        target: &RestartTarget,
    ) -> Result<(), &'static str> {
        let profile = &target.profile;
        let Some(play) = core.play() else {
            return Err("not running");
        };
        let status = play.script_native_status(profile);
        if let Some(status) = status.as_deref() {
            if play.script_native_run(profile) != Some(status.run)
                || !matches!(target.selection, script::ScriptSel::Compiled(id) if id == status.card)
            {
                return Err("different script");
            }
            if status
                .pending_settings
                .is_none_or(|pending| pending <= status.active_settings)
            {
                return Err("settings no longer pending");
            }
        }
        if !self.sync.restart_target_is_current(
            profile,
            &target.selection,
            target.generation,
            status.as_deref().map(|status| status.active_settings),
            status.as_deref().and_then(|status| status.pending_settings),
        ) {
            return Err("settings no longer pending");
        }
        Ok(())
    }
    #[cfg(any(feature = "js", feature = "luau"))]
    /// A present operator bag for this card, preserving absent versus empty.
    fn operator_overrides_for(
        &self,
        source: script::ScriptSource,
        card_name: &str,
    ) -> Option<Arc<Map<String, Value>>> {
        self.operator_settings.as_ref()?.card(source, card_name)
    }
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) fn loaded_settings_context(
        &self,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Option<(&[script::SettingDef], &Path, &str)> {
        #[cfg(feature = "luau")]
        if is_luau_identity(source, lookup) {
            let card = self.luau.card(lookup)?;
            return Some((
                card.manifest().settings_schema(),
                card.path(),
                card.identity(),
            ));
        }
        #[cfg(feature = "js")]
        {
            let card = self.js.get(source, lookup)?;
            Some((&card.settings_schema, &card.path, card.name.as_str()))
        }
        #[cfg(not(feature = "js"))]
        {
            let _ = (source, lookup);
            None
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// What a Start receives: schema defaults, profile overrides, then inject.
    pub fn merged_profile_bag<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
        source: CardSource,
        name: &str,
        path: &Path,
        schema: SchemaRef<'_>,
    ) -> Map<String, Value> {
        let key = script::card_identity_key(source.to_script(), path, name);
        let overrides = self.current_setting_bag(core, profile, &key);
        self.run_bag(core, profile, schema.defs(), &overrides)
    }

    /// The bag a run on `profile` receives on every path: the card's merged
    /// parameters, then profile-global settings unless the inject names its own.
    /// The isolate replaces both bags on each post, so a card-only bag would
    /// wipe the clue duel partner from a running script.
    pub(super) fn run_bag<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
        schema: &[script::SettingDef],
        overrides: &Map<String, Value>,
    ) -> Map<String, Value> {
        let partner = core
            .settings_for_edit(profile)
            .map_or("", |settings| settings.clue_duel_partner.as_str());
        self.run_bag_with(schema, overrides, partner)
    }

    /// [`Self::run_bag`] with the profile's global partner given.
    pub(super) fn run_bag_with(
        &self,
        schema: &[script::SettingDef],
        overrides: &Map<String, Value>,
        partner: &str,
    ) -> Map<String, Value> {
        let mut bag = script::merge_bag(schema, overrides, self.inject.as_ref());
        let injected = self
            .inject
            .as_ref()
            .is_some_and(|inject| inject.contains_key(script::CLUE_DUEL_PARTNER));
        let partner = partner.trim();
        if !injected && !partner.is_empty() {
            bag.insert(
                script::CLUE_DUEL_PARTNER.into(),
                Value::String(partner.into()),
            );
        }
        bag
    }

    /// The bag a live run of `profile` holds once `settings` are saved, for a save
    /// that changes a global setting (frozen scripts read it at each crossing). `None`
    /// when no run of the profile's assigned card is live.
    pub fn profile_save_live<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
        settings: &vault::ProfileSettings,
    ) -> Option<LiveSettings> {
        let assignment = settings.script_assignment.as_ref()?;
        let key = assignment.key();
        let (identity, generation) = live_fence(core, profile, &key)?;
        let (schema, overrides) = match sel_from_assignment(assignment)? {
            #[cfg(any(feature = "js", feature = "luau"))]
            script::ScriptSel::Loaded(source, lookup) => {
                let (schema, _, _) = self.loaded_settings_context(source, &lookup)?;
                (
                    schema,
                    settings
                        .script_settings
                        .get(&key)
                        .cloned()
                        .unwrap_or_default(),
                )
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            script::ScriptSel::Loaded(..) => return None,
            script::ScriptSel::Compiled(id) => {
                let card = script::compiled_card(id)?;
                let values = match settings.script_settings.get(&key) {
                    Some(entry) => {
                        let (version, values) = vault::CompiledSettingsRecord::view(entry).ok()?;
                        if !card.reads_saved_schema(version) {
                            return None;
                        }
                        values.clone()
                    }
                    None => Map::new(),
                };
                ((card.schema)(), values)
            }
        };
        Some(LiveSettings {
            identity,
            generation,
            run: core.play().and_then(|play| play.script_native_run(profile)),
            bag: Arc::new(self.run_bag_with(schema, &overrides, &settings.clue_duel_partner)),
            prepared: None,
        })
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// The root-wide operator bag for a card without a focused profile. `name` is the
    /// key overrides are saved under: the card's [`LoadedCard::legacy_lookup_name`].
    pub fn operator_bag(
        &self,
        source: CardSource,
        name: &str,
        schema: SchemaRef<'_>,
    ) -> Map<String, Value> {
        let overrides = self.operator_overrides_for(source.to_script(), name);
        let empty = Map::new();
        script::merge_bag(
            schema.defs(),
            overrides.as_deref().unwrap_or(&empty),
            self.inject.as_ref(),
        )
    }
    /// The merged settings bag for a Browse selection.
    pub fn merged_selection_bag<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: Option<&str>,
        selection: &ScriptChoice,
    ) -> Result<Map<String, Value>, String> {
        match selection.as_script() {
            script::ScriptSel::Compiled(id) => {
                self.compiled_edit_bag(core, profile, CompiledCardId::from_script(*id))
            }
            #[cfg(any(feature = "js", feature = "luau"))]
            script::ScriptSel::Loaded(source, lookup) => {
                let card = self
                    .browse_card(selection)
                    .ok_or_else(|| "parameters unavailable".to_string())?;
                let path = card
                    .settings_path()
                    .ok_or_else(|| "parameters unavailable".to_string())?;
                let name = if card.kind() == CardRuntime::Luau {
                    lookup.as_str()
                } else {
                    card.name()
                };
                let schema = card.schema();
                let overrides = match profile {
                    Some(profile) => {
                        let key = script::card_identity_key(*source, path, name);
                        self.current_setting_bag(core, profile, &key)
                    }
                    None => self
                        .operator_overrides_for(*source, name)
                        .map_or_else(Map::new, |values| values.as_ref().clone()),
                };
                Ok(match profile {
                    Some(profile) => self.run_bag(core, profile, schema.defs(), &overrides),
                    None => script::merge_bag(schema.defs(), &overrides, self.inject.as_ref()),
                })
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            script::ScriptSel::Loaded(..) => Err("parameters unavailable".into()),
        }
    }

    /// Read one setting from its durable profile or operator bag, with schema
    /// defaults applied but no staged writes or scenario injection.
    pub(crate) fn durable_setting_value<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: Option<&str>,
        selection: &ScriptChoice,
        field: &str,
    ) -> Option<Value> {
        match selection.as_script() {
            #[cfg(any(feature = "js", feature = "luau"))]
            script::ScriptSel::Loaded(source, lookup) => {
                let (schema, path, card_name) = self.loaded_settings_context(*source, lookup)?;
                let identity = script::card_identity_key(*source, path, card_name);
                let overrides = match profile {
                    Some(profile) => core
                        .durable_profile(profile)?
                        .settings
                        .script_settings
                        .get(&identity)
                        .cloned()
                        .unwrap_or_default(),
                    None => self
                        .operator_settings
                        .as_ref()
                        .map_or_else(Map::new, |settings| settings.overrides(*source, card_name)),
                };
                script::merge_bag(schema, &overrides, None)
                    .get(field)
                    .cloned()
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            script::ScriptSel::Loaded(..) => None,
            script::ScriptSel::Compiled(id) => {
                let profile = profile?;
                let card = script::compiled_card(*id)?;
                let row = core.durable_profile(profile)?;
                let identity = script::compiled_identity_key(*id);
                let overrides = match row.settings.script_settings.get(&identity) {
                    Some(entry) => {
                        let (version, values) = vault::CompiledSettingsRecord::view(entry).ok()?;
                        if !card.reads_saved_schema(version) {
                            return None;
                        }
                        values.clone()
                    }
                    None => Map::new(),
                };
                script::merge_bag((card.schema)(), &overrides, None)
                    .get(field)
                    .cloned()
            }
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// Set one typed parameter on `profile`'s bag for a card. The matching run (same
    /// card identity and generation) receives the merged bag only once the write is
    /// durable; the result arrives as a [`SettingsWrite`]. A prepared bulk sync from
    /// this profile is dropped: its snapshot no longer matches.
    pub(crate) fn set_profile_setting<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        source: CardSource,
        setting: SettingRef<'_>,
        value: Value,
    ) -> Result<OperationId, String> {
        let SettingRef { name, path, id } = setting;
        let source = source.to_script();
        let lookup = lookup_name(source, name, path);
        let setting_type = self
            .setting_context(source, &lookup, id)
            .ok_or_else(|| "parameters unavailable".to_string())?;
        self.validate_manifest_setting_value(core, source, &lookup, id, &value)?;
        let key = script::card_identity_key(source, path, name);
        let mut bag = self.current_setting_bag(core, profile, &key);
        let value = match setting_type {
            Some(ty) => script::coerce_setting_value(&ty, &value),
            None => value,
        };
        bag.insert(id.to_string(), value);
        let live = self.live_settings(core, profile, &key, CardLookup { source, name, path }, &bag);
        let result = self.upsert_profile_settings(
            core,
            profile,
            ArmMirror::script_settings(key.clone(), live),
            "parameter edit",
            |settings| {
                settings.script_settings.insert(key.clone(), bag);
            },
        );
        if let Ok(op) = result.as_ref() {
            self.track_settings_card(*op, script::ScriptSel::Loaded(source, lookup), name);
            self.sync.source_edited(profile, &key);
            self.clear_notice();
        }
        result
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn setting_context(
        &self,
        source: script::ScriptSource,
        lookup: &str,
        id: &str,
    ) -> Option<Option<String>> {
        let (schema, _, _) = self.loaded_settings_context(source, lookup)?;
        Some(
            schema
                .iter()
                .find(|setting| setting.id == id)
                .map(|setting| setting.ty.clone()),
        )
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) fn current_setting_bag<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
        key: &str,
    ) -> Map<String, Value> {
        core.vault()
            .and_then(|v| v.get(profile))
            .and_then(|p| p.settings.script_settings.get(key).cloned())
            .unwrap_or_default()
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// The run of card `key` on `profile` a parameter write is for, with
    /// the bag it would receive; `None` when no run of that card exists.
    fn live_settings<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
        key: &str,
        lookup: CardLookup<'_>,
        overrides: &Map<String, Value>,
    ) -> Option<LiveSettings> {
        let CardLookup { source, name, path } = lookup;
        let (identity, generation) = live_fence(core, profile, key)?;
        let lookup = lookup_name(source, name, path);
        let schema = self
            .loaded_settings_context(source, &lookup)
            .map_or(&[][..], |(schema, _, _)| schema);
        let bag = self.run_bag(core, profile, schema, overrides);
        Some(LiveSettings {
            identity,
            generation,
            run: None,
            bag: Arc::new(bag),
            prepared: None,
        })
    }
}
