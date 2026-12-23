//! Four-tier real-VM verifier for 274bot Luau v2 scripts and L2 strategist corpora.
//!
//! Run with:
//!   cargo run --locked -p script-luau --features test-hooks,neural-combat \
//!     --example verify_luau_corpus -- --file docs/examples/kalphite_queen.luau
//!   cargo run --locked -p script-luau --features test-hooks,neural-combat \
//!     --example verify_luau_corpus -- --jsonl input.jsonl --out receipts.jsonl --summary summary.json

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Instant;

use api::identity::{ExecutionId, RequestId};
use api::quest_progress::{EvidenceStamp, ProgressFlag};
use api::selected::{FactKey, Gap, Knowledge, RunKey, Truth};
use api::snapshot::QuestListStatus;
use script::acquire::seat::AcquireSeatReceipt;
use script::api_combat::{CombatEnd, CombatSummary, ReportEnd};
use script::api_gather::{GatherCounts, GatherEnd};
use script::api_progress::{ProgressPage, QuestProgressRow};
use script::combat::PvpSource;
use script::interact::InteractReq;
use script::manifest::DeclaredHostCapabilities;
use script::native::recovery_hints::RecoveryHintsCell;
use script::native::request::NativeKind;
use script::native::seat::{SeatResult, SeatTerminal};
use script::native::seat_rows::{SeatPageInput, SeatResultValue, SeatStartArgs};
use script::native::snapshot_source::{
    GroundItemInput, InspectHopInput, ItemRowInput, NativeFactsInput, PuzzleBoardInput,
    QuestStatusInput, ReachViewInput, RouteInspectFactsInput, RouteInspectTerminalInput,
    SceneEntityInput, SnapshotInput, StatInput, TileInput,
};
use script::native::{SettingsBag, WalkCancelReason};
use script::native_shop::KeeperBuyReceipt;
#[cfg(feature = "neural-combat")]
use script::neural_combat::NeuralOutcome;
use script::surface::{self, LentOutcome, SurfaceFactory, SurfaceStart, SurfaceWake, TickOutcome};
use script::team::{MemberState, MemberView, SignalValue, SignalView, TeamSnapshot};
use script_luau::{api_members, read_manifest, Kind, LuauStartCard, LuauSurfaceFactory};
use serde_json::{json, Value};

