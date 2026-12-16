use super::*;
pub fn stall_food(observation: &Observation) -> i32 {
    observation.inventory_count("cake")
        + observation.inventory_count("bread")
        + observation.inventory_count("chocolate_slice")
}

pub fn bank_stall_food(observation: &Observation) -> i32 {
    observation.bank_count("cake")
        + observation.bank_count("bread")
        + observation.bank_count("chocolate_slice")
}

pub fn noted_stall_food(observation: &Observation) -> i32 {
    observation.inventory_count("cert_cake")
        + observation.inventory_count("cert_bread")
        + observation.inventory_count("cert_chocolate_slice")
        + observation.bank_count("cert_cake")
        + observation.bank_count("cert_bread")
        + observation.bank_count("cert_chocolate_slice")
}

pub fn ardy_thiever_baseline_ready(baseline: &Observation, thieving: i32) -> bool {
    near(baseline.tile, ARDY_THIEVER_STAND, 8)
        && baseline.level("thieving") >= thieving
        && baseline.inventory_count("coins") == 0
        && baseline.inventory_count("cake") == 0
}

/// Baker's stall Flee cell prep plus combat stats and a weapon so FightBack can kill.
pub fn ardy_cakes_fight_baseline_ready(baseline: &Observation) -> bool {
    near(baseline.tile, ARDY_CAKES_STAND, 6)
        && baseline.level("thieving") >= 5
        && baseline.level("attack") >= COMBAT_ATTACK_LEVEL
        && baseline.level("strength") >= COMBAT_ATTACK_LEVEL
        && baseline.level("hitpoints") >= COMBAT_ATTACK_LEVEL
        && baseline.inventory_count("knife") == ARDY_CAKES_BALLAST_KNIVES
        && held_id(baseline, catalog_item_id("adamant_scimitar")) >= 1
        && stall_food(baseline) == 0
        && baseline.inventory_count("chocolate_cake") == 0
        && noted_stall_food(baseline) == 0
}

/// Guard pickpocket Fight cell: prepared cake and combat kit, no seeded coins.
pub fn ardy_thiever_fight_baseline_ready(baseline: &Observation) -> bool {
    near(baseline.tile, ARDY_THIEVER_STAND, 8)
        && baseline.level("thieving") >= 99
        && baseline.inventory_count("coins") == 0
        && baseline.inventory_count("cake") == 8
        && baseline.level("attack") >= COMBAT_ATTACK_LEVEL
        && baseline.level("strength") >= COMBAT_ATTACK_LEVEL
        && baseline.level("hitpoints") >= COMBAT_ATTACK_LEVEL
        && held_id(baseline, catalog_item_id("adamant_scimitar")) >= 1
}
/// Start with exact 22-Knife ballast, steal six cake/bread/chocolate slices,
/// deposit both product and ballast in a fresh bank, return to STAND, steal
/// again. Chocolate cake 1897 and noted stall food fail.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArdyCakesCycle {
    pub stolen: Option<Observation>,
    pub deposited: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub wrong_product: bool,
    pub noted: bool,
}

impl ArdyCakesCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        self.wrong_product |=
            now.inventory_count("chocolate_cake") > 0 || now.bank_count("chocolate_cake") > 0;
        self.noted |= noted_stall_food(now) > 0;
        if self.stolen.is_none()
            && stall_food(now) >= 1
            && stall_food(baseline) == 0
            && now.skill_xp("thieving") > baseline.skill_xp("thieving")
            && now.inventory_count("chocolate_cake") == 0
            && noted_stall_food(now) == 0
        {
            self.stolen = Some(now.clone());
        }
        if self.stolen.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && stall_food(now) == 0
            && bank_stall_food(now) >= 1
            && now.inventory_count("knife") == 0
            && now.bank_count("knife") >= baseline.bank_count("knife") + ARDY_CAKES_BALLAST_KNIVES
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation
                && near(now.tile, ARDY_CAKES_STAND, 6);
        }
        if self.returned {
            self.further |= !now.bank_open && stall_food(now) >= 1;
        }
    }

    pub fn qualified(&self) -> bool {
        self.further
            && self.stolen.is_some()
            && self.deposited.is_some()
            && !self.wrong_product
            && !self.noted
    }
}

