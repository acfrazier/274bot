//! `--vector-models`: resolve the operator profile's cache, inject the local
//! model snapshot and run the NPC wireframe demo. No vault is opened.

use super::*;

pub(super) fn run_vector_models(args: &Args) -> Result<(), String> {
    let root = frontend_core::launch::StateRoot::new(
        frontend_core::scripts::paths::bot_home().join(".274bot"),
    );
    let permit =
        frontend_core::launch::acquire_instance_for(&root).map_err(|error| error.to_string())?;
    let service = permit.open_local_state(&root, frontend_core::prefs::StateFrontend::Tui);
    wait_for_server_roster(&service).map_err(|error| error.to_string())?;
    let mut launcher = frontend_core::launch::ProfileLauncher::legacy_local();
    launcher
        .configure(
            args.profile.duplicate(),
            frontend_core::launch::ProfileEnv::capture_with_root(root),
        )
        .map_err(|error| error.to_string())?;
    launcher.bind_local_state(Arc::clone(&service));
    let selection = launcher
        .selection(None)
        .map_err(|error| error.to_string())?;
    let cache_dir = selection.cache_dir();
    let unpack_dir = selection.unpack_dir();
    if let Err(reason) = crate::vector::model::boot_local_snapshot(cache_dir, unpack_dir) {
        eprintln!(
            "tui-play: continuing without a complete snapshot ({reason}); models not in the local cache will be skipped"
        );
    }
    let npcs = crate::vector::model::unpack_npcs(cache_dir)?;
    let catalog = crate::vector::model::load_curated(&npcs)?;
    catalog.eprint();
    if catalog.loaded.is_empty() {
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
        return Err(format!(
            "no NPC models decoded from {} (unpack {}){extra}",
            cache_dir.display(),
            unpack_dir.display()
        ));
    }
    crate::vector::run_model_demo(catalog.loaded)
}
