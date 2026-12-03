use super::*;
use client::client::{Client, ClientPlayer};
use client::config::if_type::{ComponentType, IfType, IfTypeMut};
use client::io::ServerProt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod allocator;
mod config;
mod duel;
mod gatherer;
mod phases;
mod prepare;
mod q4_frames;
mod receipts;

/// Env mutation is process-global; serialize these tests.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    keys: Vec<&'static str>,
}

impl EnvGuard {
    fn clear(keys: &[&'static str]) -> Self {
        for k in keys {
            std::env::remove_var(k);
        }
        Self {
            keys: keys.to_vec(),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for k in &self.keys {
            std::env::remove_var(k);
        }
    }
}
fn unit_config(n: usize, workload: Workload) -> Config {
    Config {
        n,
        workload,
        warmup: Duration::from_secs(1),
        observe: Duration::from_secs(1),
        teardown: Duration::from_secs(1),
    }
}

fn phase_fleet(rule: PhaseRule, food: Option<i32>) -> GameplayPhases {
    let mut phases = GameplayPhases {
        rule,
        food_item_id: phase_food_item_id(rule, None),
        slots: ["alice", "bob"]
            .into_iter()
            .map(|name| (name.to_string(), PhaseObservation::default()))
            .collect(),
    };
    for slot in phases.slots.values_mut() {
        slot.observe(rule, 100, true, rule != PhaseRule::Idle, food, false);
    }
    phases.arm();
    phases
}

fn clear_phase_env() -> EnvGuard {
    EnvGuard::clear(&[
        "RS2B0T",
        "BOT_MEMORY_OUTPUT",
        "BOT_MEMORY_SCENARIO",
        "BOT_MEMORY_SUSTAIN",
        "BOT_MEMORY_DIAGNOSTICS",
        "BOT_MEMORY_SINGLE_RENDERER",
        "BOT_MEMORY_RENDER_POLICY",
    ])
}

fn empty_play() -> Play {
    crate::run_with_io(
        &crate::PlayOptions {
            host: "127.0.0.1".into(),
            transport: crate::Transport::Tcp,
            port: 43594,
            cache_dir: "/tmp".into(),
            lowmem: true,
            mainland: false,
        },
        vec![],
        |_| (None, None),
        |_, _, _| {},
    )
}

fn phase_poll_run(warmup: Duration) -> (Run, Play, String) {
    let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
    let name = run.names[0].clone();
    let play = empty_play();
    run.names.clear();
    run.config.n = 0;
    run.config.workload = Workload::Active;
    run.config.warmup = warmup;
    run.all_ready_since = Some(
        Instant::now()
            .checked_sub(READY_SETTLE + Duration::from_secs(1))
            .expect("instant arithmetic stays in the clock range"),
    );
    {
        let mut phases = run.gameplay_phases.lock().unwrap();
        let rule = PhaseRule::Thiever { initial_food: 10 };
        phases.rule = rule;
        phases.food_item_id = phase_food_item_id(rule, None);
        phases
            .slots
            .get_mut(&name)
            .unwrap()
            .observe(rule, 100, true, true, Some(10), false);
    }
    (run, play, name)
}
