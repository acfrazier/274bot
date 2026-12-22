//! Frozen planners over the caller's `AcquireWorld` and materialized plan objects.
use super::*;

pub(super) fn best_smithable_axe<'js>(
    scope: &mut Scope<'js>,
    woodcutting: Value<'js>,
    smithing: Value<'js>,
    owned: Value<'js>,
    bar_count: Value<'js>,
    has_hammer: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    if !cb::truthy(&has_hammer) {
        return Ok(null(scope));
    }
    let owned_lowered = if cb::truthy(&owned) {
        Some(lowercase(scope, &owned, "name.toLowerCase")?)
    } else {
        None
    };
    let woodcutting = cb::number(scope, &woodcutting)?;
    let smithing = cb::number(scope, &smithing)?;
    let bar_count = Callback::plain(scope, bar_count, "barCount");
    let hit = acquire::best_smithable_axe(
        woodcutting,
        smithing,
        owned_lowered.as_deref(),
        true,
        |bar| {
            let count = bar_count.call(scope, &[cb::string(scope, bar)])?;
            cb::number(scope, &count)
        },
    )?;
    let Some(hit) = hit else {
        return Ok(null(scope));
    };
    cb::object(
        scope,
        &[
            ("name", cb::string(scope, hit.name)),
            ("bar", cb::string(scope, hit.bar)),
            ("smithLevel", int(scope, hit.smith_level)),
        ],
    )
}

pub(super) fn plan_broken_tool_repair<'js>(
    scope: &mut Scope<'js>,
    held_or_worn: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let held_or_worn = Callback::plain(scope, held_or_worn, "heldOrWorn");
    let repair =
        acquire::broken_tool_repair(|name| held_or_worn.truthy(scope, &[cb::string(scope, name)]))?;
    match repair {
        Some(repair) => plan_value(scope, &Plan::Repair(repair)),
        None => Ok(null(scope)),
    }
}

/// The caller's `AcquireWorld` and `opts`, read as frozen planners read them.
pub(super) struct V8World<'a, 'js> {
    scope: &'a Scope<'js>,
    world: Value<'js>,
    opts: Value<'js>,
}

impl<'js> V8World<'_, 'js> {
    fn count(&self, method: &str, label: &str, name: &str) -> JsResult<'js, f64> {
        let count = cb::call_method(
            self.scope,
            &self.world,
            method,
            &[cb::string(self.scope, name)],
            label,
        )?;
        cb::number(self.scope, &count)
    }
}

impl<'js> World for V8World<'_, 'js> {
    type Error = cb::Throw<'js>;

    fn skill_level(&mut self, skill: &'static str) -> JsResult<'js, f64> {
        self.count("skillLevel", "w.skillLevel", skill)
    }
    fn held_count(&mut self, name: &str) -> JsResult<'js, f64> {
        self.count("heldCount", "w.heldCount", name)
    }
    fn inv_count(&mut self, name: &str) -> JsResult<'js, f64> {
        self.count("invCount", "w.invCount", name)
    }
    fn bank_count(&mut self, name: &str) -> JsResult<'js, f64> {
        self.count("bankCount", "w.bankCount", name)
    }
    fn upgrade(&mut self) -> JsResult<'js, bool> {
        Ok(cb::truthy(&cb::get(self.scope, &self.opts, "upgrade")?))
    }
}

pub(super) fn plan_with<'js>(
    scope: &mut Scope<'js>,
    world: Value<'js>,
    opts: Value<'js>,
    gear: Gear,
) -> JsResult<'js, Value<'js>> {
    let plan = {
        let mut host = V8World { scope, world, opts };
        match gear {
            Gear::Pickaxe => acquire::plan_pickaxe_acquire(&mut host)?,
            Gear::Axe => acquire::plan_axe_acquire(&mut host)?,
        }
    };
    match plan {
        Some(plan) => plan_value(scope, &plan),
        None => Ok(null(scope)),
    }
}

pub(super) fn plan_gather_tool_acquire<'js>(
    scope: &mut Scope<'js>,
    reqs: Value<'js>,
    world: Value<'js>,
    opts: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let repair = {
        let mut host = V8World {
            scope: &*scope,
            world: world.clone(),
            opts: opts.clone(),
        };
        acquire::world_repair(&mut host)?
    };
    if let Some(repair) = repair {
        return plan_value(scope, &Plan::Repair(repair));
    }
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    while let Some(req) = reqs.step(scope)? {
        if let Some(plan) = gather_row(scope, req, world.clone(), opts.clone())? {
            reqs.close(scope)?;
            return Ok(plan);
        }
    }
    Ok(null(scope))
}

