use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;

use super::cli::copy_log_tail;
use super::env::{clear_cargo_run_package_environment, first_python_311_or_later};
use super::flatc::flatc_version_from_manifest;
use super::kiss::{
    KISS_CROSS_CRATE_GROUPS, KISS_TOOL_PACKAGES, cross_crate_dry_hits, kiss_targets,
};
use super::test_files::{inline_test_violations, layout_violations};
use super::workflow::{check_missing_steps, inspect_workflow, is_setup_only, parse_run_steps};
use super::{CLIPPY_COMMANDS, Step, StepKind, TEST_LANES, steps};

#[test]
fn python_selection_skips_missing_interpreters() {
    let candidates = [
        OsString::from("274bot-no-such-python"),
        OsString::from("274bot-no-such-python3.11"),
    ];
    assert_eq!(first_python_311_or_later(&candidates), None);
}

#[test]
fn failed_log_tail_preserves_short_and_non_utf8_logs() {
    for bytes in [b"".as_slice(), b"failure", b"failure\n", b"\xff\n\n"] {
        let mut log = io::Cursor::new(bytes);
        let mut output = Vec::new();
        copy_log_tail(&mut log, &mut output, 200).unwrap();
        assert_eq!(output, bytes);
    }
}

#[test]
fn failed_log_tail_limits_lines_across_read_blocks() {
    for trailing_newline in [false, true] {
        let lines: Vec<_> = (0..400)
            .map(|index| format!("{index}: {}", "x".repeat(100)))
            .collect();
        let mut contents = lines.join("\n");
        let mut expected = lines[200..].join("\n");
        if trailing_newline {
            contents.push('\n');
            expected.push('\n');
        }
        let mut log = io::Cursor::new(contents);
        let mut output = Vec::new();
        copy_log_tail(&mut log, &mut output, 200).unwrap();
        assert_eq!(output, expected.as_bytes());
    }
}

#[test]
fn ci_step_list_contains_every_lane_and_clippy_command() {
    let names: Vec<String> = steps().into_iter().map(|step| step.name).collect();
    assert_eq!(CLIPPY_COMMANDS.len(), 18);
    assert_eq!(TEST_LANES.len(), 18);
    assert!(names.iter().any(|name| name == "test-luau-only"));
    assert!(names.iter().any(|name| name == "test-js-only"));
    assert!(names.iter().any(|name| name == "test-compat-js"));
    assert!(names.iter().any(|name| name == "test-host-memory-26.04"));
    assert!(names.iter().any(|name| name == "ci-self-check"));
}

#[test]
fn step_environment_clears_cargo_package_variables() {
    let names = [
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_PKG_VERSION",
        "CARGO_PKG_NAME",
        "CARGO_CRATE_NAME",
        "CARGO_BIN_NAME",
        "CARGO_BIN_EXE_xtask",
    ];
    let check = format!(
        "for name in {}; do if printenv \"$name\" >/dev/null; then exit 1; fi; done; test \"$CARGO_HOME\" = preserved",
        names.join(" ")
    );
    let mut process = Command::new("bash");
    process.arg("-c").arg(check).env("CARGO_HOME", "preserved");
    for name in names {
        process.env(name, "cargo-injected");
    }
    clear_cargo_run_package_environment(
        &mut process,
        names.iter().map(|name| OsString::from(*name)),
    );
    let output = process.output().expect("step environment probe starts");
    assert!(
        output.status.success(),
        "step inherited cargo package variables: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn flatc_version_comes_from_the_flatbuffers_manifest_pin() {
    let manifest = "[dependencies]\nflatbuffers = { version = \"=26.1.2\" }\n";
    assert_eq!(
        flatc_version_from_manifest(manifest).as_deref(),
        Ok("flatc version 26.1.2")
    );
}

#[test]
fn flatc_version_parser_rejects_non_exact_pins() {
    let manifest = "[dependencies]\nflatbuffers = { version = \"25.12.19\" }\n";
    assert!(flatc_version_from_manifest(manifest).is_err());
}

#[test]
fn checked_in_workflow_runs_every_registered_step() {
    let problems = inspect_workflow(include_str!("../../../../.github/workflows/ci.yml"));
    assert!(problems.is_empty(), "workflow problems: {problems:?}");
}

#[test]
fn workflow_parser_rejects_commands_that_bypass_xtask() {
    let yaml = "jobs:\n  fmt:\n    steps:\n      - name: Check formatting\n        run: cargo fmt --all -- --check\n";
    let problems = inspect_workflow(yaml);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("bypasses the xtask runner"))
    );
}

#[test]
fn workflow_parser_accepts_a_named_setup_command() {
    let yaml = "jobs:\n  fmt:\n    steps:\n      - name: Native libs (ALSA + window)\n        run: sudo apt-get update\n";
    let runs = parse_run_steps(yaml);
    assert_eq!(runs.len(), 1);
    assert!(is_setup_only(&runs[0].name));
}

#[test]
fn unnamed_run_step_does_not_inherit_a_setup_name() {
    let yaml = "jobs:\n  test:\n    steps:\n      - name: Fetch the 289 nav pack\n        uses: actions/cache@v4\n      - run: cargo test\n";
    let runs = parse_run_steps(yaml);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].name, "<unnamed run step>");
}

