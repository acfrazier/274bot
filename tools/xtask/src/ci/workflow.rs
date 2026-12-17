use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use super::env::io_error;
use super::{Step, TEST_LANES, steps};

pub(super) struct RunStep {
    pub(super) name: String,
    pub(super) commands: Vec<String>,
}

pub(super) fn self_check_step(root: &Path, log: &mut File) -> Result<i32, String> {
    writeln!(log, "== ci-self-check: validate .github/workflows/ci.yml").map_err(io_error)?;
    let path = root.join(".github/workflows/ci.yml");
    let contents = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let problems = inspect_workflow(&contents);
    if problems.is_empty() {
        writeln!(
            log,
            "CI run steps call the locked xtask runner or use an approved hosted setup command."
        )
        .map_err(io_error)?;
        return Ok(0);
    }
    for problem in problems {
        writeln!(log, "{problem}").map_err(io_error)?;
    }
    Ok(1)
}

pub(super) fn inspect_workflow(contents: &str) -> Vec<String> {
    let mut problems = Vec::new();
    check_matrix_lanes(contents, &mut problems);
    let step_specs = steps();
    let known: HashSet<&str> = step_specs.iter().map(|step| step.name.as_str()).collect();
    let (called, has_test_template) = check_run_steps(contents, &known, &mut problems);
    if !has_test_template {
        problems.push("CI has no xtask test-lane matrix call".to_owned());
    }
    check_missing_steps(&step_specs, &called, &mut problems);
    problems
}

fn check_matrix_lanes(contents: &str, problems: &mut Vec<String>) {
    let matrix_lanes = parse_matrix_lanes(contents);
    let expected: HashSet<&str> = TEST_LANES.iter().map(|(lane, _)| *lane).collect();
    let actual: HashSet<&str> = matrix_lanes.iter().map(String::as_str).collect();
    if matrix_lanes.len() != actual.len() {
        problems.push("CI test matrix has a duplicate lane name".to_owned());
    }
    for lane in expected.difference(&actual) {
        problems.push(format!("CI test matrix is missing lane `{lane}`"));
    }
    for lane in actual.difference(&expected) {
        problems.push(format!("CI test matrix has unknown lane `{lane}`"));
    }
}

fn check_run_steps(
    contents: &str,
    known: &HashSet<&str>,
    problems: &mut Vec<String>,
) -> (HashSet<String>, bool) {
    let mut called = HashSet::new();
    let mut has_test_template = false;
    for step in parse_run_steps(contents) {
        inspect_run_step(&step, known, &mut called, &mut has_test_template, problems);
    }
    (called, has_test_template)
}

fn inspect_run_step(
    step: &RunStep,
    known: &HashSet<&str>,
    called: &mut HashSet<String>,
    has_test_template: &mut bool,
    problems: &mut Vec<String>,
) {
    let test_template = "cargo run --locked -p xtask -- ci test-${{ matrix.lane }}";
    if is_setup_only(&step.name) {
        return;
    }
    if step.name == "Test ${{ matrix.lane }}" {
        if step.commands.len() == 1 && step.commands[0] == test_template {
            *has_test_template = true;
        } else {
            problems.push(format!(
                "{}: matrix test step must run `{test_template}`",
                step.name
            ));
        }
        return;
    }
    check_xtask_step(step, known, called, problems);
}

fn check_xtask_step(
    step: &RunStep,
    known: &HashSet<&str>,
    called: &mut HashSet<String>,
    problems: &mut Vec<String>,
) {
    if step.commands.len() != 1 {
        problems.push(format!(
            "{}: run block must contain one locked xtask command",
            step.name
        ));
        return;
    }
    let Some(name) = parse_xtask_call(&step.commands[0]) else {
        problems.push(format!(
            "{}: run command bypasses the xtask runner: {}",
            step.name,
            step.commands.join(" ; ")
        ));
        return;
    };
    if !known.contains(name) {
        problems.push(format!(
            "{}: references unknown xtask CI step `{name}`",
            step.name
        ));
        return;
    }
    if !called.insert(name.to_owned()) {
        problems.push(format!("CI calls step `{name}` more than once"));
    }
}