fn gather_row<'js>(
    scope: &mut Scope<'js>,
    req: Value<'js>,
    world: Value<'js>,
    opts: Value<'js>,
) -> JsResult<'js, Option<Value<'js>>> {
    if !is_string(scope, &cb::get(scope, &req, "kind")?, "tiered") {
        return Ok(None);
    }
    let skill = cb::get(scope, &req, "skill")?;
    if is_string(scope, &skill, "mining") {
        let plan = plan_with(scope, world.clone(), opts.clone(), Gear::Pickaxe)?;
        if !plan.is_null() {
            return Ok(Some(plan));
        }
    }
    let skill = cb::get(scope, &req, "skill")?;
    if is_string(scope, &skill, "woodcutting") {
        let plan = plan_with(scope, world, opts, Gear::Axe)?;
        if !plan.is_null() {
            return Ok(Some(plan));
        }
    }
    Ok(None)
}

pub(super) fn plan_value<'js>(scope: &mut Scope<'js>, plan: &Plan) -> JsResult<'js, Value<'js>> {
    let shared = shared(scope)?;
    match plan {
        Plan::Repair(repair) => repair_plan_value(scope, &shared, repair),
        Plan::Buy {
            name,
            cost,
            vendor,
            reason,
        } => buy_plan_value(scope, &shared, name, *cost, *vendor, reason),
        Plan::Smith {
            name,
            bar,
            smith_level,
            reason,
        } => smith_plan_value(scope, &shared, name, bar, *smith_level, reason),
    }
}

fn repair_plan_value<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    repair: &script::acquire::tool::Repair,
) -> JsResult<'js, Value<'js>> {
    let vendor = vendor_value(scope, shared, repair.vendor)?;
    let prefer = strings(scope, &acquire::REPAIR_PREFER)?;
    cb::object(
        scope,
        &[
            ("kind", cb::string(scope, "repair")),
            ("brokenName", cb::string(scope, repair.broken_name)),
            ("label", cb::string(scope, repair.gear.label())),
            ("vendor", vendor),
            ("prefer", prefer),
        ],
    )
}

fn buy_plan_value<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    name: &str,
    cost: i32,
    keeper: Shopkeeper,
    reason: &str,
) -> JsResult<'js, Value<'js>> {
    let vendor = vendor_value(scope, shared, keeper)?;
    cb::object(
        scope,
        &[
            ("kind", cb::string(scope, "buy")),
            ("name", cb::string(scope, name)),
            ("cost", int(scope, cost)),
            ("qty", int(scope, 1)),
            ("vendor", vendor),
            ("equip", boolean(scope, true)),
            ("reason", cb::string(scope, reason)),
        ],
    )
}

fn smith_plan_value<'js>(
    scope: &mut Scope<'js>,
    shared: &Shared,
    name: &str,
    bar: &str,
    smith_level: i32,
    reason: &str,
) -> JsResult<'js, Value<'js>> {
    let bank = anvil_tile(scope, shared, SLOT_ANVIL_BANK, acquire::VARROCK_ANVIL_BANK)?;
    let stand = anvil_tile(
        scope,
        shared,
        SLOT_ANVIL_STAND,
        acquire::VARROCK_ANVIL_STAND,
    )?;
    cb::object(
        scope,
        &[
            ("kind", cb::string(scope, "smith")),
            ("name", cb::string(scope, name)),
            ("bar", cb::string(scope, bar)),
            ("smithLevel", int(scope, smith_level)),
            ("vendorBank", bank),
            ("anvilStand", stand),
            ("equip", boolean(scope, true)),
            ("reason", cb::string(scope, reason)),
        ],
    )
}

pub(super) fn coins_to_withdraw<'js>(
    scope: &Scope<'js>,
    need: Value<'js>,
    inv_coins: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    let short = cb::sub(scope, need, inv_coins)?;
    let short = cb::number(scope, &short)?;
    Ok(cb::num(scope, js_max(0.0, short)))
}

pub(super) fn can_fund_plan<'js>(
    scope: &Scope<'js>,
    plan: Value<'js>,
    inv_coins: Value<'js>,
    bank_coins: Value<'js>,
) -> JsResult<'js, Value<'js>> {
    for free in ["repair", "smith"] {
        if is_string(scope, &cb::get(scope, &plan, "kind")?, free) {
            return Ok(boolean(scope, true));
        }
    }
    let total = cb::add(scope, inv_coins, bank_coins)?;
    let cost = cb::get(scope, &plan, "cost")?;
    Ok(boolean(scope, cb::ge(scope, total, cost)?))
}
