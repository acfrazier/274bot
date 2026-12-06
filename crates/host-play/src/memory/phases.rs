use super::*;

/// The routine FLOOR cells use idle accounts or Thiever's initial food pack;
/// other scenarios keep their own proof but claim no comparable gameplay
/// phase, and every qualification row states this limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PhaseRule {
    Idle,
    Thiever { initial_food: i32 },
    Ungated,
}

pub(super) const LOBSTER_OBJ_ID: i32 = 379;

pub(super) fn phase_food_item_id(rule: PhaseRule, scenario: Option<&str>) -> Option<i32> {
    match rule {
        PhaseRule::Thiever { .. } => Some(LOBSTER_OBJ_ID),
        PhaseRule::Ungated if scenario == Some("moss_giant_bank_start") => Some(LOBSTER_OBJ_ID),
        PhaseRule::Idle | PhaseRule::Ungated => None,
    }
}

impl PhaseRule {
    pub(super) fn select(workload: Workload, scenario: Option<&str>, sustain: bool) -> Self {
        match (workload, scenario) {
            (Workload::Idle, _) => Self::Idle,
            (Workload::SeededIdle, _) => Self::Thiever { initial_food: 4 },
            (_, Some("thiever")) => Self::Thiever {
                initial_food: if sustain { 4 } else { 10 },
            },
            _ => Self::Ungated,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle-before-script",
            Self::Thiever { .. } => "thiever-initial-food-before-first-bank",
            Self::Ungated => "phase not gated",
        }
    }
}

/// One tick is one observed PLAYER_INFO, not a client frame or script poll.
/// Revision 289's engine tick is 600 ms (engine/src/engine/World.ts,
/// `tickRate`); round down so the wall-clock warmup controls the window, and a
/// bot that observes too few ticks still blocks it.
pub(super) fn warmup_game_ticks(warmup: Duration) -> u64 {
    u64::try_from(warmup.as_nanos() / 600_000_000).unwrap_or(u64::MAX)
}

#[derive(Default)]
pub(super) struct PhaseObservation {
    pub(super) tick: Option<u64>,
    pub(super) ready: bool,
    pub(super) script_started: bool,
    pub(super) inventory_component: Option<i32>,
    pub(super) food: Option<i32>,
    pub(super) bank_open: bool,
    pub(super) tile: Option<(i32, i32, i32)>,
    pub(super) warmup_start_tick: Option<u64>,
    /// Sticky: returning from the bank cannot restore an earlier phase.
    pub(super) missed: Option<(&'static str, u64)>,
}

/// The frame facts one phase observation reads.
#[derive(Clone, Copy)]
pub(super) struct PhaseFrame {
    pub(super) ready: bool,
    pub(super) running: bool,
    pub(super) bank_open: bool,
}

impl PhaseObservation {
    pub(super) fn observe(
        &mut self,
        rule: PhaseRule,
        tick: u64,
        frame: PhaseFrame,
        food: Option<i32>,
    ) {
        let PhaseFrame {
            ready,
            running,
            bank_open,
        } = frame;
        self.tick = Some(tick);
        self.ready = ready;
        self.script_started |= running;
        self.food = food;
        self.bank_open = bank_open;
        if !ready || !(self.script_started || self.warmup_start_tick.is_some()) {
            return;
        }
        if rule == PhaseRule::Idle && self.script_started {
            self.missed
                .get_or_insert(("phase_missed:idle_script_started", tick));
        }
        if let PhaseRule::Thiever { initial_food } = rule {
            // The fixture supplies 4 (sustained) or 10 Lobsters; banking at 3
            // is configured in start_script, so refuse even the first
            // consumed food.
            let reason = if bank_open || food.is_some_and(|n| n <= 3 || n > initial_food) {
                Some("phase_missed:thiever_first_bank")
            } else if food.is_some_and(|n| n != initial_food) {
                Some("phase_missed:thiever_initial_food_changed")
            } else {
                None
            };
            if let Some(reason) = reason {
                self.missed.get_or_insert((reason, tick));
            }
        }
    }

    fn check(&self, rule: PhaseRule, name: &str, ticks: u64) -> Result<bool, String> {
        if let Some((reason, tick)) = self.missed {
            return Err(format!("{reason}:{name}:tick={tick}"));
        }
        if !self.ready {
            return Ok(false);
        }
        if let PhaseRule::Thiever { initial_food } = rule {
            if self.food != Some(initial_food) || self.bank_open {
                return Ok(false);
            }
        }
        Ok(self
            .tick
            .zip(self.warmup_start_tick)
            .is_some_and(|(now, start)| now.saturating_sub(start) >= ticks))
    }

