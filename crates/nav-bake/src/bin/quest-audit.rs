//! Offline Quester v2 verifier backed by `rs2vm`, `.jm2` maps, client config, and `nav-planner`.

use nav_bake::quest_audit::{AuditFinding, AuditQuestDoc, AuditWorld};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

struct CliArgs {
    engine: PathBuf,
    content: PathBuf,
    cache: PathBuf,
    nav_pack: Option<PathBuf>,
    quests_dir: PathBuf,
    filter: Vec<String>,
    json_out: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run(env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("quest-audit error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut engine = None;
    let mut content = None;
    let mut cache = None;
    let mut nav_pack = None;
    let mut quests_dir = None;
    let mut json_out = None;
    let mut filter = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--engine" => engine = it.next().map(PathBuf::from),
            "--content" => content = it.next().map(PathBuf::from),
            "--cache" => cache = it.next().map(PathBuf::from),
            "--nav-pack" => nav_pack = it.next().map(PathBuf::from),
            "--quests-dir" => quests_dir = it.next().map(PathBuf::from),
            "--json-out" => json_out = it.next().map(PathBuf::from),
            other if !other.starts_with("--") => filter.push(other.to_owned()),
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(CliArgs {
        engine: engine.ok_or("--engine required")?,
        content: content.ok_or("--content required")?,
        cache: cache.ok_or("--cache required")?,
        nav_pack,
        quests_dir: quests_dir.ok_or("--quests-dir required")?,
        filter,
        json_out,
    })
}

fn run(args: impl IntoIterator<Item = String>) -> Result<(), String> {
    let cli = parse_args(args)?;
    let world = AuditWorld::load(
        &cli.engine,
        &cli.content,
        &cli.cache,
        cli.nav_pack.as_deref(),
    )?;
    let paths = collect_quest_files(&cli.quests_dir, &cli.filter)?;
    let mut report: BTreeMap<String, Vec<AuditFinding>> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for path in &paths {
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let doc: AuditQuestDoc =
            serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
        let findings = world.audit_quest(&doc);
        for f in &findings {
            *counts.entry(f.code.clone()).or_insert(0) += 1;
        }
        report.insert(doc.id, findings);
    }
    print_report(&report, &counts);
    if let Some(out_path) = cli.json_out {
        let body = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        fs::write(&out_path, body).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    }
    Ok(())
}

fn collect_quest_files(dir: &Path, filter: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for ent in entries.flatten() {
        let path = ent.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if filter.is_empty() || filter.iter().any(|f| f == stem) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn print_report(report: &BTreeMap<String, Vec<AuditFinding>>, counts: &BTreeMap<String, usize>) {
    let clean = report.values().filter(|v| v.is_empty()).count();
    let total: usize = report.values().map(Vec::len).sum();
    println!(
        "=== QUEST AUDIT: {} quests ({clean} clean, {total} findings) ===",
        report.len()
    );
    for (code, n) in counts {
        println!("  {code:20} : {n}");
    }
    for (quest, findings) in report {
        if findings.is_empty() {
            continue;
        }
        println!("\n[{quest}] ({} findings)", findings.len());
        for f in findings {
            println!("  [{}] {} — {}", f.code, f.site, f.detail);
        }
    }
}
