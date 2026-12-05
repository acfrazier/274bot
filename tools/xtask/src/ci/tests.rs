use std::ffi::OsString;
use std::io;
use std::process::Command;

use super::cli::copy_log_tail;
use super::env::{clear_cargo_run_package_environment, first_python_311_or_later};
use super::flatc::flatc_version_from_manifest;
use super::workflow::{inspect_workflow, is_setup_only, parse_run_steps};
use super::{CLIPPY_COMMANDS, TEST_LANES, steps};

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
    assert_eq!(CLIPPY_COMMANDS.len(), 16);
    assert_eq!(TEST_LANES.len(), 18);
    assert!(names.iter().any(|name| name == "test-luau-only"));
    assert!(names.iter().any(|name| name == "test-js-only"));
    assert!(names.iter().any(|name| name == "test-compat-js"));
    assert!(
        names
            .iter()
            .any(|name| name == "test-host-play-memory-26.04")
    );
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