    fn to_json(&self, rule: PhaseRule) -> serde_json::Value {
        serde_json::json!({
            "gated": rule != PhaseRule::Ungated,
            "rule": rule.name(),
            "phase": if self.missed.is_some() {
                "later-phase"
            } else if self.ready {
                rule.name()
            } else {
                "not-ready"
            },
            "observed_game_tick": self.tick,
            "warmup_start_game_tick": self.warmup_start_tick,
            "warmup_game_ticks": self.tick.zip(self.warmup_start_tick)
                .map(|(now, start)| now.saturating_sub(start)),
            "food": self.food,
            "bank_open": self.bank_open,
            "tile": self.tile,
            "first_phase_miss": self.missed.map(|(reason, tick)|
                serde_json::json!({"reason": reason, "game_tick": tick})),
        })
    }
}

pub(super) struct GameplayPhases {
    pub(super) rule: PhaseRule,
    pub(super) food_item_id: Option<i32>,
    pub(super) slots: HashMap<String, PhaseObservation>,
}

impl GameplayPhases {
    pub(super) fn arm(&mut self) {
        for slot in self.slots.values_mut() {
            slot.warmup_start_tick = slot.tick;
        }
    }

    pub(super) fn ready(&self, ticks: u64) -> Result<bool, String> {
        let mut ready = true;
        for (name, slot) in &self.slots {
            // Check every slot, even when an earlier slot is still warming.
            ready &= slot.check(self.rule, name, ticks)?;
        }
        Ok(ready)
    }

    pub(super) fn record(&self, value: &mut serde_json::Value, ticks: u64) {
        value["gameplay_phase_rule"] = self.rule.name().into();
        value["phase_gated"] = (self.rule != PhaseRule::Ungated).into();
        value["required_warmup_game_ticks"] = ticks.into();
        if let Some(slots) = value["slots"].as_array_mut() {
            for slot in slots {
                if let Some(observation) =
                    slot["name"].as_str().and_then(|name| self.slots.get(name))
                {
                    slot["gameplay_phase"] = observation.to_json(self.rule);
                }
            }
        }
    }
}

pub(super) static GAMEPLAY_PHASES: Mutex<Option<Arc<Mutex<GameplayPhases>>>> = Mutex::new(None);

pub(super) fn observe_gameplay_phase(c: &client::client::Client, name: &str, running: bool) {
    let phases = GAMEPLAY_PHASES
        .lock()
        .expect("GAMEPLAY_PHASES mutex poisoned")
        .clone();
    let Some(phases) = phases else { return };
    let mut phases = phases.lock().expect("phases mutex poisoned");
    let rule = phases.rule;
    let food_item_id = phases.food_item_id;
    let Some(slot) = phases.slots.get_mut(name) else {
        return;
    };
    let ready = c.ingame && c.scene_state == 2;
    let food = if ready {
        food_item_id.and_then(|food_item_id| inventory_food_count(c, slot, food_item_id))
    } else {
        None
    };
    // r289 content/pack/obj.pack:380: Lobster id 379 (stored as id + 1).
    // content/pack/interface.pack:5293: bank_main root 5292.
    slot.tile = duel_scene_tile(c);
    slot.observe(
        rule,
        c.gens.player_info,
        PhaseFrame {
            ready,
            running,
            bank_open: c.main_modal_id == 5292,
        },
        food,
    );
}

/// The food count in the slot's posted inventory. Resolves the inventory
/// component once, then borrows the posted inventory.
fn inventory_food_count(
    c: &client::client::Client,
    slot: &mut PhaseObservation,
    food_item_id: i32,
) -> Option<i32> {
    // Resolve once, then borrow the posted inventory. Do not allocate a
    // second GameSnapshot (or materialize script JSON) on each frame.
    let component = slot.inventory_component.or_else(|| {
        let id = api::snapshot::tab_inv_component(c, 3)?;
        slot.inventory_component = Some(id);
        Some(id)
    });
    posted_food_count(c, component?, food_item_id)
}

/// Sum the posted counts of `food_item_id + 1` (stored ids are offset by one).
fn posted_food_count(c: &client::client::Client, component: i32, food_item_id: i32) -> Option<i32> {
    let inv = c.if_(component as usize)?;
    let ids = inv.link_obj_type.as_ref()?;
    let counts = inv.link_obj_number.as_ref()?;
    if ids.len() != counts.len() {
        return None;
    }
    Some(
        ids.iter()
            .zip(counts)
            .filter(|(id, _)| **id == food_item_id + 1)
            .map(|(_, count)| *count)
            .sum(),
    )
}
