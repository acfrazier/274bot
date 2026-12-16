use super::*;
use std::path::Component;

fn normalized_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn validate_unpack_root(
    unpack_dir: &Path,
    engine_dir: &Path,
    content_dir: &Path,
) -> Result<(), String> {
    let unpack_dir_normalized = normalized_path(unpack_dir);
    for (label, root) in [("engine", engine_dir), ("content", content_dir)] {
        if root.as_os_str().is_empty() {
            continue;
        }
        let root_normalized = normalized_path(root);
        if unpack_dir_normalized.starts_with(&root_normalized) {
            return Err(format!(
                "unpack root {} is inside the selected {label} tree {}; use a 274bot data directory instead",
                unpack_dir.display(),
                root.display()
            ));
        }
    }
    Ok(())
}

impl ProfileOptions {
    /// Resolve inputs against a roster published by the local-state service.
    pub fn resolve_with_roster(
        &self,
        saved_revision: Option<u16>,
        env: &ProfileEnvironment,
        state_root: &crate::local_state::StateRoot,
        roster: &crate::local_state::ServerRoster,
    ) -> Result<ProfileSelection, String> {
        self.resolve_with_servers(saved_revision, env, state_root, roster.servers())
    }

    /// Resolve against the shipped preset catalog without saved-state access.
    /// Stateless harnesses use this; operator startup uses [`Self::resolve_with_roster`].
    pub fn resolve_preset(&self, saved_revision: Option<u16>) -> Result<ProfileSelection, String> {
        self.resolve_preset_with_env(saved_revision, &ProfileEnvironment::capture())
    }

    /// Resolve against the shipped preset catalog and an explicit environment.
    /// This does not load or replace the root's saved server roster.
    pub fn resolve_preset_with_env(
        &self,
        saved_revision: Option<u16>,
        env: &ProfileEnvironment,
    ) -> Result<ProfileSelection, String> {
        let home = env.home.clone().unwrap_or_default();
        self.resolve_with_servers(
            saved_revision,
            env,
            &crate::local_state::StateRoot::new(home.join(".274bot")),
            &crate::Servers::builtins(),
        )
    }

    fn resolve_with_servers(
        &self,
        saved_revision: Option<u16>,
        env: &ProfileEnvironment,
        state_root: &crate::local_state::StateRoot,
        servers: &crate::Servers,
    ) -> Result<ProfileSelection, String> {
        let requested = self.requested_profile_name(env, saved_revision)?;
        let mut profile = servers.resolve(&requested)?;
        self.check_revision_override(env, profile.revision)?;
        self.apply_endpoint_overrides(&mut profile)?;
        let transport = profile.client_transport();
        let class = profile_class(
            transport,
            profile.worlds.iter().map(|world| world.host.as_str()),
        );
        check_plaintext_tcp(transport, class, &profile)?;
        let first = profile.worlds.first().expect("validated nonempty roster");
        let game_host = first.host.clone();
        let game_port = first.port;
        let asset_host = first.asset_host.clone();
        let asset_port = first.asset_port;
        let revision = parse_revision(&profile.revision.to_string())?;
        let paths = self.resolve_paths(env, state_root.path(), &profile, class, revision)?;
        validate_unpack_root(&paths.unpack_dir, &paths.engine_dir, &paths.content_dir)?;
        let (world_members, public_worlds) =
            self.world_facts(&profile, class, transport, &paths.engine_dir);
        let supported_server = self.supported_server(&profile, class, &world_members);

        Ok(ProfileSelection {
            profile,
            class,
            game_host,
            game_port,
            asset_host,
            asset_port,
            engine_dir: paths.engine_dir,
            cache_dir: paths.cache_dir,
            unpack_dir: paths.unpack_dir,
            nav_pack: paths.nav_pack,
            nav_flags: paths.nav_flags,
            content_dir: paths.content_dir,
            vault_path: paths.vault_path,
            state_root: paths.state_root,
            catalog_root: paths.catalog_root,
            rsa_modulus: env.rsa_modulus.clone(),
            rsa_exponent: env.rsa_exponent.clone(),
            nav_pack_overridden: paths.nav_pack_overridden,
            nav_flags_overridden: paths.nav_flags_overridden,
            world_members,
            public_worlds,
            supported_server,
        })
    }

    /// The profile name the request selects: the CLI, then the environment,
    /// then the revision the request names, then the saved revision.
    fn requested_profile_name(
        &self,
        env: &ProfileEnvironment,
        saved_revision: Option<u16>,
    ) -> Result<String, String> {
        if env.legacy_target.is_some() {
            return Err("BOT_TARGET was removed; use BOT_SERVER_PROFILE or --profile".into());
        }
        if self.profile.is_some() && self.rs2b2t {
            return Err("--rs2b2t conflicts with --profile".into());
        }
        if let Some(name) = &self.profile {
            return Ok(name.clone());
        }
        if self.rs2b2t {
            return Ok("rs2b2t".into());
        }
        if let Some(name) = &env.profile {
            return Ok(name.clone());
        }
        match self.revision.as_deref() {
            Some(revision) => Ok(revision_profile_name(parse_revision(revision)?)),
            None => default_revision_profile_name(env, saved_revision),
        }
    }