const MAX_SYNTHETIC_TICKS: u64 = 12;
const OPERATOR_PATHS: [&str; 5] = ["/Volumes/", "/Users/", "/home/", ".274bot", "dev-scratch"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        return Ok(());
    }

    if args.iter().any(|a| a == "--print-api-members") {
        let members: Vec<Value> = api_members()
            .map(|m| {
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
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&members)?);
        return Ok(());
    }

    let mut file_arg: Option<PathBuf> = None;
    let mut dir_arg: Option<PathBuf> = None;
    let mut jsonl_arg: Option<PathBuf> = None;
    let mut out_arg: Option<PathBuf> = None;
    let mut summary_arg: Option<PathBuf> = None;
    let mut strip_fences = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => {
                i += 1;
                file_arg = Some(PathBuf::from(
                    args.get(i).ok_or("missing path after --file")?,
                ));
            }
            "--dir" => {
                i += 1;
                dir_arg = Some(PathBuf::from(
                    args.get(i).ok_or("missing path after --dir")?,
                ));
            }
            "--jsonl" => {
                i += 1;
                jsonl_arg = Some(PathBuf::from(
                    args.get(i).ok_or("missing path after --jsonl")?,
                ));
                strip_fences = true;
            }
            "--out" => {
                i += 1;
                out_arg = Some(PathBuf::from(
                    args.get(i).ok_or("missing path after --out")?,
                ));
            }
            "--summary" => {
                i += 1;
                summary_arg = Some(PathBuf::from(
                    args.get(i).ok_or("missing path after --summary")?,
                ));
            }
            "--strip-fences" => strip_fences = true,
            other => return Err(format!("unknown argument: {other}").into()),
        }
        i += 1;
    }

    let valid_members: BTreeSet<String> = api_members().map(|m| m.path.to_owned()).collect();
    let valid_namespaces: BTreeSet<String> = valid_members
        .iter()
        .filter_map(|p| p.split_once('.').map(|(ns, _)| ns.to_owned()))
        .collect();

    let mut receipts = Vec::new();

    if let Some(path) = file_arg {
        let code = fs::read_to_string(&path)?;
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("script")
            .to_owned();
        let input = VerifyInput {
            id,
            domain: None,
            split: None,
            code: if strip_fences {
                extract_luau_code(&code)
            } else {
                code
            },
            expected_apis: Vec::new(),
            expected_native_kinds: Vec::new(),
        };
        let receipt = verify_one(&input, &valid_members, &valid_namespaces);
        if out_arg.is_none() {
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        }
        receipts.push(receipt);
    } else if let Some(dir) = dir_arg {
        let mut files = Vec::new();
        collect_luau_files(&dir, &mut files)?;
        files.sort();
        for path in files {
            let code = fs::read_to_string(&path)?;
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("script")
                .to_owned();
            let input = VerifyInput {
                id,
                domain: None,
                split: None,
                code: if strip_fences {
                    extract_luau_code(&code)
                } else {
                    code
                },
                expected_apis: Vec::new(),
                expected_native_kinds: Vec::new(),
            };
            receipts.push(verify_one(&input, &valid_members, &valid_namespaces));
        }
    } else if let Some(jsonl_path) = jsonl_arg {
        let file = File::open(&jsonl_path)?;
        let reader = BufReader::new(file);
        for (line_idx, line_res) in reader.lines().enumerate() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let obj: Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("invalid JSON on line {}: {e}", line_idx + 1))?;
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("row_{}", line_idx + 1));
            let domain = obj.get("domain").and_then(Value::as_str).map(str::to_owned);
            let split = obj.get("split").and_then(Value::as_str).map(str::to_owned);
            let raw_code = obj
                .get("code")
                .or_else(|| obj.get("generated"))
                .or_else(|| obj.get("completion"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let code = if strip_fences {
                extract_luau_code(raw_code)
            } else {
                raw_code.to_owned()
            };
            let expected_apis = json_str_list(obj.get("expected_apis"));
            let expected_native_kinds = json_str_list(obj.get("expected_native_kinds"));
            let input = VerifyInput {
                id,
                domain,
                split,
                code,
                expected_apis,
                expected_native_kinds,
            };
            receipts.push(verify_one(&input, &valid_members, &valid_namespaces));
        }
    } else {
        print_usage();
        return Err("provide one of --file, --dir, --jsonl, or --print-api-members".into());
    }

    if let Some(out_path) = out_arg {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut writer = BufWriter::new(File::create(&out_path)?);
        for r in &receipts {
            serde_json::to_writer(&mut writer, r)?;
            writer.write_all(b"\n")?;
        }
        writer.flush()?;
    } else if receipts.len() > 1 {
        for r in &receipts {
            println!("{}", serde_json::to_string(r)?);
        }
    }

    let summary = build_summary(&receipts, &valid_members);
    if let Some(summary_path) = summary_arg {
        if let Some(parent) = summary_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(&summary_path, serde_json::to_string_pretty(&summary)?)?;
    } else if receipts.len() > 1 {
        eprintln!("{}", serde_json::to_string_pretty(&summary)?);
    }

    Ok(())
}

fn print_usage() {
    eprintln!(
        "usage: verify_luau_corpus [--print-api-members] [--file PATH | --dir DIR | --jsonl PATH] [--out PATH] [--summary PATH] [--strip-fences]"
    );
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
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_luau_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("luau") {
            out.push(path);
        }
    }
    Ok(())
}

fn extract_luau_code(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(fence_pos) = trimmed.find("```") {
        let after_open = &trimmed[fence_pos + 3..];
        let body_start = after_open.find('\n').map_or(0, |idx| idx + 1);
        let body = &after_open[body_start..];
        if let Some(close_pos) = body.find("```") {
            return body[..close_pos].trim().to_owned();
        }
        return body.trim().to_owned();
    }
    trimmed.to_owned()
}

struct VerifyInput {
    id: String,
    domain: Option<String>,
    split: Option<String>,
    code: String,
    expected_apis: Vec<String>,
    expected_native_kinds: Vec<String>,
}

