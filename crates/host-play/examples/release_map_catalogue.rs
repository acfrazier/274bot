use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use client_adapter::ClientRevision;
use host_play::walk_map::{Catalogue, Search};
use nav_planner::map::formats::ShippedCatalogue;
use nav_planner::world::NavWorld;

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))
}

fn client_revision(revision: u16) -> Result<ClientRevision, String> {
    match revision {
        274 => Ok(ClientRevision::R274),
        289 => Ok(ClientRevision::R289),
        377 => Ok(ClientRevision::R377),
        _ => Err(format!(
            "unsupported revision {revision}; use 274, 289 or 377"
        )),
    }
}

fn load_description(base: &Path, revision: u16) -> Result<ShippedCatalogue, String> {
    let map_root = base.join(format!("map/{revision}"));
    let description_path = map_root.join(host_play::map_cache::SHIPPED_CATALOGUE_NAME);
    let description: ShippedCatalogue = serde_json::from_slice(&read_file(&description_path)?)
        .map_err(|error| format!("decode shipped catalogue description: {error}"))?;
    if description.identity.revision != revision {
        return Err(format!(
            "expected revision {revision}, found {}",
            description.identity.revision
        ));
    }
    description
        .validate()
        .map_err(|error| format!("validate shipped catalogue description: {error}"))?;
    Ok(description)
}

fn load_client(
    base: &Path,
    revision: u16,
    description: &ShippedCatalogue,
) -> Result<Arc<nav_planner::map::formats::ClientPois>, String> {
    let catalogue_dir = base
        .join(format!("map/{revision}"))
        .join("catalogues")
        .join(description.key.0.to_string());
    let manifest = description
        .read_manifest(&read_file(&catalogue_dir.join("manifest.json"))?)
        .map_err(|error| format!("read shipped catalogue manifest: {error}"))?;
    let client = manifest
        .read_payload(&read_file(&catalogue_dir.join("client-pois.json"))?)
        .map_err(|error| format!("read client POIs: {error}"))?;
    Ok(Arc::new(client))
}

fn run_searches(
    catalogue: &Catalogue,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let mut searches = serde_json::Map::new();
    let mut search = Search::default();
    for query in ["bank", "lum", "Nulo", "Cook"] {
        search
            .update(catalogue, query)
            .map_err(|error| format!("search {query:?}: {error}"))?;
        let hits = search.results().len();
        if hits == 0 {
            return Err(format!("search {query:?} has no results"));
        }
        searches.insert(query.into(), serde_json::json!(hits));
    }
    Ok(searches)
}

fn check(base: &Path, revision: u16) -> Result<serde_json::Value, String> {
    let selected = client_revision(revision)?;
    let pack = base.join(format!("nav/{revision}/274bot.navpack"));
    let world = Arc::new(
        NavWorld::load_pack(&pack).map_err(|error| format!("load navigation pack: {error}"))?,
    );
    let services = Arc::new(
        host_play::load_navpois(&pack, &world)
            .map_err(|error| format!("decode service POIs: {error}"))?,
    );
    let description = load_description(base, revision)?;
    let client = load_client(base, revision, &description)?;
    let game_data = api::game_data::for_revision(selected)
        .map_err(|error| format!("load revision {revision} game data: {error}"))?;
    let catalogue = Catalogue::new(world, description.identity, Some(client), Some(services))
        .map_err(|error| format!("build map catalogue: {error}"))?
        .with_game_data(game_data)
        .map_err(|error| format!("name map catalogue: {error}"))?;
    let entries = catalogue.entries().len();
    if entries == 0 {
        return Err("map catalogue has no entries".into());
    }
    let searches = run_searches(&catalogue)?;
    Ok(serde_json::json!({
        "revision": revision,
        "entries": entries,
        "searches": searches,
    }))
}

fn parse_args(mut args: impl Iterator<Item = OsString>) -> Result<(PathBuf, u16), String> {
    let usage = "expected a staged package directory and optional --revision 274|289|377";
    let base = args.next().ok_or(usage)?;
    let revision = match args.next() {
        None => 289,
        Some(flag) if flag.to_str() == Some("--revision") => {
            let value = args.next().ok_or(usage)?;
            value
                .to_str()
                .and_then(|text| text.parse::<u16>().ok())
                .ok_or_else(|| format!("unsupported revision {value:?}; use 274, 289 or 377"))?
        }
        Some(_) => return Err(usage.into()),
    };
    if args.next().is_some() {
        return Err(usage.into());
    }
    Ok((PathBuf::from(base), revision))
}

fn main() -> ExitCode {
    let (base, revision) = match parse_args(env::args_os().skip(1)) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("FAIL: {error}");
            return ExitCode::FAILURE;
        }
    };
    match check(&base, revision) {
        Ok(receipt) => {
            println!("{receipt}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("FAIL: {error}");
            ExitCode::FAILURE
        }
    }
}
