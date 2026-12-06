//! Serialized result shapes: outcomes, evaluations and the full fight result.
use serde::Serialize;

use super::query::{Stats, Style};

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Outcome {
    pub win_probability: f64,
    pub death_probability: f64,
    pub expected_ticks: f64,
    pub explored_states: usize,
}
#[derive(Debug, Serialize)]
pub struct Evaluation {
    pub stats: Stats,
    pub food_count: u8,
    pub outcome: Outcome,
    pub player_hit_chance: f64,
    pub npc_hit_chance: f64,
    pub player_max_hit: u16,
    pub npc_max_hit: u16,
    pub player_interval: u8,
    pub npc_interval: u8,
    pub equipment_attack_bonus: [i32; 3],
    pub equipment_defence_bonus: [i32; 3],
    pub equipment_strength_bonus: i32,
    pub equipment_range_bonus: i32,
}
#[derive(Debug, Serialize)]
pub struct FightResult {
    pub label: Option<String>,
    pub status: &'static str,
    pub npc_id: i32,
    pub npc: String,
    pub weapon: String,
    pub worn_items: Vec<String>,
    pub food: Option<String>,
    pub ammunition: Option<String>,
    pub spell: Option<String>,
    pub food_search_limit: u8,
    pub free_slots: u8,
    pub selected_food_count: Option<u8>,
    pub accepted_death_bound: Option<&'static str>,
    pub style: Style,
    pub sequential_kills: u8,
    pub poison_changes_result: &'static str,
    pub reasons: Vec<String>,
    pub candidate: Option<Evaluation>,
    pub minimum: Option<Evaluation>,
    pub previous_candidate: Option<Evaluation>,
    pub max_explored_states: usize,
    pub policy_reason: String,
    pub sources: Vec<String>,
    pub timing: &'static str,
}
