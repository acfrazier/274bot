//! Bind one selection into a frozen [`ServerProfile`]: archives, login key,
//! navigation, then the client session binding, in that order.

use super::archives::read_archives;
use super::game_data::attach_game_data;
use super::nav::{load_nav, LoadedNav};
use super::*;
use crate::cache::CachePreparation;
use api::host_log;
use api::hostlog::{Category, Level};

pub(super) fn bind_with_cache(
    selection: &ProfileSelection,
    observer: &ProfileProgressObserver,
    resource_root: Option<&Path>,
    runtime: bool,
    runtime_cache: Option<Arc<client_adapter::unpack::PreparedRuntimeCache>>,
) -> Result<Arc<ServerProfile>, String> {
    let cache_dir = runtime_cache
        .as_ref()
        .map_or(selection.cache_dir.as_path(), |p| p.jag_dir.as_path());
    let unpack_dir = runtime_cache
        .as_ref()
        .map_or(selection.unpack_dir.as_path(), |p| p.unpack_root());
    let cache_preparation = if runtime_cache.is_none() {
        Some(crate::cache::prepare(
            cache_dir,
            unpack_dir,
            selection.transport(),
            &selection.asset_host,
            selection.asset_port,
            observer,
        ))
    } else {
        None
    };
    let archives = read_archives(cache_dir, cache_preparation.as_ref(), observer)?;
    let cache_id = runtime_cache.as_ref().map_or_else(
        || archives.version.expect("versionlist is a required archive"),
        |prepared| prepared.identity.content_id_hex(),
    );
    let rsa = login_key(selection)?;
    let (nav_pack, nav_flags) = nav_pack_paths(selection, resource_root);
    let loaded = load_nav(&nav_pack, observer)?;
    if runtime && loaded.world.is_some() {
        host_log!(
            stderr;
            Category::Lifecycle,
            Level::Info,
            "navigation source: {}",
            nav_pack.display()
        );
    }
    let availability = cache_availability(runtime_cache.as_deref(), cache_preparation);
    let binding = client_session(
        selection,
        runtime_cache.as_deref(),
        archives.crcs,
        cache_id,
        rsa,
    )?;
    let (game_data, game_data_status) = attach_game_data(selection, runtime)?;
    if runtime && !game_data_status.is_attached() {
        host_log!(
            stderr;
            Category::Lifecycle,
            Level::Warn,
            "generated game data unavailable ({}): {}",
            game_data_status.reason(),
            game_data_status.detail()
        );
    }
    Ok(server_profile(
        selection,
        ProfileParts {
            runtime_cache,
            cache: availability,
            client: binding,
            game_data,
            game_data_status,
            nav_pack,
            nav_flags,
            loaded,
        },
    ))
}

/// What a bind assembled, handed to [`server_profile`].
struct ProfileParts {
    runtime_cache: Option<Arc<client_adapter::unpack::PreparedRuntimeCache>>,
    cache: CacheAvailability,
    client: Arc<ClientSessionProfile>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    game_data_status: GameDataStatus,
    nav_pack: PathBuf,
    nav_flags: PathBuf,
    loaded: LoadedNav,
}

fn server_profile(selection: &ProfileSelection, parts: ProfileParts) -> Arc<ServerProfile> {
    let ProfileParts {
        runtime_cache,
        cache,
        client,
        game_data,
        game_data_status,
        nav_pack,
        nav_flags,
        loaded,
    } = parts;
    Arc::new(ServerProfile {
        profile: selection.profile.clone(),
        class: selection.class,
        client,
        cache,
        runtime_cache,
        game_data,
        game_data_status,
        nav_pack,
        nav_flags,
        nav_load: loaded.counters,
        world: SharedWorld(loaded.world),
        reach: loaded.reach,
        canlight: loaded.canlight,
        nav: loaded.availability,
        content_dir: selection.content_dir.clone(),
        vault_path: selection.vault_path.clone(),
        state_root: selection.state_root.clone(),
        catalog_root: selection.catalog_root.clone(),
        world_members: selection.world_members.clone(),
        public_worlds: selection.public_worlds.clone(),
    })
}

