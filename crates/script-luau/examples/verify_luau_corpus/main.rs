//! CLI wrapper around [`script_luau::verify`] for 274bot Luau v2 scripts and L2 corpora.
//!
//! Run with:
//!   cargo run --locked -p script-luau --example verify_luau_corpus -- --file docs/examples/kalphite_queen.luau
//!   cargo run --locked -p script-luau --example verify_luau_corpus -- --jsonl input.jsonl --out receipts.jsonl --summary summary.json

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use script_luau::verify::{
    build_summary, extract_luau_code, verify_script, ApiTrie, VerifyInput, VerifyReceipt,
    VerifyWorldMode,
};
use script_luau::{api_members, Kind};
use serde_json::{json, Value};

struct CliArgs {
    file: Option<PathBuf>,
    dir: Option<PathBuf>,
    jsonl: Option<PathBuf>,
    out: Option<PathBuf>,
    summary: Option<PathBuf>,
    strip_fences: bool,
    world_mode: VerifyWorldMode,
    include_feedback: bool,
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
    let inputs = load_inputs(&cli)?;
    let receipts: Vec<VerifyReceipt> = inputs.iter().map(verify_script).collect();
    write_outputs(&cli, &receipts, &valid_members)?;
    Ok(())
}

fn print_usage() {
    eprintln!(
        "usage: verify_luau_corpus [--print-api-members] [--file PATH | --dir DIR | --jsonl PATH] [--out PATH] [--summary PATH] [--strip-fences] [--world nominal|nav-wedge] [--feedback]"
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
        world_mode: VerifyWorldMode::Nominal,
        include_feedback: false,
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
    if flag == "--feedback" {
        cli.include_feedback = true;
        return Ok(i + 1);
    }
    let next = args
        .get(i + 1)
        .ok_or_else(|| format!("missing value after {flag}"))?;
    if flag == "--world" {
        cli.world_mode = parse_world_mode(next)?;
        return Ok(i + 2);
    }
    let val = PathBuf::from(next);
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

fn parse_world_mode(raw: &str) -> Result<VerifyWorldMode, Box<dyn std::error::Error>> {
    match raw {
        "nominal" => Ok(VerifyWorldMode::Nominal),
        "nav-wedge" | "nav_wedge" => Ok(VerifyWorldMode::NavWedge),
        other => Err(format!("unknown world mode: {other}").into()),
    }
}

fn load_inputs(cli: &CliArgs) -> Result<Vec<VerifyInput>, Box<dyn std::error::Error>> {
    if let Some(path) = &cli.file {
        return Ok(vec![load_file_input(
            path,
            cli.strip_fences,
            cli.world_mode,
        )?]);
    }
    if let Some(dir) = &cli.dir {
        return load_dir_inputs(dir, cli.strip_fences, cli.world_mode);
    }
    if let Some(jsonl_path) = &cli.jsonl {
        return load_jsonl_inputs(jsonl_path, cli.strip_fences, cli.world_mode);
    }
    print_usage();
    Err("provide one of --file, --dir, --jsonl, or --print-api-members".into())
}

fn load_file_input(
    path: &Path,
    strip_fences: bool,
    world_mode: VerifyWorldMode,
) -> Result<VerifyInput, std::io::Error> {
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
        code,
        world_mode,
        ..VerifyInput::default()
    })
}

fn load_dir_inputs(
    dir: &Path,
    strip_fences: bool,
    world_mode: VerifyWorldMode,
) -> Result<Vec<VerifyInput>, Box<dyn std::error::Error>> {
    let mut files = Vec::new();
    collect_luau_files(dir, &mut files)?;
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for path in files {
        out.push(load_file_input(&path, strip_fences, world_mode)?);
    }
    Ok(out)
}

fn load_jsonl_inputs(
    path: &Path,
    strip_fences: bool,
    default_world: VerifyWorldMode,
) -> Result<Vec<VerifyInput>, Box<dyn std::error::Error>> {
    let reader = BufReader::new(File::open(path)?);
    let mut inputs = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        inputs.push(parse_jsonl_row(&line, idx, strip_fences, default_world)?);
    }
    Ok(inputs)
}

fn parse_jsonl_row(
    line: &str,
    idx: usize,
    strip_fences: bool,
    default_world: VerifyWorldMode,
) -> Result<VerifyInput, Box<dyn std::error::Error>> {
    let row: Value = serde_json::from_str(line)?;
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .map_or_else(|| format!("row_{idx:04}"), str::to_owned);
    let raw = row
        .get("code")
        .or_else(|| row.get("script"))
        .or_else(|| row.get("completion"))
        .or_else(|| row.get("output"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let code = if strip_fences {
        extract_luau_code(raw)
    } else {
        raw.to_owned()
    };
    let world_mode = match row.get("world_mode").and_then(Value::as_str) {
        Some(raw_mode) => parse_world_mode(raw_mode)?,
        None => default_world,
    };
    Ok(VerifyInput {
        id,
        domain: row.get("domain").and_then(Value::as_str).map(str::to_owned),
        split: row.get("split").and_then(Value::as_str).map(str::to_owned),
        code,
        expected_apis: json_string_vec(row.get("expected_apis")),
        expected_native_kinds: json_string_vec(row.get("expected_native_kinds")),
        world_mode,
    })
}

fn json_string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn write_outputs(
    cli: &CliArgs,
    receipts: &[VerifyReceipt],
    valid_members: &BTreeSet<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let trie = cli.include_feedback.then(ApiTrie::build_live_trie);
    let json_rows: Vec<Value> = receipts
        .iter()
        .map(|r| receipt_output_row(r, trie.as_ref()))
        .collect();
    if let Some(out_path) = &cli.out {
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut writer = BufWriter::new(File::create(out_path)?);
        for row in &json_rows {
            writeln!(writer, "{}", serde_json::to_string(row)?)?;
        }
        writer.flush()?;
    } else {
        for row in &json_rows {
            println!("{}", serde_json::to_string(row)?);
        }
    }
    let summary_json = serde_json::to_string_pretty(&build_summary(receipts, valid_members))?;
    if let Some(sum_path) = &cli.summary {
        if let Some(parent) = sum_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(sum_path, format!("{summary_json}\n"))?;
    } else {
        println!("{summary_json}");
    }
    Ok(())
}

fn receipt_output_row(receipt: &VerifyReceipt, trie: Option<&ApiTrie>) -> Value {
    let mut row = receipt.receipt_json();
    if let Some(trie) = trie {
        let feedback = receipt
            .build_repair_feedback(trie)
            .map(|fb| fb.format_repair_prompt());
        if let Some(obj) = row.as_object_mut() {
            obj.insert("repair_feedback".to_owned(), json!(feedback));
        }
    }
    row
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
