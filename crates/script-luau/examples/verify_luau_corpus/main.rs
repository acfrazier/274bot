//! Four-tier real-VM verifier for 274bot Luau v2 scripts and L2 strategist corpora.
//!
//! Run with:
//!   cargo run --locked -p script-luau --features test-hooks,neural-combat \
//!     --example verify_luau_corpus -- --file docs/examples/kalphite_queen.luau
//!   cargo run --locked -p script-luau --features test-hooks,neural-combat \
//!     --example verify_luau_corpus -- --jsonl input.jsonl --out receipts.jsonl --summary summary.json

mod runner;
mod scan;
mod settle;
mod world;

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use script_luau::{api_members, Kind};
use serde_json::{json, Value};

use crate::runner::{verify_one, VerifyInput};
use crate::scan::{build_summary, extract_luau_code};

struct CliArgs {
    file: Option<PathBuf>,
    dir: Option<PathBuf>,
    jsonl: Option<PathBuf>,
    out: Option<PathBuf>,
    summary: Option<PathBuf>,
    strip_fences: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        return Ok(());
    }
    if args.iter().any(|a| a == "--print-api-members") {
        return print_api_members();
    }
    let cli = parse_args(&args)?;
    let valid_members: BTreeSet<String> = api_members().map(|m| m.path.to_owned()).collect();
    let valid_namespaces = collect_namespaces(&valid_members);
    let inputs = load_inputs(&cli)?;
    let receipts: Vec<Value> = inputs
        .iter()
        .map(|input| verify_one(input, &valid_members, &valid_namespaces))
        .collect();
    write_outputs(&cli, &receipts, &valid_members)?;
    Ok(())
}

fn print_usage() {
    eprintln!(
        "usage: verify_luau_corpus [--print-api-members] [--file PATH | --dir DIR | --jsonl PATH] [--out PATH] [--summary PATH] [--strip-fences]"
    );
}

fn print_api_members() -> Result<(), Box<dyn std::error::Error>> {
    let members: Vec<Value> = api_members().map(member_json).collect();
    println!("{}", serde_json::to_string_pretty(&members)?);
    Ok(())
}

fn member_json(m: script_luau::ApiMember) -> Value {
    let class = match m.kind {
        Kind::Read => "Read",
        Kind::Request => "Request",
        Kind::Await => "Await",
        Kind::Output => "Output",
    };
    json!({
        "path": m.path,
        "kind": class,
        "signature": m.signature,
    })
}

fn parse_args(args: &[String]) -> Result<CliArgs, Box<dyn std::error::Error>> {
    let mut cli = CliArgs {
        file: None,
        dir: None,
        jsonl: None,
        out: None,
        summary: None,
        strip_fences: false,
    };
    let mut i = 0;
    while i < args.len() {
        i = parse_one_arg(args, i, &mut cli)?;
    }
    Ok(cli)
}

fn parse_one_arg(
    args: &[String],
    i: usize,
    cli: &mut CliArgs,
) -> Result<usize, Box<dyn std::error::Error>> {
    let flag = args[i].as_str();
    if flag == "--strip-fences" {
        cli.strip_fences = true;
        return Ok(i + 1);
    }
    let val = PathBuf::from(
        args.get(i + 1)
            .ok_or_else(|| format!("missing path after {flag}"))?,
    );
    match flag {
        "--file" => cli.file = Some(val),
        "--dir" => cli.dir = Some(val),
        "--jsonl" => {
            cli.jsonl = Some(val);
            cli.strip_fences = true;
        }
        "--out" => cli.out = Some(val),
        "--summary" => cli.summary = Some(val),
        other => return Err(format!("unknown argument: {other}").into()),
    }
    Ok(i + 2)
}

fn collect_namespaces(valid_members: &BTreeSet<String>) -> BTreeSet<String> {
    let mut namespaces = BTreeSet::new();
    for path in valid_members {
        if let Some((ns, _)) = path.split_once('.') {
            namespaces.insert(ns.to_owned());
        }
    }
    namespaces
}