    /// A `--revision` or `BOT_REVISION` override must agree with the selected profile.
    fn check_revision_override(
        &self,
        env: &ProfileEnvironment,
        profile_revision: u16,
    ) -> Result<(), String> {
        let cli_named = self.profile.is_some() || self.rs2b2t;
        let env_named = !cli_named && env.profile.is_some();
        let revision_override = if cli_named {
            self.revision.as_deref()
        } else if env_named {
            self.revision.as_deref().or(env.revision.as_deref())
        } else {
            None
        };
        if let Some(revision) = revision_override.map(parse_revision).transpose()? {
            if revision.as_i32() as u16 != profile_revision {
                return Err("--revision conflicts with the selected --profile".into());
            }
        }
        Ok(())
    }

    /// Applies `--host`, `--port`, `--asset-host` and `--http-port` to the selected roster.
    fn apply_endpoint_overrides(&self, profile: &mut LaunchProfile) -> Result<(), String> {
        let original_worlds = profile.worlds.clone();
        if profile.client_transport() == client_adapter::Transport::Wss
            && (self.host.is_some()
                || self.port.is_some()
                || self.asset_host.is_some()
                || self.http_port.is_some())
        {
            let game_host = self
                .host
                .as_deref()
                .unwrap_or(original_worlds[0].host.as_str());
            let game_port = self.port.unwrap_or(original_worlds[0].port);
            let chosen = original_worlds
                .iter()
                .find(|world| world.host == game_host && world.port == game_port)
                .ok_or("wss profiles connect only to worlds in their roster")?;
            if self
                .asset_host
                .as_deref()
                .is_some_and(|host| host != chosen.asset_host)
                || self.http_port.is_some_and(|port| port != chosen.asset_port)
            {
                return Err("wss asset overrides must match the selected roster world".into());
            }
            if let Some(index) = profile
                .worlds
                .iter()
                .position(|world| world.number == chosen.number)
            {
                profile.worlds.rotate_left(index);
            }
        } else {
            let world = profile
                .worlds
                .first_mut()
                .expect("validated nonempty roster");
            if let Some(host) = &self.host {
                world.host.clone_from(host);
            }
            if let Some(port) = self.port {
                world.port = port;
            }
            if let Some(host) = &self.asset_host {
                world.asset_host.clone_from(host);
            } else if self.host.is_some() {
                world.asset_host.clone_from(&world.host);
            }
            if let Some(port) = self.http_port {
                world.asset_port = port;
            }
        }
        Ok(())
    }

    /// Resolves the engine, unpack, cache, navigation, content, vault and state
    /// paths, anchored at the working directory when they are relative.
    fn resolve_paths(
        &self,
        env: &ProfileEnvironment,
        bot_dir: &Path,
        profile: &LaunchProfile,
        class: ProfileClass,
        revision: ClientRevision,
    ) -> Result<SelectedPaths, String> {
        let engine_dir = self.engine_dir_for(env, profile, class)?;
        let DataDirs {
            unpack_dir,
            cache_dir,
            nav_pack,
            nav_flags,
            nav_pack_overridden,
            nav_flags_overridden,
        } = self.data_dirs(env, bot_dir, revision);
        let content_dir = self
            .content_dir
            .clone()
            .unwrap_or_else(|| default_content_dir(engine_dir.as_ref()));
        #[cfg(feature = "test-support")]
        let vault_path = self
            .vault_path
            .clone()
            .unwrap_or_else(|| bot_dir.join(&profile.vault));
        #[cfg(not(feature = "test-support"))]
        let vault_path = bot_dir.join(&profile.vault);
        let working_dir = env
            .working_dir
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
            .map_err(|error| format!("profile working directory: {error}"))?;
        let anchor = |path: PathBuf| absolute_in(&working_dir, path);
        Ok(SelectedPaths {
            engine_dir: engine_dir.map(anchor).unwrap_or_default(),
            cache_dir: anchor(cache_dir),
            unpack_dir: anchor(unpack_dir),
            nav_pack: anchor(nav_pack),
            nav_flags: anchor(nav_flags),
            content_dir: anchor(content_dir),
            vault_path: anchor(vault_path),
            state_root: anchor(bot_dir.to_path_buf()),
            catalog_root: self
                .catalog_root
                .clone()
                .or_else(|| env.catalog_root.clone())
                .map(anchor),
            nav_pack_overridden,
            nav_flags_overridden,
        })
    }