#[test]
fn workflow_parser_reads_multiline_run_blocks() {
    let yaml = "jobs:\n  arch:\n    steps:\n      - name: Install deps\n        run: |\n          set -euo pipefail\n          sudo apt-get update\n";
    let runs = parse_run_steps(yaml);
    assert_eq!(
        runs[0].commands,
        ["set -euo pipefail", "sudo apt-get update"]
    );
}

fn repository_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn kiss_targets_check_each_crate_and_tool_package_on_its_own() {
    let root = repository_root();
    let targets = kiss_targets(&root, None).expect("kiss targets");
    let names: Vec<&str> = targets.iter().map(|target| target.name.as_str()).collect();
    for package in KISS_TOOL_PACKAGES {
        assert!(names.contains(package), "missing tool package {package}");
    }
    for (group, members) in KISS_CROSS_CRATE_GROUPS {
        for member in *members {
            assert!(
                root.join("crates").join(member).is_dir(),
                "{group} targets missing crate crates/{member}"
            );
        }
    }
    for entry in std::fs::read_dir(root.join("crates")).expect("crates dir") {
        let name = entry
            .expect("crate entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        if name == "client" {
            continue;
        }
        let target = format!("crates/{name}");
        assert!(names.contains(&target.as_str()), "missing crate {target}");
    }
    for target in &targets {
        for path in &target.paths {
            assert!(
                root.join(path).is_dir(),
                "{} targets a missing path {path}",
                target.name
            );
        }
    }
}

#[test]
fn script_js_check_skips_generated_and_upstream_sources() {
    let targets = kiss_targets(&repository_root(), None).expect("kiss targets");
    let script_js = targets
        .iter()
        .find(|target| target.name == "crates/script-js")
        .expect("script-js target");
    assert_eq!(
        script_js.paths,
        ["crates/script-js/src", "crates/script-js/examples"]
    );
}

#[test]
fn kiss_paths_override_replaces_package_discovery() {
    let targets =
        kiss_targets(&repository_root(), Some(" crates/api  tools/ci ")).expect("kiss targets");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].paths, ["crates/api", "tools/ci"]);
}

#[test]
fn blank_kiss_paths_still_discover_each_package() {
    let targets = kiss_targets(&repository_root(), Some("   ")).expect("kiss targets");
    assert!(targets.len() > KISS_TOOL_PACKAGES.len());
}

#[test]
fn cross_crate_dry_hits_only_flags_distinct_member_crates() {
    let stdout = "\
1.000  /repo/crates/panel/src/app/startup.rs:1-10  /repo/crates/tui/src/bin/args.rs:1-10\n\
0.900  /repo/crates/panel/src/a.rs:1-10  /repo/crates/panel/src/b.rs:1-10\n\
1.000  /repo/crates/script/src/a.rs:1-10  /repo/crates/script-js/schema/generated/x.rs:1-10\n\
kiss: 1.00s\n";
    let hits = cross_crate_dry_hits(stdout, &["frontend-core", "panel", "tui"]);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].contains("crates/panel/src/app/startup.rs"));
    let script_hits = cross_crate_dry_hits(stdout, &["script", "script-js"]);
    assert!(script_hits.is_empty(), "{script_hits:?}");
}

#[test]
fn inline_test_function_in_production_file_is_rejected() {
    let text = "pub fn value() -> u8 {\n    1\n}\n\n#[test]\nfn value_is_one() {}\n";
    let violations = inline_test_violations("crates/api/src/lib.rs", text);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].starts_with("crates/api/src/lib.rs:5: inline #[test]"));
}

#[test]
fn inline_test_module_in_production_file_is_rejected() {
    let text = "pub fn value() -> u8 {\n    1\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn value_is_one() {}\n}\n";
    let violations = inline_test_violations("tools/seed-calc/src/fight.rs", text);
    assert_eq!(violations.len(), 2, "{violations:?}");
    assert!(
        violations[0].starts_with("tools/seed-calc/src/fight.rs:5: inline #[cfg(test)] mod block")
    );
    assert!(violations[1].starts_with("tools/seed-calc/src/fight.rs:6: inline #[test]"));
}

#[test]
fn test_module_declared_in_sibling_file_is_accepted() {
    let text = "pub fn value() -> u8 {\n    1\n}\n#[cfg(test)]\n#[path = \"fight_tests.rs\"]\nmod tests;\n#[cfg(test)]\nmod fight_tests;\n";
    assert!(inline_test_violations("tools/seed-calc/src/fight.rs", text).is_empty());
}

#[test]
fn tests_inside_sibling_test_files_are_accepted() {
    let text = "use super::*;\n\n#[test]\nfn value_is_one() {\n    assert_eq!(value(), 1);\n}\n";
    assert!(inline_test_violations("tools/seed-calc/src/fight_tests.rs", text).is_empty());
    assert!(inline_test_violations("crates/api/tests/support.rs", text).is_empty());
}

#[test]
fn missing_steps_rejects_unlisted_test_step() {
    let specs = vec![Step {
        name: "test-unregistered-orphan".to_owned(),
        kind: StepKind::Shell("true"),
    }];
    let called = std::collections::HashSet::new();
    let mut problems = Vec::new();
    check_missing_steps(&specs, &called, &mut problems);
    assert_eq!(
        problems,
        ["CI does not call xtask CI step `test-unregistered-orphan`"]
    );
}

#[test]
fn repository_keeps_tests_out_of_production_sources() {
    let violations = layout_violations(&repository_root()).expect("scan sources");
    assert!(violations.is_empty(), "{violations:#?}");
}
