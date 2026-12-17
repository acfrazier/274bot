//! CI-enforced navigation planner contract boundary and shrinking ratchet.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use nav_planner::test_support::source_scan::scan_workspace_paths;
use serde::{Deserialize, Serialize};

const BASELINE_REL: &str = "tools/architecture/nav-contract-baseline.json";
const PRODUCERS: [&str; 2] = ["nav-planner", "nav-bake"];

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Baseline {
    schema_version: u32,
    crates: BTreeMap<String, CrateBaseline>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct CrateBaseline {
    count: usize,
    entries: Vec<(String, String)>,
}

#[derive(Clone, Copy)]
enum RatchetAction {
    Exact,
    Shrink,
    Grow,
}

fn is_contract_path(path: &str) -> bool {
    path == "nav_planner::contract"
        || path
            .strip_prefix("nav_planner::contract")
            .is_some_and(|suffix| suffix.starts_with("::"))
}

fn is_test_source(file: &Path) -> bool {
    let name = file
        .file_name()
        .and_then(|part| part.to_str())
        .unwrap_or_default();
    name == "tests.rs"
        || name == "test_support.rs"
        || name.ends_with("_tests.rs")
        || name.ends_with("_test.rs")
        || file
            .components()
            .any(|part| matches!(part.as_os_str().to_str(), Some("tests" | "test_support")))
}

fn is_boundary_source(file: &Path) -> bool {
    if is_test_source(file) {
        return false;
    }
    let mut components = file.components();
    let Some(area) = components.next().and_then(|part| part.as_os_str().to_str()) else {
        return false;
    };
    if !matches!(area, "crates" | "tools") || components.next().is_none() {
        return false;
    }
    matches!(
        components.next().and_then(|part| part.as_os_str().to_str()),
        Some("src" | "build.rs")
    )
}

fn normalized_rel_path(file: &Path) -> String {
    file.to_string_lossy().replace('\\', "/")
}

fn package_identity(file: &Path) -> Option<(String, String)> {
    let mut components = file.components();
    let area = components.next()?.as_os_str().to_str()?;
    if !matches!(area, "crates" | "tools") {
        return None;
    }
    let package = components.next()?.as_os_str().to_str()?;
    if area == "crates" && PRODUCERS.contains(&package) {
        return None;
    }
    Some((area.to_owned(), package.to_owned()))
}

fn workspace_packages(root: &Path) -> BTreeMap<String, String> {
    let mut packages = BTreeMap::new();
    for area in ["crates", "tools"] {
        for entry in fs::read_dir(root.join(area)).expect("workspace package directory") {
            let entry = entry.expect("workspace package directory entry");
            if !entry.path().join("Cargo.toml").is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if area == "crates" && PRODUCERS.contains(&name.as_str()) {
                continue;
            }
            packages.insert(name, area.to_owned());
        }
    }
    packages
}

fn current_baseline(root: &Path) -> Result<Baseline, String> {
    let paths = scan_workspace_paths(root, "nav_planner")
        .map_err(|findings| format!("workspace source scan failed: {findings:#?}"))?;
    let mut grouped: BTreeMap<String, BTreeSet<(String, String)>> = workspace_packages(root)
        .into_keys()
        .map(|name| (name, BTreeSet::new()))
        .collect();
    for path in paths {
        if !is_boundary_source(&path.file) || is_contract_path(&path.path) {
            continue;
        }
        let Some((_, name)) = package_identity(&path.file) else {
            continue;
        };
        let entries = grouped.get_mut(&name).ok_or_else(|| {
            format!(
                "unclassified consumer crate {name} in {}",
                path.file.display()
            )
        })?;
        entries.insert((normalized_rel_path(&path.file), path.path));
    }
    let crates = grouped
        .into_iter()
        .map(|(name, entries)| {
            let entries: Vec<_> = entries.into_iter().collect();
            let count = entries.len();
            (name, CrateBaseline { count, entries })
        })
        .collect();
    Ok(Baseline {
        schema_version: 1,
        crates,
    })
}

fn validate_baseline(baseline: &Baseline) -> Result<(), String> {
    if baseline.schema_version != 1 {
        return Err(format!(
            "unsupported baseline schema {}",
            baseline.schema_version
        ));
    }
    for (name, body) in &baseline.crates {
        if body.count != body.entries.len() {
            return Err(format!("baseline count mismatch for {name}"));
        }
        if !body.entries.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(format!(
                "baseline entries are not strictly sorted for {name}"
            ));
        }
    }
    Ok(())
}

