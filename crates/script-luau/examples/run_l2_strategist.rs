//! Pure-Rust CPU runner & parity checker for `.274l2` L2 Strategist binaries.
//!
//! Usage:
//!   cargo run --release --locked -p script-luau --example run_l2_strategist -- \
//!     --model /path/to/274bot_l2_v1.274l2 --prompt "Write a nav-wedge recovery script..."
//!   cargo run --release --locked -p script-luau --example run_l2_strategist -- \
//!     --model /path/to/274bot_l2_v1.274l2 --parity /path/to/parity_vector.json

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use script_luau::l2::LocalL2Strategist;
use script_luau::verify::{run_verified_repair_loop, RepairLoopConfig, VerifyWorldMode};
use serde_json::Value;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let model_path = flag_value(&args, "--model")
        .ok_or("usage: run_l2_strategist --model PATH [--prompt TEXT | --parity PATH] [--world nominal|nav-wedge]")?;
    let t_load = Instant::now();
    let mut strat = LocalL2Strategist::load_274l2_file(&PathBuf::from(&model_path))?;
    eprintln!(
        "Loaded {} in {:.1} ms: {:?}",
        model_path,
        t_load.elapsed().as_secs_f64() * 1000.0,
        strat.model_info()
    );
    if let Some(parity_path) = flag_value(&args, "--parity") {
        return check_parity(&strat, &PathBuf::from(parity_path));
    }
    let prompt = flag_value(&args, "--prompt")
        .unwrap_or_else(|| "Write a 274bot Luau v2 nav-wedge recovery script that walks to Varrock Center (3212, 3428, 0).".to_owned());
    let world_mode = match flag_value(&args, "--world").as_deref() {
        Some("nav-wedge") | Some("nav_wedge") => VerifyWorldMode::NavWedge,
        _ => VerifyWorldMode::Nominal,
    };
    run_prompt(&mut strat, &prompt, world_mode)
}

fn json_usize_vec(val: &Value, key: &str) -> Result<Vec<usize>, Box<dyn std::error::Error>> {
    let arr = val[key]
        .as_array()
        .ok_or_else(|| format!("missing {key}"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(n) = item.as_u64() {
            out.push(n as usize);
        }
    }
    Ok(out)
}

fn json_f32_vec(val: &Value, key: &str) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let arr = val[key]
        .as_array()
        .ok_or_else(|| format!("missing {key}"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(n) = item.as_f64() {
            out.push(n as f32);
        }
    }
    Ok(out)
}

fn check_parity(
    strat: &LocalL2Strategist,
    parity_path: &PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let v: Value = serde_json::from_str(&fs::read_to_string(parity_path)?)?;
    let prompt_ids = json_usize_vec(&v, "prompt_ids")?;
    let expected_top8 = json_usize_vec(&v, "first_step_top8_ids")?;
    let expected_logits = json_f32_vec(&v, "first_step_top8_logits")?;
    let expected_gen24 = json_usize_vec(&v, "greedy_24_token_ids")?;

    let t0 = Instant::now();
    let (logits, gen24) = strat.decode_greedy_ids(&prompt_ids, expected_gen24.len(), None);
    let wall = t0.elapsed().as_secs_f64();
    let mut max_err = 0.0f32;
    for (&tid, &exp_l) in expected_top8.iter().zip(expected_logits.iter()) {
        max_err = max_err.max((logits[tid] - exp_l).abs());
    }
    let exact_matches = gen24
        .iter()
        .zip(expected_gen24.iter())
        .filter(|(a, b)| a == b)
        .count();
    let tps = (prompt_ids.len() + gen24.len()) as f64 / wall.max(1e-6);
    println!(
        "PARITY: max_top8_logit_err={max_err:.6} exact_24_tok_match={exact_matches}/{} wall={wall:.2}s ({tps:.1} tok/s CPU)",
        expected_gen24.len(),
    );
    if max_err > 0.05 || exact_matches < expected_gen24.len() {
        return Err(
            format!("parity mismatch: got {gen24:?} vs expected {expected_gen24:?}").into(),
        );
    }
    Ok(())
}

fn run_prompt(
    strat: &mut LocalL2Strategist,
    prompt: &str,
    world_mode: VerifyWorldMode,
) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let config = RepairLoopConfig {
        id: "rust_cpu_l2".to_owned(),
        max_attempts: 3,
        expected_apis: Vec::new(),
        expected_native_kinds: Vec::new(),
        world_mode,
    };
    let outcome = run_verified_repair_loop(strat, prompt, &config)?;
    let wall = t0.elapsed().as_secs_f64();
    println!(
        "RUST CPU L2: passed={} attempts={} wall={wall:.2}s t1={} t2={} t3={} hal={} used={:?}",
        outcome.passed,
        outcome.attempts.len(),
        outcome.final_receipt.tier1_manifest_ok,
        outcome.final_receipt.tier2_compile_ok,
        outcome.final_receipt.tier3_exec_ok,
        outcome.final_receipt.hallucinated_apis.len(),
        outcome.final_receipt.used_apis,
    );
    println!("--- GENERATED LUAU ---\n{}", outcome.final_code);
    Ok(())
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}