    /// The engine directory from `--engine`, `ENGINE_DIR` or the saved login key.
    /// A local profile must have one.
    fn engine_dir_for(
        &self,
        env: &ProfileEnvironment,
        profile: &LaunchProfile,
        class: ProfileClass,
    ) -> Result<Option<PathBuf>, String> {
        let engine_dir = self
            .engine_dir
            .clone()
            .or_else(|| env.engine_dir.clone())
            .or_else(|| match &profile.login_key {
                LoginKey::EngineDir { engine_dir } => engine_dir.clone(),
                _ => None,
            });
        if class == ProfileClass::Local && engine_dir.is_none() {
            return Err(format!(
                "local profile {:?} needs an engine directory; set ENGINE_DIR, pass --engine, or configure login_key.engine_dir in the saved roster",
                profile.name
            ));
        }
        Ok(engine_dir)
    }

    /// The unpack, cache and navigation paths, before they are anchored.
    fn data_dirs(
        &self,
        env: &ProfileEnvironment,
        bot_dir: &Path,
        revision: ClientRevision,
    ) -> DataDirs {
        let unpack_name = match revision {
            ClientRevision::R274 => "unpack",
            ClientRevision::R289 => "unpack-289",
            ClientRevision::R377 => "unpack-377",
        };
        let nav_name = match revision {
            ClientRevision::R274 => "274bot.navpack",
            ClientRevision::R289 => "289/274bot.navpack",
            ClientRevision::R377 => "377/274bot.navpack",
        };
        let unpack_dir = self
            .unpack_dir
            .clone()
            .or_else(|| env.unpack_dir.clone())
            .unwrap_or_else(|| bot_dir.join(unpack_name));
        let cache_dir = self.cache_dir.clone().unwrap_or_else(|| unpack_dir.clone());
        let nav_pack_overridden = self.nav_pack.is_some() || env.nav_pack.is_some();
        let nav_flags_overridden = self.nav_flags.is_some() || env.nav_flags.is_some();
        let nav_pack = self
            .nav_pack
            .clone()
            .or_else(|| env.nav_pack.clone())
            .unwrap_or_else(|| bot_dir.join(nav_name));
        let nav_flags = self
            .nav_flags
            .clone()
            .or_else(|| env.nav_flags.clone())
            .unwrap_or_else(|| nav_pack.with_extension("navflags"));
        DataDirs {
            unpack_dir,
            cache_dir,
            nav_pack,
            nav_flags,
            nav_pack_overridden,
            nav_flags_overridden,
        }
    }

    /// The world membership fact and the public roster the selection carries.
    fn world_facts(
        &self,
        profile: &LaunchProfile,
        class: ProfileClass,
        transport: client_adapter::Transport,
        engine_dir: &Path,
    ) -> (WorldMembersFact, Option<Arc<PublicWorlds>>) {
        let guarded = (class == ProfileClass::Local)
            .then(|| parse_guarded_local_world(profile.revision, engine_dir))
            .flatten();
        let public_worlds = (transport == client_adapter::Transport::Wss)
            .then(|| Arc::new(profile.public_worlds()));
        let world_members = resolve_world_members(
            self.world_members,
            profile.members,
            guarded.as_ref(),
            public_worlds.as_deref(),
        );
        (world_members, public_worlds)
    }

    /// Whether this build supports the selected server: a local profile with no
    /// endpoint override, a bundled public roster, or a loopback local world.
    fn supported_server(
        &self,
        profile: &LaunchProfile,
        class: ProfileClass,
        world_members: &WorldMembersFact,
    ) -> bool {
        let transport = profile.client_transport();
        let endpoint_overridden = self.host.is_some()
            || self.port.is_some()
            || self.asset_host.is_some()
            || self.http_port.is_some();
        let bundled_wss_supported = transport == client_adapter::Transport::Wss
            && ((profile.name.eq_ignore_ascii_case("rs2b2t")
                && profile.revision == 289
                && matches!(
                    world_members,
                    WorldMembersFact::Known {
                        source: WorldMembersSource::Rs2b2tWorlds,
                        ..
                    }
                ))
                || (profile.name.eq_ignore_ascii_case("fr-r377-beta")
                    && profile.revision == 377
                    && matches!(
                        world_members,
                        WorldMembersFact::Known {
                            source: WorldMembersSource::FairyRingBetaWorlds,
                            ..
                        }
                    )));
        let first = profile.worlds.first().expect("validated nonempty roster");
        (matches!(
            profile.name.as_str(),
            "local-274" | "local-289" | "local-377"
        ) && class == ProfileClass::Local
            && !endpoint_overridden)
            || bundled_wss_supported
            || matching_local_world_supports_facts(
                profile.revision,
                &first.host,
                &first.asset_host,
                world_members,
            )
    }
}

