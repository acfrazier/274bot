mod cli;
mod env;
mod flatc;
mod kiss;
mod test_files;
#[cfg(test)]
mod tests;
mod workflow;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const FLATC_URL: &str = "https://github.com/google/flatbuffers/releases/download/v25.12.19/Linux.flatc.binary.g%2B%2B-13.zip";
const FLATC_ARCHIVE_SHA256: &str =
    "9f87066dc5dfa7fe02090b55bab5f3e55df03e32c9b0cdf229004ade7d091039";
const KISS_VERSION: &str = "0.4.14";

const CLIPPY_COMMANDS: &[(&str, &str)] = &[
    (
        "clippy-1",
        "cargo clippy --workspace --all-targets --no-deps -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-2",
        "cargo clippy -p client --all-targets --no-deps -- -D warnings",
    ),
    (
        "clippy-3",
        "cargo clippy -p host --all-targets --no-deps --features performance-profile -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-4",
        "cargo clippy -p host --all-targets --no-deps --features render-diagnostics -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-5",
        "cargo clippy -p panel --all-targets --no-deps --features memory-profile -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-6",
        "cargo clippy -p panel --all-targets --no-deps --features render-diagnostics -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-7",
        "cargo clippy -p host --all-targets --no-deps --features memory-profile -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-8",
        "cargo clippy -p host --all-targets --no-deps --features memory-profile-no-alloc -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-9",
        "cargo clippy -p tui --all-targets --no-deps --features memory-profile -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-10",
        "cargo clippy -p script --no-default-features --all-targets --no-deps -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-11",
        "cargo clippy -p host --no-default-features --all-targets --no-deps -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-12",
        "cargo clippy -p client --all-targets --no-deps --features render-test-hooks -- -D warnings",
    ),
    (
        "clippy-13",
        "cargo clippy -p host --all-targets --no-deps --features render-test-hooks -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-14",
        "cargo clippy -p host --no-default-features --features luau --all-targets --no-deps -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-15",
        "cargo clippy -p panel --no-default-features --features luau --all-targets --no-deps -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-16",
        "cargo clippy -p tui --no-default-features --features luau --all-targets --no-deps -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-17",
        "cargo clippy -p panel --all-targets --no-deps --features live-harness,scenario-luau -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
    (
        "clippy-18",
        "cargo clippy -p tui --all-targets --no-deps --features live-harness,scenario-luau -- -D warnings -D clippy::todo -D clippy::unimplemented",
    ),
];

/// Policy guards and parity checks implemented as Python tools. Each guard has a
/// negative self-test in its tool, run by the matching `-selftest` step.
const PYTHON_STEPS: &[(&str, &str)] = &[
    (
        "policy-guards-selftest",
        "tools/ci/policy_guards.py --self-test",
    ),
    ("branch-names", "tools/ci/policy_guards.py branch-names"),
    ("versions", "tools/ci/policy_guards.py versions"),
    ("known-failures", "tools/ci/policy_guards.py known-failures"),
    (
        "gitignore-hygiene",
        "tools/ci/policy_guards.py gitignore-hygiene",
    ),
    ("no-anyhow", "tools/ci/policy_guards.py no-anyhow"),
    ("js-thinness", "tools/ci/policy_guards.py js-thinness"),
    (
        "script-js-rust-ratchet",
        "tools/ci/policy_guards.py script-js-rust-ratchet",
    ),
    ("secrets-scan", "tools/ci/policy_guards.py secrets-scan"),
    (
        "comment-policy-selftest",
        "tools/ci/comment_policy_selftest.py",
    ),
    ("comment-policy", "tools/ci/comment_policy.py"),
    (
        "frontend-parity-selftest",
        "tools/frontend-parity/census.py --self-test",
    ),
    ("frontend-parity", "tools/frontend-parity/census.py"),
];

const TEST_LANES: &[(&str, &str)] = &[
    ("workspace", "cargo test --workspace"),
    ("vendor", "cargo test -p client"),
    ("script-load", "cargo test -p script-js --tests"),
    (
        "script-no-default",
        "cargo test -p script --no-default-features",
    ),
    (
        "native-only",
        "cargo build -p panel --no-default-features && cargo build -p tui --no-default-features && cargo build -p host --no-default-features && cargo test -p host --no-default-features --lib && python3 -B tools/architecture/native_dependencies.py --self-test && python3 -B tools/architecture/native_dependencies.py",
    ),
    (
        "luau-only",
        "cargo build -p panel --no-default-features --features luau && cargo build -p tui --no-default-features --features luau && cargo build -p host --no-default-features --features luau && cargo test -p host --no-default-features --features luau --lib",
    ),
    (
        "js-only",
        "cargo build -p panel --no-default-features --features js && cargo build -p tui --no-default-features --features js && cargo build -p host --no-default-features --features js",
    ),
    (
        "grinch-oracles",
        "cargo test -p host --features live-harness,test-support --test grinch_live",
    ),
    (
        "host-memory",
        "cargo test -p host --features memory-profile",
    ),
    (
        "host-memory-no-alloc",
        "cargo test -p host --features memory-profile-no-alloc --lib",
    ),
    (
        "host-performance",
        "cargo test -p host --features performance-profile",
    ),
    (
        "panel-memory",
        "cargo test -p panel --features memory-profile && xvfb-run -a cargo test -p panel --features memory-profile --test ime_frame",
    ),
    (
        "panel-render-diagnostics",
        "cargo test -p panel --features render-diagnostics --lib",
    ),
    ("tui-memory", "cargo test -p tui --features memory-profile"),
    (
        "host-memory-26.04",
        "cargo test -p host --features memory-profile",
    ),
    (
        "vendor-render-test-hooks",
        "cargo test -p client --features render-test-hooks",
    ),
    (
        "host-render-test-hooks",
        "cargo test -p host --features render-test-hooks && cargo test -p host -p frontend-core -p panel -p tui --features panel/lock-order,tui/lock-order --lib",
    ),
    (
        "compat-js",
        "cd crates/script-js/compat-js && npm ci && npm test",
    ),
];

#[derive(Clone, Copy)]
enum StepKind {
    Shell(&'static str),
    CrateEdges {
        self_test: bool,
    },
    /// A Python tool run under the first Python 3.11 or later; the string is its
    /// path and arguments after `-B`.
    Python(&'static str),
    FlatBuffers,
    Kiss,
    SelfCheck,
}

struct Step {
    name: String,
    kind: StepKind,
}

struct Options {
    log_dir: PathBuf,
    cache_dir: PathBuf,
    list: bool,
    all: bool,
    selected: Vec<String>,
}

pub fn run(args: Vec<String>) -> Result<u8, String> {
    let root = cli::workspace_root();
    let options = cli::parse_options(args, &root)?;
    let all_steps = steps();
    if options.list {
        for step in &all_steps {
            println!("{}", step.name);
        }
        return Ok(0);
    }
    let selected = resolve_selected_steps(&all_steps, &options)?;
    run_selected_steps(&selected, &root, &options)
}

fn resolve_selected_steps<'a>(
    all_steps: &'a [Step],
    options: &Options,
) -> Result<Vec<&'a Step>, String> {
    if options.all {
        return Ok(all_steps.iter().collect());
    }
    let mut selected = Vec::with_capacity(options.selected.len());
    let mut seen = HashSet::new();
    for name in &options.selected {
        if !seen.insert(name.as_str()) {
            return Err(format!("step `{name}` was selected more than once"));
        }
        let step = all_steps
            .iter()
            .find(|step| step.name == *name)
            .ok_or_else(|| format!("unknown CI step `{name}`; use `--list` to list valid steps"))?;
        selected.push(step);
    }
    Ok(selected)
}

fn run_selected_steps(
    selected_steps: &[&Step],
    root: &Path,
    options: &Options,
) -> Result<u8, String> {
    fs::create_dir_all(&options.log_dir).map_err(|error| {
        format!(
            "cannot create log directory {}: {error}",
            options.log_dir.display()
        )
    })?;
    let summary_path = options.log_dir.join("summary.txt");
    let mut summary = File::create(&summary_path)
        .map_err(|error| format!("cannot create {}: {error}", summary_path.display()))?;
    let mut failed = false;
    for step in selected_steps {
        let (code, log_path) = run_one_step(step, root, options);
        failed |= code != 0;
        let line = format!("{} exit={code}", step.name);
        writeln!(summary, "{line}")
            .map_err(|error| format!("cannot write {}: {error}", summary_path.display()))?;
        println!("{line}");
        if code != 0
            && let Err(error) = cli::print_failed_log(&log_path)
        {
            eprintln!("xtask: cannot print {}: {error}", log_path.display());
        }
    }
    summary
        .flush()
        .map_err(|error| format!("cannot flush {}: {error}", summary_path.display()))?;
    Ok(u8::from(failed))
}

fn run_one_step(step: &Step, root: &Path, options: &Options) -> (i32, PathBuf) {
    let log_path = options.log_dir.join(format!("{}.log", step.name));
    let code = match File::create(&log_path) {
        Ok(mut log) => {
            let code = match execute_step(step, root, options, &mut log) {
                Ok(code) => code,
                Err(error) => {
                    let _ = writeln!(log, "xtask error: {error}");
                    1
                }
            };
            let _ = writeln!(log, "exit={code}");
            code
        }
        Err(error) => {
            eprintln!("xtask: cannot create {}: {error}", log_path.display());
            1
        }
    };
    (code, log_path)
}

fn steps() -> Vec<Step> {
    let mut result = vec![
        shell("fmt", "cargo fmt --all -- --check"),
        shell(
            "ratchet-selftest",
            "python3 -B tools/lint-ratchet/lint_ratchet.py --self-test",
        ),
        shell("ratchet", "python3 -B tools/lint-ratchet/lint_ratchet.py"),
        shell(
            "docs-check-selftest",
            "python3 -B tools/docs-check/test_docs_check.py",
        ),
        shell("docs-check", "python3 -B tools/docs-check/docs_check.py"),
        shell(
            "local-data-tool-tests",
            "python3 -B -m unittest discover -s tools/local-data -p 'test_*.py'",
        ),
        shell(
            "live-map-check",
            "python3 -B tools/live-map/live_map.py --self-test && python3 -B tools/live-map/live_map.py --check-map && python3 -B tools/live-map/run_cells.py --self-test",
        ),
        shell(
            "release-tool-tests",
            "python3 -B -m unittest discover -s tools/release/tests",
        ),
        python(
            "nightly-tool-tests",
            "-m unittest discover -s tools/nightly -t tools/nightly",
        ),
        Step {
            name: "crate-edges-selftest".to_owned(),
            kind: StepKind::CrateEdges { self_test: true },
        },
        Step {
            name: "crate-edges".to_owned(),
            kind: StepKind::CrateEdges { self_test: false },
        },
        Step {
            name: "flatbuffers".to_owned(),
            kind: StepKind::FlatBuffers,
        },
        Step {
            name: "kiss".to_owned(),
            kind: StepKind::Kiss,
        },
    ];
    result.extend(
        PYTHON_STEPS
            .iter()
            .map(|(name, command)| python(name, command)),
    );
    result.extend(
        CLIPPY_COMMANDS
            .iter()
            .map(|(name, command)| shell(name, command)),
    );
    result.extend(
        TEST_LANES
            .iter()
            .map(|(lane, command)| shell(&format!("test-{lane}"), command)),
    );
    result.push(shell(
        "test-no-local-data",
        "\"${CARGO:-cargo}\" test --target-dir target/no-local-data --workspace --lib --tests",
    ));
    result.push(Step {
        name: "ci-self-check".to_owned(),
        kind: StepKind::SelfCheck,
    });
    result
}

fn python(name: &str, command: &'static str) -> Step {
    Step {
        name: name.to_owned(),
        kind: StepKind::Python(command),
    }
}

fn shell(name: &str, command: &'static str) -> Step {
    Step {
        name: name.to_owned(),
        kind: StepKind::Shell(command),
    }
}

fn execute_step(
    step: &Step,
    root: &Path,
    options: &Options,
    log: &mut File,
) -> Result<i32, String> {
    match step.kind {
        StepKind::Shell(command) => env::run_shell_step(step, command, root, log),
        StepKind::CrateEdges { self_test } => env::crate_edges_step(step, root, log, self_test),
        StepKind::Python(command) => env::python_step(step, root, log, command),
        StepKind::FlatBuffers => flatc::flatbuffers_step(step, root, options, log),
        StepKind::Kiss => kiss::kiss_step(step, root, options, log),
        StepKind::SelfCheck => workflow::self_check_step(root, log),
    }
}