/// `guardResponse=Fight`: stall steal then FightBack kill. Landing on the Flee
/// kite tile fails — that is the other branch.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArdyCakesFightCycle {
    pub stolen: Option<Observation>,
    pub killed: Option<Observation>,
    pub fled: bool,
    pub wrong_product: bool,
    pub noted: bool,
    pub engaged_guard: Option<usize>,
    pub style_xp: bool,
}

impl ArdyCakesFightCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        self.wrong_product |=
            now.inventory_count("chocolate_cake") > 0 || now.bank_count("chocolate_cake") > 0;
        self.noted |= noted_stall_food(now) > 0;
        self.style_xp |= now.skill_xp("strength") > baseline.skill_xp("strength")
            || now.skill_xp("attack") > baseline.skill_xp("attack");
        if self.stolen.is_none()
            && stall_food(now) >= 1
            && stall_food(baseline) == 0
            && now.skill_xp("thieving") > baseline.skill_xp("thieving")
            && now.inventory_count("chocolate_cake") == 0
            && noted_stall_food(now) == 0
        {
            self.stolen = Some(now.clone());
        }
        if self.stolen.is_some() && self.killed.is_none() {
            self.fled |= near(now.tile, ARDY_FLEE_TILE, 2);
        }
        self.observe_guard_fight(now);
        self.observe_despawn(now);
    }

    /// The cakes cycle's engaged guard, and its death once style XP landed.
    fn observe_guard_fight(&mut self, now: &Observation) {
        note_guard_fight(
            now,
            GuardDeathGate {
                style_xp: self.style_xp,
                ready: self.stolen.is_some(),
            },
            &mut self.engaged_guard,
            &mut self.killed,
        );
    }

    /// The engaged guard leaving the cakes scene also counts once style XP landed.
    fn observe_despawn(&mut self, now: &Observation) {
        note_guard_despawn(
            now,
            GuardDeathGate {
                style_xp: self.style_xp,
                ready: self.stolen.is_some(),
            },
            &self.engaged_guard,
            &mut self.killed,
        );
    }

    pub fn qualified(&self) -> bool {
        self.stolen.is_some()
            && self.killed.is_some()
            && self.style_xp
            && !self.fled
            && !self.wrong_product
            && !self.noted
    }
}

/// Whether no NPC with `index` remains in the scene.
fn guard_gone(now: &Observation, index: usize) -> bool {
    !now.npc_facts.iter().any(|npc| npc.index == index)
}

/// The gate a guard's death must pass: style XP landed and the cycle is
/// ready (`ready` is the cake cycle's stolen record).
#[derive(Clone, Copy)]
struct GuardDeathGate {
    style_xp: bool,
    ready: bool,
}

/// The guard the thief engages, and the guard's death once style XP landed.
fn note_guard_fight(
    now: &Observation,
    gate: GuardDeathGate,
    engaged: &mut Option<usize>,
    killed: &mut Option<Observation>,
) {
    for npc in &now.npc_facts {
        let Some(name) = npc.name.as_deref().map(str::trim) else {
            continue;
        };
        if name != "Guard" {
            continue;
        }
        let selected =
            npc.targeting_local || (now.local_target_npc == Some(npc.index) && now.local_in_combat);
        if selected {
            *engaged = Some(npc.index);
        }
        if gate.ready
            && killed.is_none()
            && *engaged == Some(npc.index)
            && npc.total_health > 0
            && npc.health == 0
            && gate.style_xp
        {
            *killed = Some(now.clone());
        }
    }
}

/// The guard leaving the scene after engagement also counts once style XP landed.
fn note_guard_despawn(
    now: &Observation,
    gate: GuardDeathGate,
    engaged: &Option<usize>,
    killed: &mut Option<Observation>,
) {
    if gate.ready
        && killed.is_none()
        && gate.style_xp
        && engaged.is_some_and(|index| guard_gone(now, index))
    {
        *killed = Some(now.clone());
    }
}