/// The filesystem paths a selection resolves, anchored at the working directory.
struct SelectedPaths {
    engine_dir: PathBuf,
    cache_dir: PathBuf,
    unpack_dir: PathBuf,
    nav_pack: PathBuf,
    nav_flags: PathBuf,
    content_dir: PathBuf,
    vault_path: PathBuf,
    state_root: PathBuf,
    catalog_root: Option<PathBuf>,
    nav_pack_overridden: bool,
    nav_flags_overridden: bool,
}

/// The unpack, cache and navigation paths before they are anchored.
struct DataDirs {
    unpack_dir: PathBuf,
    cache_dir: PathBuf,
    nav_pack: PathBuf,
    nav_flags: PathBuf,
    nav_pack_overridden: bool,
    nav_flags_overridden: bool,
}

fn revision_profile_name(revision: ClientRevision) -> String {
    match revision {
        ClientRevision::R274 => "local-274".into(),
        ClientRevision::R289 => "local-289".into(),
        ClientRevision::R377 => "local-377".into(),
    }
}

/// The profile for the revision the environment or saved state names, else 274.
fn default_revision_profile_name(
    env: &ProfileEnvironment,
    saved_revision: Option<u16>,
) -> Result<String, String> {
    let revision = env
        .revision
        .as_deref()
        .map(parse_revision)
        .transpose()?
        .or_else(|| saved_revision.and_then(saved_client_revision));
    Ok(match revision {
        Some(ClientRevision::R289) => "local-289".into(),
        Some(ClientRevision::R377) => "local-377".into(),
        _ => "local-274".into(),
    })
}

fn saved_client_revision(revision: u16) -> Option<ClientRevision> {
    parse_revision(&revision.to_string()).ok()
}

fn check_plaintext_tcp(
    transport: client_adapter::Transport,
    class: ProfileClass,
    profile: &LaunchProfile,
) -> Result<(), String> {
    if transport == client_adapter::Transport::Tcp
        && class == ProfileClass::Remote
        && !profile.allow_plaintext_offhost
    {
        return Err(
            "non-loopback tcp requires allow_plaintext_offhost in the selected profile".into(),
        );
    }
    Ok(())
}

fn absolute_in(working_dir: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        working_dir.join(path)
    }
}

/// The content directory beside the engine's parent, or `./content` without an engine.
fn default_content_dir(engine_dir: Option<&PathBuf>) -> PathBuf {
    engine_dir
        .and_then(|engine_dir| engine_dir.parent())
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join("content")
}

struct GuardedLocalWorld {
    members: bool,
    path: PathBuf,
}

fn parse_guarded_local_world(revision: u16, engine_dir: &Path) -> Option<GuardedLocalWorld> {
    let path = engine_dir.join("data/config/world.json");
    let bytes = std::fs::read(&path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if value.get("engine")?.get("revision")?.as_u64()? != u64::from(revision) {
        return None;
    }
    let members = value.get("node")?.get("members")?.as_bool()?;
    Some(GuardedLocalWorld { members, path })
}

fn resolve_world_members(
    cli_explicit: Option<bool>,
    profile_members: Option<bool>,
    guarded: Option<&GuardedLocalWorld>,
    public_worlds: Option<&PublicWorlds>,
) -> WorldMembersFact {
    if let Some(members) = cli_explicit {
        return WorldMembersFact::Known {
            members,
            source: WorldMembersSource::ExplicitOverride,
        };
    }
    if profile_members == Some(true)
        && public_worlds.is_some_and(PublicWorlds::is_fairyring_beta_members_roster)
    {
        return WorldMembersFact::Known {
            members: true,
            source: WorldMembersSource::FairyRingBetaWorlds,
        };
    }
    if let Some(members) = profile_members {
        return WorldMembersFact::Known {
            members,
            source: WorldMembersSource::ExplicitOverride,
        };
    }
    if let Some(guarded) = guarded {
        return WorldMembersFact::Known {
            members: guarded.members,
            source: WorldMembersSource::LocalWorldJson {
                path: guarded.path.clone(),
            },
        };
    }
    if public_worlds.is_some_and(PublicWorlds::is_rs2b2t_members_roster) {
        return WorldMembersFact::Known {
            members: true,
            source: WorldMembersSource::Rs2b2tWorlds,
        };
    }
    WorldMembersFact::Unknown
}

fn matching_local_world_supports_facts(
    revision: u16,
    game_host: &str,
    asset_host: &str,
    world_members: &WorldMembersFact,
) -> bool {
    crate::is_loopback_host(game_host)
        && crate::is_loopback_host(asset_host)
        && matches!(
            world_members,
            WorldMembersFact::Known {
                source: WorldMembersSource::LocalWorldJson { .. },
                ..
            }
        )
        && matches!(revision, 274 | 289)
}