const LOCAL_ONLY_STEPS: &[&str] = &["test-no-local-data"];

pub(super) fn check_missing_steps(
    step_specs: &[Step],
    called: &HashSet<String>,
    problems: &mut Vec<String>,
) {
    let matrix_lanes: HashSet<&str> = TEST_LANES.iter().map(|(lane, _)| *lane).collect();
    for step in step_specs {
        let covered_by_matrix = step
            .name
            .strip_prefix("test-")
            .is_some_and(|lane| matrix_lanes.contains(lane));
        if covered_by_matrix || LOCAL_ONLY_STEPS.contains(&step.name.as_str()) {
            continue;
        }
        if !called.contains(step.name.as_str()) {
            problems.push(format!("CI does not call xtask CI step `{}`", step.name));
        }
    }
}

pub(super) fn parse_run_steps(contents: &str) -> Vec<RunStep> {
    let lines: Vec<&str> = contents.lines().collect();
    let mut results = Vec::new();
    let mut current_name = None::<String>;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let indent = leading_spaces(line);
        let trimmed = line.trim();
        if let Some((name, value)) = match_run_line(indent, trimmed, &mut current_name) {
            let (commands, next) = collect_run_commands(&lines, index, indent, value);
            results.push(RunStep { name, commands });
            index = next;
            continue;
        }
        if indent == 6 && trimmed.starts_with("- ") {
            current_name = trimmed
                .strip_prefix("- name: ")
                .map(|name| name.trim().to_owned());
        }
        index += 1;
    }
    results
}

fn match_run_line<'a>(
    indent: usize,
    trimmed: &'a str,
    current_name: &mut Option<String>,
) -> Option<(String, &'a str)> {
    if indent == 6 && trimmed.starts_with("- run:") {
        *current_name = None;
        return Some(("<unnamed run step>".to_owned(), trimmed[6..].trim()));
    }
    if indent == 8 && trimmed.starts_with("run:") {
        let name = current_name
            .take()
            .unwrap_or_else(|| "<unnamed run step>".to_owned());
        return Some((name, trimmed[4..].trim()));
    }
    None
}

fn collect_run_commands(
    lines: &[&str],
    start: usize,
    indent: usize,
    value: &str,
) -> (Vec<String>, usize) {
    if !matches!(value, "|" | ">" | "|-" | ">-") {
        return (vec![value.to_owned()], start + 1);
    }
    let mut commands = Vec::new();
    let mut index = start + 1;
    while index < lines.len() {
        let body = lines[index];
        if !body.trim().is_empty() && leading_spaces(body) <= indent {
            break;
        }
        let command = body.trim();
        if !command.is_empty() && !command.starts_with('#') {
            commands.push(command.to_owned());
        }
        index += 1;
    }
    (commands, index)
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|byte| *byte == b' ').count()
}

fn parse_matrix_lanes(contents: &str) -> Vec<String> {
    contents.lines().filter_map(extract_matrix_lane).collect()
}

fn extract_matrix_lane(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if leading_spaces(line) == 10 && trimmed.starts_with("- lane: ") {
        Some(trimmed[8..].trim().to_owned())
    } else {
        None
    }
}

fn parse_xtask_call(command: &str) -> Option<&str> {
    let command = command.strip_prefix("cargo run --locked -p xtask -- ci ")?;
    if command.is_empty() || command.split_whitespace().count() != 1 {
        return None;
    }
    Some(command)
}

pub(super) fn is_setup_only(name: &str) -> bool {
    matches!(
        name,
        "Native libs (ALSA + window)"
            | "Fetch pinned client submodule as data"
            | "Initialize pinned client"
            | "Initialize sparse upstream tier-1 fixtures"
            | "Free runner disk"
            | "Fetch the 289 nav pack"
            | "Use the 289 nav pack"
            | "Require every test lane"
    )
}