fn read_baseline(path: &Path) -> Result<Baseline, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let baseline: Baseline = serde_json::from_str(&text)
        .map_err(|error| format!("invalid baseline {}: {error}", path.display()))?;
    validate_baseline(&baseline)?;
    Ok(baseline)
}

fn write_baseline(path: &Path, baseline: &Baseline) {
    let mut text = serde_json::to_string_pretty(baseline).expect("serialize baseline");
    text.push('\n');
    fs::write(path, text).expect("write baseline");
}

fn entry_set(baseline: &Baseline) -> BTreeSet<(String, String, String)> {
    baseline
        .crates
        .iter()
        .flat_map(|(name, body)| {
            body.entries
                .iter()
                .map(move |(file, path)| (name.clone(), file.clone(), path.clone()))
        })
        .collect()
}

fn format_entries(entries: &BTreeSet<(String, String, String)>) -> Vec<String> {
    entries
        .iter()
        .map(|(name, file, path)| format!("{name} {file}: {path}"))
        .collect()
}

fn ratchet_action(previous: &Baseline, current: &Baseline) -> RatchetAction {
    let previous_entries = entry_set(previous);
    let current_entries = entry_set(current);
    let added = !current_entries.is_subset(&previous_entries);
    let removed = !previous_entries.is_subset(&current_entries);
    let added_crates = current
        .crates
        .iter()
        .any(|(name, body)| !previous.crates.contains_key(name) && body.count > 0);
    if added || added_crates {
        RatchetAction::Grow
    } else if removed {
        RatchetAction::Shrink
    } else {
        RatchetAction::Exact
    }
}

fn assert_exact(previous: &Baseline, current: &Baseline) {
    if previous == current {
        return;
    }
    let previous_entries = entry_set(previous);
    let current_entries = entry_set(current);
    let added = format_entries(
        &current_entries
            .difference(&previous_entries)
            .cloned()
            .collect(),
    );
    let stale = format_entries(
        &previous_entries
            .difference(&current_entries)
            .cloned()
            .collect(),
    );
    panic!(
        "navigation contract boundary changed; new unlisted entries: {added:?}; stale baseline entries: {stale:?}"
    );
}

fn bless_previous(path: &Path, current: &Baseline) {
    if !path.exists() {
        write_baseline(path, current);
        println!(
            "generated initial navigation contract baseline at {}",
            path.display()
        );
        return;
    }
    let previous = read_baseline(path).expect("valid navigation contract baseline");
    assert!(
        !matches!(ratchet_action(&previous, current), RatchetAction::Grow),
        "refusing to bless navigation contract boundary growth; remove the new raw internal reference or edit the baseline by hand"
    );
    write_baseline(path, current);
}

fn bless_requested() -> bool {
    match env::var("NAV_CONTRACT_BLESS") {
        Ok(value) => {
            assert_eq!(value, "1", "NAV_CONTRACT_BLESS supports only the value 1");
            true
        }
        Err(env::VarError::NotPresent) => false,
        Err(error) => panic!("cannot read NAV_CONTRACT_BLESS: {error}"),
    }
}

#[test]
fn navigation_contract_boundary_matches_the_shrinking_ratchet() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .ancestors()
        .nth(2)
        .expect("nav-planner is below the workspace crates directory");
    let current = current_baseline(root).unwrap_or_else(|error| panic!("{error}"));
    let script_raw: Vec<_> = current
        .crates
        .get("script")
        .into_iter()
        .flat_map(|body| &body.entries)
        .filter(|(file, _)| file.starts_with("crates/script/src/"))
        .collect();
    assert!(
        script_raw.is_empty(),
        "crates/script/src must use only nav_planner::contract; raw internal references: {script_raw:#?}"
    );
    let baseline_path = root.join(BASELINE_REL);
    if bless_requested() {
        bless_previous(&baseline_path, &current);
    } else {
        let previous = read_baseline(&baseline_path).unwrap_or_else(|error| {
            panic!("{error}; generate or ratchet the baseline with NAV_CONTRACT_BLESS=1")
        });
        assert_exact(&previous, &current);
    }
}
