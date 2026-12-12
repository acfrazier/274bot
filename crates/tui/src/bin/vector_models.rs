//! `--vector-models`: resolve the operator profile's cache, inject the local
//! model snapshot and run the NPC wireframe demo. No vault is opened.

use super::*;

pub(super) fn run_vector_models(args: &Args) -> Result<(), String> {
    let VectorModelsSelection {
        cache_dir,
        unpack_dir,
        _launcher,
    } = vector_models_selection(args)?;
    if let Err(reason) = crate::vector::model::boot_local_snapshot(&cache_dir, &unpack_dir) {
        eprintln!(
            "tui-play: continuing without a complete snapshot ({reason}); models not in the local cache will be skipped"
        );
    }
    let npcs = crate::vector::model::unpack_npcs(&cache_dir)?;
    let catalog = crate::vector::model::load_curated(&npcs)?;
    catalog.eprint();
    if catalog.loaded.is_empty() {
        return Err(empty_catalog_error(&catalog, &cache_dir, &unpack_dir));
    }
    play_demo(args, crate::vector::DemoShow::models(catalog.loaded)?)
}

/// The operator profile's cache and unpack directories, with the launcher
/// that keeps the local state service alive until the demo finishes.
struct VectorModelsSelection {
    cache_dir: PathBuf,
    unpack_dir: PathBuf,
    _launcher: frontend_core::launch::ProfileLauncher,
}

fn vector_models_selection(args: &Args) -> Result<VectorModelsSelection, String> {
    let root = frontend_core::launch::StateRoot::new(
        frontend_core::scripts::paths::bot_home().join(".274bot"),
    );
    frontend_core::launch::check_state_root_format(&root).map_err(|error| error.to_string())?;
    let service = frontend_core::launch::LocalStateService::open_process_with(
        root.clone(),
        frontend_core::prefs::StateFrontend::Tui,
    );
    wait_for_server_roster(&service).map_err(|error| error.to_string())?;
    let mut launcher = frontend_core::launch::ProfileLauncher::legacy_local();
    launcher
        .configure(
            args.profile.duplicate(),
            frontend_core::launch::ProfileEnv::capture_with_root(root),
        )
        .map_err(|error| error.to_string())?;
    launcher.bind_local_state(service);
    let selection = launcher
        .selection(None)
        .map_err(|error| error.to_string())?;
    Ok(VectorModelsSelection {
        cache_dir: selection.cache_dir().to_path_buf(),
        unpack_dir: selection.unpack_dir().to_path_buf(),
        _launcher: launcher,
    })
}

fn empty_catalog_error(
    catalog: &crate::vector::model::CatalogLoad,
    cache_dir: &Path,
    unpack_dir: &Path,
) -> String {
    let skipped = catalog
        .skipped
        .iter()
        .map(|skip| format!("{} ({})", skip.name, skip.reason))
        .collect::<Vec<_>>()
        .join("; ");
    let extra = if skipped.is_empty() {
        String::new()
    } else {
        format!(": {skipped}")
    };
    format!(
        "no NPC models decoded from {} (unpack {}){extra}",
        cache_dir.display(),
        unpack_dir.display()
    )
}