fn load_inputs(cli: &CliArgs) -> Result<Vec<VerifyInput>, Box<dyn std::error::Error>> {
    if let Some(path) = &cli.file {
        return Ok(vec![load_file_input(path, cli.strip_fences)?]);
    }
    if let Some(dir) = &cli.dir {
        return load_dir_inputs(dir, cli.strip_fences);
    }
    if let Some(jsonl_path) = &cli.jsonl {
        return load_jsonl_inputs(jsonl_path, cli.strip_fences);
    }
    print_usage();
    Err("provide one of --file, --dir, --jsonl, or --print-api-members".into())
}

fn load_file_input(path: &Path, strip_fences: bool) -> Result<VerifyInput, std::io::Error> {
    let raw = fs::read_to_string(path)?;
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("script")
        .to_owned();
    let code = if strip_fences {
        extract_luau_code(&raw)
    } else {
        raw
    };
    Ok(VerifyInput {
        id,
        domain: None,
        split: None,
        code,
        expected_apis: Vec::new(),
        expected_native_kinds: Vec::new(),
    })
}

fn load_dir_inputs(
    dir: &Path,
    strip_fences: bool,
) -> Result<Vec<VerifyInput>, Box<dyn std::error::Error>> {
    let mut files = Vec::new();
    collect_luau_files(dir, &mut files)?;
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for path in files {
        out.push(load_file_input(&path, strip_fences)?);
    }
    Ok(out)
}

fn load_jsonl_inputs(
    jsonl_path: &Path,
    strip_fences: bool,
) -> Result<Vec<VerifyInput>, Box<dyn std::error::Error>> {
    let reader = BufReader::new(File::open(jsonl_path)?);
    let mut out = Vec::new();
    for (line_idx, line_res) in reader.lines().enumerate() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(parse_jsonl_row(trimmed, line_idx + 1, strip_fences)?);
    }
    Ok(out)
}

fn parse_jsonl_row(
    trimmed: &str,
    line_num: usize,
    strip_fences: bool,
) -> Result<VerifyInput, Box<dyn std::error::Error>> {
    let obj: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid JSON on line {line_num}: {e}"))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("row_{line_num}"));
    let raw_code = obj
        .get("code")
        .or_else(|| obj.get("generated"))
        .or_else(|| obj.get("completion"))
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok(VerifyInput {
        id,
        domain: obj.get("domain").and_then(Value::as_str).map(str::to_owned),
        split: obj.get("split").and_then(Value::as_str).map(str::to_owned),
        code: if strip_fences {
            extract_luau_code(raw_code)
        } else {
            raw_code.to_owned()
        },
        expected_apis: json_str_list(obj.get("expected_apis")),
        expected_native_kinds: json_str_list(obj.get("expected_native_kinds")),
    })
}

fn write_outputs(
    cli: &CliArgs,
    receipts: &[Value],
    valid_members: &BTreeSet<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(out_path) = &cli.out {
        write_jsonl_file(out_path, receipts)?;
    } else if receipts.len() == 1 {
        println!("{}", serde_json::to_string_pretty(&receipts[0])?);
    } else {
        for r in receipts {
            println!("{}", serde_json::to_string(r)?);
        }
    }
    let summary = build_summary(receipts, valid_members);
    if let Some(summary_path) = &cli.summary {
        ensure_parent_dir(summary_path)?;
        fs::write(summary_path, serde_json::to_string_pretty(&summary)?)?;
    } else if receipts.len() > 1 {
        eprintln!("{}", serde_json::to_string_pretty(&summary)?);
    }
    Ok(())
}

fn ensure_parent_dir(path: &Path) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

fn write_jsonl_file(out_path: &Path, receipts: &[Value]) -> Result<(), Box<dyn std::error::Error>> {
    ensure_parent_dir(out_path)?;
    let mut writer = BufWriter::new(File::create(out_path)?);
    for r in receipts {
        serde_json::to_writer(&mut writer, r)?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;
    Ok(())
}

fn json_str_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn collect_luau_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), std::io::Error> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_luau_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("luau") {
            out.push(path);
        }
    }
    Ok(())
}