/// Pickpocket coins with Thieving XP, deposit coins at loot-count 1, return
/// to the market stand, pickpocket again. Stall food without coins cannot
/// qualify. Fight stays pending.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArdyThieverCycle {
    pub pickpocketed: Option<Observation>,
    pub deposited: Option<Observation>,
    pub returned: bool,
    pub further: bool,
}

impl ArdyThieverCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        if self.pickpocketed.is_none()
            && now.inventory_count("coins") >= 1
            && baseline.inventory_count("coins") == 0
            && now.skill_xp("thieving") > baseline.skill_xp("thieving")
        {
            self.pickpocketed = Some(now.clone());
        }
        if self.pickpocketed.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.inventory_count("coins") == 0
            && now.bank_count("coins") >= 1
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation
                && near(now.tile, ARDY_THIEVER_STAND, 6);
        }
        if self.returned {
            self.further |= !now.bank_open && now.inventory_count("coins") >= 1;
        }
    }

    pub fn qualified(&self) -> bool {
        self.further && self.pickpocketed.is_some() && self.deposited.is_some()
    }
}

/// `guardResponse=Fight` on ArdyThiever: a FightBack Guard kill plus the
/// pickpocket bank cycle. The fixture attacks a real Guard before Start.
/// The kill and the Flee-kite check count from Start, not from the first
/// coins. The deposit needs both the coins and the kill.
///
/// Coins count only as a pickpocket: a coin gain with a Thieving XP rise in
/// the same or the previous observation (the pickpocket script adds the
/// coins and the XP in one server tick). A dropped Guard's coins picked up by
/// `LootDrops` carry no Thieving XP, and neither does the stall steal that
/// raised it earlier.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArdyThieverFightCycle {
    pub pickpocketed: Option<Observation>,
    pub killed: Option<Observation>,
    pub deposited: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub fled: bool,
    pub engaged_guard: Option<usize>,
    pub style_xp: bool,
    /// Coins and Thieving XP at the previous observation, and whether the
    /// XP rose on it.
    #[serde(skip)]
    last: Option<(i32, i32, bool)>,
}

impl ArdyThieverFightCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        self.style_xp |= now.skill_xp("strength") > baseline.skill_xp("strength")
            || now.skill_xp("attack") > baseline.skill_xp("attack");
        let (coins, thieving) = (now.inventory_count("coins"), now.skill_xp("thieving"));
        let (last_coins, last_thieving, xp_rose_before) = self.last.unwrap_or((
            baseline.inventory_count("coins"),
            baseline.skill_xp("thieving"),
            false,
        ));
        let xp_rose = thieving > last_thieving;
        let picked = coins > last_coins && (xp_rose || xp_rose_before);
        self.last = Some((coins, thieving, xp_rose));
        if self.pickpocketed.is_none() && picked && baseline.inventory_count("coins") == 0 {
            self.pickpocketed = Some(now.clone());
        }
        if self.killed.is_none() {
            self.fled |= near(now.tile, ARDY_FLEE_TILE, 2);
        }
        self.observe_guard_fight(now);
        self.observe_despawn(now);
        if self.pickpocketed.is_some()
            && self.killed.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.inventory_count("coins") == 0
            && now.bank_count("coins") >= 1
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation
                && near(now.tile, ARDY_THIEVER_STAND, 6);
        }
        if self.returned {
            self.further |= !now.bank_open && picked;
        }
    }

    /// The pickpocket cycle's engaged guard, and its death once style XP landed.
    fn observe_guard_fight(&mut self, now: &Observation) {
        note_guard_fight(
            now,
            GuardDeathGate {
                style_xp: self.style_xp,
                ready: true,
            },
            &mut self.engaged_guard,
            &mut self.killed,
        );
    }

    /// The engaged guard leaving the pickpocket scene also counts once style XP landed.
    fn observe_despawn(&mut self, now: &Observation) {
        note_guard_despawn(
            now,
            GuardDeathGate {
                style_xp: self.style_xp,
                ready: true,
            },
            &self.engaged_guard,
            &mut self.killed,
        );
    }

    pub fn qualified(&self) -> bool {
        self.further
            && self.pickpocketed.is_some()
            && self.killed.is_some()
            && self.deposited.is_some()
            && self.style_xp
            && !self.fled
    }
}
