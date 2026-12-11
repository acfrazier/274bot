//! The native-path census of the sandbox (ADR 0023 items 10 and 28).
//!
//! `tests/census/sandbox.txt` has one row for each value that script code can
//! reach by name outside `api`, with the control that bounds its work before
//! the next check of the run. This test reads the names and kinds from a real
//! run and compares them with that file, so a library function cannot become
//! reachable, or lose the prelude function in front of it, with no row and no
//! control. The members of `api` are compared with the binding table.

pub mod support;

use std::collections::BTreeSet;
use std::path::Path;

use script_luau::{api_members, LuauSurfaceRun};
use support::spawn;

const CONTROLS: [&str; 7] = [
    "value",
    "constant",
    "allocator",
    "count",
    "cap",
    "interrupt",
    "wrapper",
];
/// The controls that a function can have with no prelude function before it.
const UNGUARDED_CONTROLS: [&str; 2] = ["constant", "allocator"];
/// The rows of the functions that a library function returns for script code
/// to call by hand. A native one is bounded by the guard of the function that
/// made it, not by one before it.
const ITERATOR_ROW: &str = "<iterator of ";
/// The table of the test seams, which a product run does not have
/// (`tests/runtime.rs`, `product_run_has_no_test_request_bindings`).
const TEST_SEAM: &str = "api.__test";

struct CensusRow {
    path: String,
    kind: String,
    controls: Vec<String>,
}

fn census_rows() -> Vec<CensusRow> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/census/sandbox.txt");
    let text = std::fs::read_to_string(&file).expect("the census file is readable");
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split('\t');
            let mut field = |name: &str| {
                fields
                    .next()
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| panic!("census row has no {name}: {line:?}"))
                    .to_owned()
            };
            CensusRow {
                path: field("path"),
                kind: field("kind"),
                controls: field("control").split('+').map(str::to_owned).collect(),
            }
        })
        .collect()
}

/// The `path<TAB>kind` rows of a real run, outside the test seams.
fn exposed_rows() -> Vec<(String, String)> {
    let mut run = spawn("return { tick = function() end }");
    let run = run
        .as_any_mut()
        .downcast_mut::<LuauSurfaceRun>()
        .expect("the factory makes a Luau run");
    run.sandbox_census_for_test()
        .into_iter()
        .map(|row| {
            let (path, kind) = row.split_once('\t').expect("a census row has a kind");
            (path.to_owned(), kind.to_owned())
        })
        .filter(|(path, _)| path != TEST_SEAM && !path.starts_with("api.__test."))
        .collect()
}

#[test]
fn every_reachable_name_outside_api_has_a_census_row_with_its_kind() {
    let exposed = exposed_rows()
        .into_iter()
        .filter(|(path, _)| !path.starts_with("api."))
        .collect::<BTreeSet<_>>();
    let censused = census_rows()
        .into_iter()
        .map(|row| (row.path, row.kind))
        .collect::<BTreeSet<_>>();
    let uncensused = exposed.difference(&censused).collect::<Vec<_>>();
    let stale = censused.difference(&exposed).collect::<Vec<_>>();
    assert!(
        uncensused.is_empty() && stale.is_empty(),
        "the sandbox and tests/census/sandbox.txt differ.\n\
         reachable with no census row (add the row with its control): {uncensused:#?}\n\
         census rows that no run has: {stale:#?}"
    );
}

#[test]
fn every_census_row_names_a_control_that_its_kind_can_have() {
    for row in census_rows() {
        let CensusRow {
            path,
            kind,
            controls,
        } = &row;
        for control in controls {
            assert!(
                CONTROLS.contains(&control.as_str()),
                "{path}: `{control}` is not a control"
            );
        }
        match kind.as_str() {
            "native" if path.starts_with(ITERATOR_ROW) => {}
            "native" => assert!(
                controls
                    .iter()
                    .all(|control| UNGUARDED_CONTROLS.contains(&control.as_str())),
                "{path}: a native function has no prelude function before it, \
                 so its control cannot be {controls:?}"
            ),
            "luau" => assert!(
                !controls.iter().any(|control| control == "value"),
                "{path}: a function is not a value"
            ),
            _ => assert_eq!(controls, &["value"], "{path}: a {kind} is not callable"),
        }
    }
}

#[test]
fn every_member_of_api_is_a_binding_row_behind_a_prelude_function() {
    let exposed = exposed_rows()
        .into_iter()
        .filter(|(path, _)| path.starts_with("api."))
        .collect::<Vec<_>>();
    let mut leaves = BTreeSet::new();
    for (path, kind) in &exposed {
        match kind.as_str() {
            "table" => {}
            "luau" => {
                leaves.insert(path["api.".len()..].to_owned());
            }
            other => panic!("{path} is a {other}: script code reaches it with no prelude function"),
        }
    }
    let bindings = api_members()
        .map(|member| member.path.to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        leaves, bindings,
        "the functions under `api` are not the rows of the binding table"
    );
}