/// The login RSA key of `selection`: an explicit key, or the profile's own.
fn login_key(selection: &ProfileSelection) -> Result<(String, String), String> {
    if let Some(modulus) = &selection.rsa_modulus {
        Ok((
            modulus.clone(),
            selection
                .rsa_exponent
                .clone()
                .unwrap_or_else(|| client_adapter::JAVA_LOGIN_RSAE.into()),
        ))
    } else if selection.rsa_exponent.is_some() {
        Err("LOGIN_RSAE requires LOGIN_RSAN on an explicit server profile".into())
    } else {
        match &selection.profile.login_key {
            LoginKey::Named(_) => Ok((
                client_adapter::PROD_LOGIN_RSAN.into(),
                client_adapter::PROD_LOGIN_RSAE.into(),
            )),
            LoginKey::Inline { modulus, exponent } => Ok((modulus.clone(), exponent.clone())),
            LoginKey::EngineDir { .. } => {
                let pem = selection.engine_dir.join("data/config/private.pem");
                client_adapter::login_rsa::rsa_from_pkcs1_pem_file(&pem).map_err(|error| {
                    format!(
                        "profile RSA {}: {error}; configure the selected profile or LOGIN_RSAN/E",
                        pem.display()
                    )
                })
            }
        }
    }
}

/// The navigation pack and its flags file: the install's pack when the
/// selection did not override it.
fn nav_pack_paths(
    selection: &ProfileSelection,
    resource_root: Option<&Path>,
) -> (PathBuf, PathBuf) {
    let nav_pack = if selection.nav_pack_overridden {
        selection.nav_pack.clone()
    } else {
        resource_root
            .map(|root| {
                root.join(artifact_layout(selection.revision().as_i32() as u16).relative_pack)
            })
            .filter(|path| path.is_file())
            .unwrap_or_else(|| selection.nav_pack.clone())
    };
    let nav_flags = if selection.nav_flags_overridden {
        selection.nav_flags.clone()
    } else {
        nav_pack.with_extension("navflags")
    };
    (nav_pack, nav_flags)
}

fn cache_availability(
    runtime_cache: Option<&client_adapter::unpack::PreparedRuntimeCache>,
    preparation: Option<CachePreparation>,
) -> CacheAvailability {
    if let Some(p) = runtime_cache {
        CacheAvailability::Ready {
            version: p.version.clone(),
            published: true,
            source: if p.source == "update-server" {
                "update-server"
            } else {
                "local-store"
            },
        }
    } else {
        preparation
            .expect("non-runtime cache preparation")
            .availability
    }
}

/// The client session binding: the frozen connection and resource config.
fn client_session(
    selection: &ProfileSelection,
    runtime_cache: Option<&client_adapter::unpack::PreparedRuntimeCache>,
    crcs: [i32; 9],
    cache_id: String,
    (rsa_modulus, rsa_exponent): (String, String),
) -> Result<Arc<ClientSessionProfile>, String> {
    let cache_dir = runtime_cache.map_or(selection.cache_dir.as_path(), |p| p.jag_dir.as_path());
    let unpack_dir = runtime_cache.map_or(selection.unpack_dir.as_path(), |p| p.unpack_root());
    Ok(Arc::new(ClientSessionProfile::new(ClientSessionConfig {
        revision: client_adapter::convert::to_client_revision(selection.revision()),
        transport: client_adapter::convert::to_client_transport(selection.transport()),
        game_host: selection.game_host.clone(),
        game_port: selection.game_port,
        asset_host: selection.asset_host.clone(),
        asset_port: selection.asset_port,
        cache_dir: cache_dir.to_path_buf(),
        unpack_dir: unpack_dir.to_path_buf(),
        rsa_modulus,
        rsa_exponent,
        expected_crc: Some(crcs),
        content_id: cache_id,
        file_store_dir: runtime_cache.and_then(|p| p.store_dir.clone()),
        ondemand_persist_dir: runtime_cache.map(|p| p.persist_dir.clone()),
        map_archive: runtime_cache.map(|p| Arc::clone(&p.map_archive)),
    })?))
}