fn verify_one(
    input: &VerifyInput,
    valid_members: &BTreeSet<String>,
    valid_namespaces: &BTreeSet<String>,
) -> Value {
    let started = Instant::now();
    let code = &input.code;
    let line_count = code.lines().count();
    let byte_count = code.len();

    let operator_path_hits: Vec<&str> = OPERATOR_PATHS
        .iter()
        .copied()
        .filter(|pat| code.contains(pat))
        .collect();

    let mut manifest_ok = false;
    let mut manifest_error: Option<String> = None;
    let mut manifest_name: Option<String> = None;
    let mut manifest_category: Option<String> = None;
    let mut manifest_tags: Vec<String> = Vec::new();
    let mut settings_keys: Vec<String> = Vec::new();

    match read_manifest(code) {
        Ok(read) => {
            let m = read.manifest();
            manifest_name = Some(m.name().to_owned());
            manifest_category = Some(m.category().to_owned());
            manifest_tags = m.tags().iter().map(|t| (*t).to_owned()).collect();
            settings_keys = m
                .settings_schema()
                .iter()
                .map(|def| def.id.clone())
                .collect();
            if m.api_version() != 2 {
                manifest_error = Some(format!("expected apiVersion=2, got {}", m.api_version()));
            } else if m.capabilities() != DeclaredHostCapabilities::EMPTY {
                manifest_error = Some("capabilities must be empty".to_owned());
            } else if !operator_path_hits.is_empty() {
                manifest_error = Some(format!("contains operator paths: {operator_path_hits:?}"));
            } else {
                manifest_ok = true;
            }
        }
        Err(err) => {
            manifest_error = Some(format!("{err}"));
        }
    }

    let (used_apis, hallucinated_apis) = scan_api_references(code, valid_members, valid_namespaces);
    let api_static_ok = hallucinated_apis.is_empty() && !used_apis.is_empty();

    let mut compile_ok = false;
    let mut compile_error: Option<String> = None;

    let mut exec_ok = false;
    let mut ticks_run: u64 = 0;
    let mut stopped_cleanly = false;
    let mut stop_reason: Option<String> = None;
    let mut runtime_errors: Vec<String> = Vec::new();
    let mut paint_errors: Vec<String> = Vec::new();
    let mut paint_ops: usize = 0;
    let mut logs: Vec<String> = Vec::new();
    let mut emitted_native_kinds: BTreeSet<String> = BTreeSet::new();
    let mut emitted_interacts: BTreeSet<String> = BTreeSet::new();
    let mut stop_ok = false;

    if manifest_ok {
        let settings_bag = default_settings_bag(code);
        let start = SurfaceStart {
            card: Arc::new(LuauStartCard::new(input.id.as_str(), code.as_str())),
            settings_bag: Some(Arc::new(settings_bag)),
            game_data: None,
            named_banks: Arc::default(),
            wilderness_rules: surface::no_wilderness(),
            loadouts: Arc::default(),
        };
        match LuauSurfaceFactory.spawn(
            &start,
            ExecutionId::first(RunKey {
                slot: 1,
                run: 1,
                session: 1,
            }),
            Arc::new(RecoveryHintsCell::default()),
            Truth::Unknown,
        ) {
            Ok(mut run) => {
                compile_ok = true;
                let world = SyntheticWorld::new();
                let mut pending_seats: Vec<(RequestId, NativeKind, SeatStartArgs)> = Vec::new();
                let mut pending_walk: Option<(u64, i32, i32, i32)> = None;
                let mut seat_seq: u64 = 0;
                let mut walk_seq: u64 = 0;

                for tick_num in 1..=MAX_SYNTHETIC_TICKS {
                    ticks_run = tick_num;
                    let mut seat_results: Vec<SeatResult> = Vec::new();
                    let mut encoded_values: Vec<(RequestId, Vec<u8>)> = Vec::new();
                    let mut combat_end: Option<CombatEnd> = None;
                    let mut gather_end: Option<GatherEnd> = None;
                    let mut progress_page: Option<ProgressPage> = None;

                    for (id, kind, args) in pending_seats.drain(..) {
                        seat_seq += 1;
                        seat_results.push(SeatResult {
                            id,
                            seq: seat_seq,
                            outcome: SeatTerminal::Done,
                            prior_parent: None,
                            session: None,
                            authority_revoked: false,
                        });
                        match kind {
                            NativeKind::Combat => {
                                combat_end = Some(synthetic_combat_end(id, &args));
                            }
                            NativeKind::Gather => {
                                gather_end = Some(GatherEnd::Stopped {
                                    token: id.get(),
                                    counts: GatherCounts {
                                        yielded: 28,
                                        dropped: 0,
                                        deposited: 28,
                                        trips: 1,
                                        xp: 700,
                                    },
                                });
                            }
                            NativeKind::QuestProgress => {
                                let qname = match &args {
                                    SeatStartArgs::QuestProgress { name, .. } => name.clone(),
                                    _ => "cook".to_owned(),
                                };
                                progress_page = Some(synthetic_progress_page(id, &qname));
                            }
                            NativeKind::Acquire => {
                                let qty = match &args {
                                    SeatStartArgs::Acquire(a) => a.qty,
                                    _ => 1,
                                };
                                let receipt = AcquireSeatReceipt {
                                    ok: true,
                                    complete: true,
                                    status: "done".to_owned(),
                                    held: qty,
                                    bought: 0,
                                    deposited: 0,
                                    steps: 1,
                                    coins: 0,
                                    trips: 1,
                                    reason: None,
                                };
                                if let Ok(bytes) = script::channel::encode(&json!(receipt)) {
                                    encoded_values.push((id, bytes));
                                }
                            }
                            NativeKind::Shop => {
                                let receipt = KeeperBuyReceipt {
                                    bought: 5,
                                    held: 5,
                                    refusal: None,
                                };
                                if let Ok(bytes) = script::channel::encode(&json!(receipt)) {
                                    encoded_values.push((id, bytes));
                                }
                            }
                            _ => {}
                        }
                    }

                    let seat_val_refs: Vec<SeatResultValue<'_>> = encoded_values
                        .iter()
                        .map(|(id, bytes)| SeatResultValue {
                            id: *id,
                            value: bytes.as_slice(),
                        })
                        .collect();

                    let mut snap = world.snapshot(tick_num);
                    if let Some((_, wx, wz, wl)) = pending_walk {
                        snap.here = Some(TileInput {
                            x: wx,
                            z: wz,
                            level: wl,
                        });
                    }

                    let mut facts = world.native_facts();
                    if !seat_results.is_empty() {
                        if let Ok(page) = SeatPageInput::new(&[], &seat_results, &[], 0)
                            .and_then(|p| p.with_result_values(&seat_val_refs))
                        {
                            facts.seat_page = Some(page);
                        }
                    }
                    if let Some((wid, wx, wz, wl)) = pending_walk.take() {
                        walk_seq += 1;
                        facts.walk_outcome_seq = walk_seq;
                        facts.walk_outcome_generation = 1;
                        facts.walk_outcome_request_id = wid;
                        facts.walk_outcome_x = wx;
                        facts.walk_outcome_z = wz;
                        facts.walk_outcome_level = wl;
                        facts.walk_outcome_failed = false;
                        facts.local_player_moving = Some(false);
                    }
                    facts.api_combat_outcome = combat_end.as_ref();
                    facts.api_gather_outcome = gather_end.as_ref();
                    facts.api_progress = progress_page.as_ref();

                    let lent = run.dispatch_lent(
                        SurfaceWake::Tick { held: false },
                        tick_num,
                        tick_num,
                        &snap,
                        facts,
                    );
                    if lent != LentOutcome::Accepted {
                        runtime_errors.push(format!("tick {tick_num}: dispatch returned {lent:?}"));
                        break;
                    }

                    for outcome in run.drain_tick_outcomes() {
                        if let TickOutcome::Error { message, .. } = outcome {
                            runtime_errors.push(format!("tick {tick_num}: {message}"));
                        }
                    }

                    for line in run.drain_logs() {
                        if logs.len() < 32 {
                            logs.push(line);
                        }
                    }

                    if let Some(frame) = run.paint() {
                        paint_ops = paint_ops.max(frame.canvas.len());
                        for line in &frame.lines {
                            paint_errors.push(line.clone());
                        }
                    }

                    for batch in run.drain_seat_batches() {
                        for start in &batch.batch.starts {
                            let label = native_kind_label(start.kind, &start.args);
                            emitted_native_kinds.insert(label);
                            pending_seats.push((start.id, start.kind, start.args.clone()));
                        }
                        for row in &batch.batch.reqs {
                            if let Some(tag) = interact_label(&row.request) {
                                emitted_interacts.insert(tag);
                            }
                            match row.request {
                                InteractReq::Walk {
                                    x,
                                    z,
                                    level,
                                    request_id,
                                    ..
                                }
                                | InteractReq::WalkNear {
                                    x,
                                    z,
                                    level,
                                    request_id,
                                    ..
                                } => {
                                    emitted_native_kinds.insert("Walk".to_owned());
                                    if request_id != 0 {
                                        pending_walk = Some((request_id, x, z, level));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }

                    if let Some(receipt) = run.script_stop_receipt() {
                        stopped_cleanly = true;
                        stop_reason = Some(receipt.reason);
                        break;
                    }
                    if !runtime_errors.is_empty() || !paint_errors.is_empty() {
                        break;
                    }
                }

                let (tx, rx) = mpsc::channel();
                run.stop(tx);
                if let Ok(_done) = rx.recv() {
                    stop_ok = true;
                }

                exec_ok = runtime_errors.is_empty() && paint_errors.is_empty() && stop_ok;
            }
            Err(err) => {
                compile_error = Some(format!("{err}"));
            }
        }
    }

    let missing_expected_apis: Vec<String> = input
        .expected_apis
        .iter()
        .filter(|api| !used_apis.contains(*api))
        .cloned()
        .collect();
    let expected_api_recall = if input.expected_apis.is_empty() {
        1.0
    } else {
        (input.expected_apis.len() - missing_expected_apis.len()) as f64
            / input.expected_apis.len() as f64
    };
    let missing_expected_natives: Vec<String> = input
        .expected_native_kinds
        .iter()
        .filter(|k| !emitted_native_kinds.contains(*k))
        .cloned()
        .collect();
    let behavior_ok = missing_expected_apis.is_empty() && missing_expected_natives.is_empty();
    let tier4_pass = manifest_ok && compile_ok && exec_ok && api_static_ok && behavior_ok;

    json!({
        "id": input.id,
        "domain": input.domain,
        "split": input.split,
        "line_count": line_count,
        "byte_count": byte_count,
        "tier1_manifest_ok": manifest_ok,
        "tier2_compile_ok": compile_ok,
        "tier3_exec_ok": exec_ok,
        "tier4_api_static_ok": api_static_ok,
        "tier4_behavior_ok": behavior_ok,
        "tier4_pass": tier4_pass,
        "manifest_name": manifest_name,
        "manifest_category": manifest_category,
        "manifest_tags": manifest_tags,
        "settings_keys": settings_keys,
        "manifest_error": manifest_error,
        "compile_error": compile_error,
        "ticks_run": ticks_run,
        "stopped_cleanly": stopped_cleanly,
        "stop_reason": stop_reason,
        "paint_ops": paint_ops,
        "runtime_errors": runtime_errors,
        "paint_errors": paint_errors,
        "used_apis": used_apis.into_iter().collect::<Vec<_>>(),
        "hallucinated_apis": hallucinated_apis.into_iter().collect::<Vec<_>>(),
        "emitted_native_kinds": emitted_native_kinds.into_iter().collect::<Vec<_>>(),
        "emitted_interacts": emitted_interacts.into_iter().collect::<Vec<_>>(),
        "expected_api_recall": expected_api_recall,
        "missing_expected_apis": missing_expected_apis,
        "missing_expected_natives": missing_expected_natives,
        "logs_sample": logs,
        "wall_ms": (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
    })
}

fn default_settings_bag(code: &str) -> SettingsBag {
    let mut bag = SettingsBag::new();
    if let Ok(read) = read_manifest(code) {
        for def in read.manifest().settings_schema() {
            if def.id == "team" && def.default.as_deref() == Some("") {
                bag.insert(def.id.clone(), json!("alice, bob, carol, dave"));
            }
        }
    }
    bag
}

fn synthetic_combat_end(id: RequestId, args: &SeatStartArgs) -> CombatEnd {
    #[cfg(feature = "neural-combat")]
    if matches!(args, SeatStartArgs::Neural(_)) {
        return CombatEnd::Neural {
            token: id.get(),
            outcome: NeuralOutcome::TargetNpcDead,
            ticks: 42,
            error: None,
        };
    }
    let _ = args;
    CombatEnd::Fought {
        token: id.get(),
        report: CombatSummary {
            end: ReportEnd::Killed,
            reason: None,
            npc_type: 81,
            ticks: 18,
            swings: 6,
            casts: 0,
            damage_taken: 4,
            food: 1,
            prayer_doses: 0,
            boost_doses: 0,
            antifire_doses: 0,
            protect_switches: 0,
            pvp_source: Some(PvpSource::Request),
        },
    }
}

fn synthetic_progress_page(id: RequestId, quest: &str) -> ProgressPage {
    ProgressPage::Done {
        token: id.get(),
        row: Arc::new(QuestProgressRow {
            quest: Arc::from(quest),
            display: Arc::from(quest),
            colour: QuestListStatus::InProgress,
            stage: Knowledge::Known(Arc::from("stage:1")),
            rule: Knowledge::Unknown(Gap {
                code: Arc::from("synthetic"),
                sources: Arc::from([]),
            }),
            complete: Truth::False,
            flags: Arc::from([ProgressFlag {
                flag: FactKey(Arc::from("started")),
                truth: Truth::True,
                count: Some(1),
            }]),
            evidence: EvidenceStamp {
                run: RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 1,
                sequence: 1,
            },
            journal_read: true,
            binding: Arc::from(quest),
            role: Some(Arc::from("solo")),
        }),
    }
}

fn native_kind_label(kind: NativeKind, args: &SeatStartArgs) -> String {
    #[cfg(feature = "neural-combat")]
    if matches!(args, SeatStartArgs::Neural(_)) {
        return "NeuralCombat".to_owned();
    }
    let _ = args;
    format!("{kind:?}")
}

fn interact_label(req: &InteractReq) -> Option<String> {
    if matches!(
        req,
        InteractReq::LoopSettled | InteractReq::WaitEnqueued | InteractReq::WaitSettled
    ) {
        return None;
    }
    let dbg = format!("{req:?}");
    let head = dbg
        .split([' ', '{', '('])
        .next()
        .unwrap_or("Interact")
        .to_owned();
    Some(head)
}

fn scan_api_references(
    code: &str,
    valid_members: &BTreeSet<String>,
    valid_namespaces: &BTreeSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let stripped = strip_comments_and_strings(code);
    let bytes = stripped.as_bytes();
    let mut used = BTreeSet::new();
    let mut hallucinated = BTreeSet::new();
    let mut i = 0;

    while i + 4 < bytes.len() {
        let at_api = bytes[i..].starts_with(b"api.");
        let boundary_ok = i == 0 || !is_ident_char(bytes[i - 1]);
        if at_api && boundary_ok {
            let start1 = i + 4;
            let end1 = take_ident(bytes, start1);
            if end1 > start1 {
                let first = String::from_utf8_lossy(&bytes[start1..end1]);
                if end1 < bytes.len() && bytes[end1] == b'.' {
                    let start2 = end1 + 1;
                    let end2 = take_ident(bytes, start2);
                    if end2 > start2 {
                        let second = String::from_utf8_lossy(&bytes[start2..end2]);
                        let path = format!("{first}.{second}");
                        if valid_members.contains(&path) {
                            used.insert(path);
                        } else {
                            hallucinated.insert(path);
                        }
                        i = end2;
                        continue;
                    }
                }
                if valid_members.contains(first.as_ref()) {
                    used.insert(first.into_owned());
                } else if !valid_namespaces.contains(first.as_ref()) {
                    hallucinated.insert(first.into_owned());
                }
                i = end1;
                continue;
            }
        }
        i += 1;
    }

    (used, hallucinated)
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn take_ident(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && is_ident_char(bytes[pos]) {
        pos += 1;
    }
    pos
}

fn strip_comments_and_strings(code: &str) -> String {
    let bytes = code.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(b' ');
            continue;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(b' ');
            continue;
        }
        out.push(if b.is_ascii() { b } else { b' ' });
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn build_summary(receipts: &[Value], valid_members: &BTreeSet<String>) -> Value {
    let total = receipts.len();
    let count_bool = |key: &str| {
        receipts
            .iter()
            .filter(|r| r.get(key).and_then(Value::as_bool) == Some(true))
            .count()
    };
    let mut api_counts: BTreeMap<String, usize> =
        valid_members.iter().map(|m| (m.clone(), 0)).collect();
    let mut by_domain: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut hallucinated_total = 0usize;

    for r in receipts {
        let dom = r
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or("untagged")
            .to_owned();
        let entry = by_domain.entry(dom).or_insert((0, 0));
        entry.0 += 1;
        if r.get("tier4_pass").and_then(Value::as_bool) == Some(true) {
            entry.1 += 1;
        }
        if let Some(arr) = r.get("used_apis").and_then(Value::as_array) {
            for v in arr {
                if let Some(name) = v.as_str() {
                    *api_counts.entry(name.to_owned()).or_insert(0) += 1;
                }
            }
        }
        if let Some(arr) = r.get("hallucinated_apis").and_then(Value::as_array) {
            if !arr.is_empty() {
                hallucinated_total += 1;
            }
        }
    }

    let covered = api_counts.values().filter(|&&c| c > 0).count();
    let uncovered: Vec<String> = api_counts
        .iter()
        .filter(|(_, &c)| c == 0)
        .map(|(k, _)| k.clone())
        .collect();

    let domain_summary: BTreeMap<String, Value> = by_domain
        .into_iter()
        .map(|(k, (n, pass))| (k, json!({ "total": n, "tier4_pass": pass })))
        .collect();

    json!({
        "total": total,
        "tier1_manifest_pass": count_bool("tier1_manifest_ok"),
        "tier2_compile_pass": count_bool("tier2_compile_ok"),
        "tier3_exec_pass": count_bool("tier3_exec_ok"),
        "tier4_api_static_pass": count_bool("tier4_api_static_ok"),
        "tier4_behavior_pass": count_bool("tier4_behavior_ok"),
        "tier4_full_pass": count_bool("tier4_pass"),
        "scripts_with_hallucinated_apis": hallucinated_total,
        "api_members_total": valid_members.len(),
        "api_members_covered": covered,
        "api_members_uncovered": uncovered,
        "api_member_counts": api_counts,
        "by_domain": domain_summary,
    })
}

struct SyntheticWorld {
    stats: Vec<StatInput<'static>>,
    inv: Vec<ItemRowInput<'static>>,
    equipment: Vec<ItemRowInput<'static>>,
    bank: Vec<ItemRowInput<'static>>,
    npcs: Vec<SceneEntityInput<'static>>,
    locs: Vec<SceneEntityInput<'static>>,
    ground: Vec<GroundItemInput<'static>>,
    quests: Vec<QuestStatusInput<'static>>,
    puzzle_items: Vec<ItemRowInput<'static>>,
    route_hops: Vec<InspectHopInput<'static>>,
    team: TeamSnapshot,
}

impl SyntheticWorld {
    fn new() -> Self {
        let stats = vec![
            stat(0, "Attack", 75, 75, 1_210_421),
            stat(1, "Defence", 70, 70, 737_627),
            stat(2, "Strength", 78, 78, 1_629_200),
            stat(3, "Hitpoints", 85, 85, 3_258_594),
            stat(4, "Ranged", 75, 75, 1_210_421),
            stat(5, "Prayer", 70, 70, 737_627),
            stat(6, "Magic", 75, 75, 1_210_421),
            stat(7, "Cooking", 65, 65, 449_428),
            stat(8, "Woodcutting", 65, 65, 449_428),
            stat(9, "Fletching", 60, 60, 273_742),
            stat(10, "Fishing", 65, 65, 449_428),
            stat(11, "Firemaking", 55, 55, 166_636),
            stat(12, "Crafting", 55, 55, 166_636),
            stat(13, "Smithing", 55, 55, 166_636),
            stat(14, "Mining", 65, 65, 449_428),
            stat(15, "Herblore", 50, 50, 101_333),
            stat(16, "Agility", 55, 55, 166_636),
            stat(17, "Thieving", 55, 55, 166_636),
        ];

        let inv = vec![
            item(385, "Shark", 1, 0),
            item(385, "Shark", 1, 1),
            item(379, "Lobster", 1, 2),
            item(2434, "Prayer potion(4)", 1, 3),
            item(526, "Bones", 1, 4),
            item(1511, "Logs", 1, 5),
            item(590, "Tinderbox", 1, 6),
            item(946, "Knife", 1, 7),
            item(331, "Raw salmon", 1, 8),
            item(440, "Iron ore", 1, 9),
            item(995, "Coins", 25_000, 10),
            item(2552, "Ring of dueling(8)", 1, 11),
            item(954, "Rope", 1, 12),
            item(1333, "Rune scimitar", 1, 13),
        ];

        let equipment = vec![
            item(1163, "Rune full helm", 1, 0),
            item(1135, "Dragonhide body", 1, 4),
            item(1333, "Rune scimitar", 1, 3),
            item(892, "Rune arrow", 250, 13),
        ];

        let bank = vec![
            item(385, "Shark", 200, 0),
            item(379, "Lobster", 500, 1),
            item(2434, "Prayer potion(4)", 80, 2),
            item(526, "Bones", 300, 3),
            item(3144, "Cooked karambwan", 120, 4),
            item(995, "Coins", 500_000, 5),
            item(1511, "Logs", 400, 6),
            item(440, "Iron ore", 250, 7),
            item(2351, "Iron bar", 100, 8),
        ];

        let npcs = vec![
            entity(1, 82, "Lesser demon", 3224, 3218, 79, 79),
            entity(2, 117, "Hill Giant", 3225, 3220, 35, 35),
            entity(3, 81, "Cow", 3221, 3219, 8, 8),
            entity(4, 9, "Guard", 3220, 3217, 22, 22),
            entity(5, 1158, "Kalphite Queen", 3226, 3218, 255, 255),
            entity(6, 520, "Shop keeper", 3223, 3216, 0, 0),
            entity(7, 494, "Banker", 3221, 3216, 0, 0),
        ];

        let locs = vec![
            entity(10, 2213, "Bank booth", 3221, 3215, 0, 0),
            entity(11, 1281, "Oak", 3225, 3217, 0, 0),
            entity(12, 2728, "Range", 3220, 3220, 0, 0),
            entity(13, 1759, "Ladder", 3224, 3221, 0, 0),
            entity(14, 1551, "Gate", 3226, 3220, 0, 0),
            entity(15, 2783, "Anvil", 3219, 3219, 0, 0),
            entity(16, 2092, "Rocks", 3227, 3216, 0, 0),
        ];

        let ground = vec![
            GroundItemInput::new(entity(20, 536, "Dragon bones", 3223, 3219, 0, 0), 1),
            GroundItemInput::new(entity(21, 995, "Coins", 3222, 3219, 0, 0), 250),
            GroundItemInput::new(entity(22, 526, "Bones", 3221, 3218, 0, 0), 1),
        ];

        let quests = vec![
            QuestStatusInput {
                name: "Cook's Assistant",
                status: "inProgress",
                component_id: Some(7333),
            },
            QuestStatusInput {
                name: "Dragon Slayer",
                status: "notStarted",
                component_id: Some(7383),
            },
            QuestStatusInput {
                name: "Lost City",
                status: "complete",
                component_id: Some(7367),
            },
        ];

        let puzzle_items = vec![
            item(2749, "Puzzle piece", 1, 0),
            item(2750, "Puzzle piece", 1, 1),
        ];

        let route_hops = vec![InspectHopInput {
            kind: "door",
            loc_id: 1530,
            loc_name: "Door",
            action: "Open",
            option: 1,
            ticks: 2,
            from_x: 3222,
            from_z: 3218,
            from_level: 0,
            to_x: 3223,
            to_z: 3218,
            to_level: 0,
        }];

        let team = TeamSnapshot {
            role: 1,
            leader: Some(1),
            members: vec![
                MemberView {
                    name: "alice".to_owned(),
                    state: MemberState::Active,
                },
                MemberView {
                    name: "bob".to_owned(),
                    state: MemberState::Active,
                },
                MemberView {
                    name: "carol".to_owned(),
                    state: MemberState::Active,
                },
                MemberView {
                    name: "dave".to_owned(),
                    state: MemberState::Active,
                },
            ],
            signals: vec![
                SignalView {
                    kind: "stage".to_owned(),
                    owner: Some(1),
                    latched: false,
                    value: SignalValue::Str("ready".to_owned()),
                },
                SignalView {
                    kind: "phase".to_owned(),
                    owner: None,
                    latched: true,
                    value: SignalValue::Str("engage".to_owned()),
                },
            ],
        };

        Self {
            stats,
            inv,
            equipment,
            bank,
            npcs,
            locs,
            ground,
            quests,
            puzzle_items,
            route_hops,
            team,
        }
    }

    fn snapshot(&self, tick: u64) -> SnapshotInput<'_> {
        SnapshotInput {
            tick,
            here: Some(TileInput {
                x: 3222,
                z: 3218,
                level: 0,
            }),
            ingame: true,
            inv: &self.inv,
            inv_size: 28,
            stats: &self.stats,
            booths: &[],
            nearest_booth: None,
            banks: &[],
            bank: &self.bank,
            bank_side: &[],
            bank_open: true,
            bank_loaded: true,
            bank_generation: 1,
            count_dialog_open: false,
            withdraw_x_result_seq: 0,
            withdraw_x_result: false,
            bank_op_result_seq: 0,
            bank_op_result: false,
            hold: false,
            ours: false,
            npcs: &self.npcs,
            locs: &self.locs,
            players: &[],
            ground: &self.ground,
            equipment: &self.equipment,
            chat_open: false,
            chat_continue: false,
            chat_text: None,
            chat_options: &[],
            side_tab: -1,
            varps: &[],
            combat_styles: &[],
            run_energy: 82,
            run_enabled: true,
            retaliate_enabled: true,
            my_name: Some("alice"),
            in_combat: false,
            animating: false,
            main_modal_id: -1,
            chat_modal_id: -1,
            make_products: &[],
            side_tab_ifaces: &[],
            spell_buttons: &[],
            chat_lines: &[],
            bank_note_on: -1,
            bank_note_off: -1,
            scene_state: 2,
            weight: 12,
            combat_level: 92,
            camera_yaw: 0,
            camera_pitch: 128,
            teleports_enabled: true,
            self_slot: 1,
            trade_offer_open: false,
            trade_confirm_open: false,
            trade_partner: None,
            trade_mine: &[],
            trade_theirs: &[],
            trade_side: &[],
            trade_accept_id: -1,
            trade_decline_id: -1,
            shop_open: false,
            shop_stock: &[],
            reach: ReachViewInput::UNAVAILABLE,
            attacked_by_player: false,
            self_target_kind: 0,
            self_target_index: -1,
            widgets: &[],
            user_move_intent_seq: 0,
            walk_outcome_cancel_reason: WalkCancelReason::default(),
        }
    }

    fn native_facts(&self) -> NativeFactsInput<'_> {
        NativeFactsInput {
            stats_ready: true,
            inv_ready: true,
            bank_side_ready: true,
            quest_statuses: Some(&self.quests),
            puzzle_board: Some(PuzzleBoardInput {
                component_id: 6980,
                size: 25,
                items: &self.puzzle_items,
                generation: 1,
            }),
            route_inspect: RouteInspectFactsInput {
                latest: RouteInspectTerminalInput {
                    seq: 1,
                    generation: 1,
                    request_id: 0,
                    ok: true,
                    reason: None,
                    bank_planned: false,
                    ticks: 14.0,
                    terminal: Some(TileInput {
                        x: 3223,
                        z: 3218,
                        level: 0,
                    }),
                    hops: &self.route_hops,
                },
                ..Default::default()
            },
            team: Some(&self.team),
            ..Default::default()
        }
    }
}

const fn stat(
    index: i32,
    name: &'static str,
    base: i32,
    effective: i32,
    xp: i32,
) -> StatInput<'static> {
    StatInput {
        index,
        name,
        xp,
        base,
        effective,
    }
}

const fn item(id: i32, name: &'static str, count: i32, slot: i32) -> ItemRowInput<'static> {
    ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot,
    }
}

const fn entity(
    index: i32,
    id: i32,
    name: &'static str,
    x: i32,
    z: i32,
    health: i32,
    max_health: i32,
) -> SceneEntityInput<'static> {
    SceneEntityInput {
        index,
        id,
        name: Some(name),
        x,
        z,
        level: 0,
        distance: 2,
        health,
        max_health,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &[],
        reachable: true,
        reachable_adj: true,
        combat_level: 40,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: x,
        nz: z,
        shape: 10,
        angle: 0,
    }
}
