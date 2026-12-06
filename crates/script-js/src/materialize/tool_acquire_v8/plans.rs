//! Frozen planners over the caller's `AcquireWorld`: the smithable axe, the
//! broken-tool repair and the gather plan, and the plan object as the frozen code
//! builds it.

use super::*;

/// Frozen `bestSmithableAxe(woodcuttingLevel, smithingLevel, owned, barCount, hasHammer)`.
pub(super) fn best_smithable_axe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    woodcutting: Value<'s>,
    smithing: Value<'s>,
    owned: Value<'s>,
    bar_count: Value<'s>,
    has_hammer: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    if !cb::truthy(scope, has_hammer) {
        return Ok(null(scope));
    }
    let owned_lowered = if cb::truthy(scope, owned) {
        Some(lowercase(scope, owned, "name.toLowerCase")?)
    } else {
        None
    };
    let woodcutting = cb::number(scope, woodcutting)?;
    let smithing = cb::number(scope, smithing)?;
    let bar_count = Callback::plain(scope, bar_count, "barCount");
    let hit = acquire::best_smithable_axe(
        woodcutting,
        smithing,
        owned_lowered.as_deref(),
        true,
        |bar| {
            let bar = cb::string(scope, bar);
            let count = bar_count.call(scope, &[bar])?;
            cb::number(scope, count)
        },
    )?;
    let Some(hit) = hit else {
        return Ok(null(scope));
    };
    let name = cb::string(scope, hit.name);
    let bar = cb::string(scope, hit.bar);
    let level = int(scope, hit.smith_level);
    cb::object(
        scope,
        &[("name", name), ("bar", bar), ("smithLevel", level)],
    )
}

/// Frozen `planBrokenToolRepair(heldOrWorn)`.
pub(super) fn plan_broken_tool_repair<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    held_or_worn: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let held_or_worn = Callback::plain(scope, held_or_worn, "heldOrWorn");
    let repair = acquire::broken_tool_repair(|name| {
        let name = cb::string(scope, name);
        held_or_worn.truthy(scope, &[name])
    })?;
    match repair {
        Some(repair) => plan_value(scope, &Plan::Repair(repair)),
        None => Ok(null(scope)),
    }
}

/// The caller's `AcquireWorld` and `opts`, read as the frozen planners read them: `w.skillLevel(skill)`,
/// `w.heldCount(name)`, `w.invCount(name)`, `w.bankCount(name)` are method calls and `opts.upgrade` a property read.
pub(super) struct V8World<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    world: Value<'s>,
    opts: Value<'s>,
}

impl<'s> V8World<'_, 's, '_> {
    fn count(&mut self, method: &str, label: &str, name: &str) -> JsResult<'s, f64> {
        let name = cb::string(self.scope, name);
        let count = cb::call_method(self.scope, self.world, method, &[name], label)?;
        cb::number(self.scope, count)
    }
}

impl<'s> World for V8World<'_, 's, '_> {
    type Error = Throw<'s>;

    fn skill_level(&mut self, skill: &'static str) -> JsResult<'s, f64> {
        self.count("skillLevel", "w.skillLevel", skill)
    }

    fn held_count(&mut self, name: &str) -> JsResult<'s, f64> {
        self.count("heldCount", "w.heldCount", name)
    }

    fn inv_count(&mut self, name: &str) -> JsResult<'s, f64> {
        self.count("invCount", "w.invCount", name)
    }

    fn bank_count(&mut self, name: &str) -> JsResult<'s, f64> {
        self.count("bankCount", "w.bankCount", name)
    }

    fn upgrade(&mut self) -> JsResult<'s, bool> {
        let upgrade = cb::get(self.scope, self.opts, "upgrade")?;
        Ok(cb::truthy(self.scope, upgrade))
    }
}

/// `planPickaxeAcquire` / `planAxeAcquire` over the caller's world, the plan as the frozen object (or `null`).
pub(super) fn plan_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    world: Value<'s>,
    opts: Value<'s>,
    gear: Gear,
) -> JsResult<'s, Value<'s>> {
    let plan = {
        let mut host = V8World {
            scope: &mut *scope,
            world,
            opts,
        };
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

/// Frozen `planGatherToolAcquire(reqs, w, opts)` (`ToolAcquire.ts:567-595`).
pub(super) fn plan_gather_tool_acquire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: Value<'s>,
    world: Value<'s>,
    opts: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let repair = {
        let mut host = V8World {
            scope: &mut *scope,
            world,
            opts,
        };
        acquire::world_repair(&mut host)?
    };
    if let Some(repair) = repair {
        return plan_value(scope, &Plan::Repair(repair));
    }
    let reqs = ForOf::open(scope, reqs, "reqs")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = gather_iteration(scope, &reqs, world, opts);
        match cb::iteration(scope, flow)? {
            Flow::Break(Some(plan)) => return Ok(plan),
            Flow::Break(None) => break,
            Flow::Continue(_) => {}
        }
    }
    Ok(null(scope))
}

pub(super) fn gather_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: &ForOf<'s>,
    world: Value<'s>,
    opts: Value<'s>,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = reqs.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = gather_row(scope, req, world, opts);
    match reqs.body(scope, body)? {
        Some(plan) => {
            reqs.close(scope)?;
            Ok(Flow::Break(Some(plan)))
        }
        None => Ok(Flow::Continue(None)),
    }
}

/// One `ToolReq`: only tiered mining and woodcutting rows plan; the first plan ends the loop.
pub(super) fn gather_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: Value<'s>,
    world: Value<'s>,
    opts: Value<'s>,
) -> JsResult<'s, Option<Value<'s>>> {
    let kind = cb::get(scope, req, "kind")?;
    if !is_string(scope, kind, "tiered") {
        return Ok(None);
    }
    let skill = cb::get(scope, req, "skill")?;
    if is_string(scope, skill, "mining") {
        let plan = plan_with(scope, world, opts, Gear::Pickaxe)?;
        if !plan.is_null() {
            return Ok(Some(plan));
        }
    }
    let skill = cb::get(scope, req, "skill")?;
    if is_string(scope, skill, "woodcutting") {
        let plan = plan_with(scope, world, opts, Gear::Axe)?;
        if !plan.is_null() {
            return Ok(Some(plan));
        }
    }
    Ok(None)
}

/// A plan as the frozen object literal (`kind`-specific own keys in order, shared vendors by identity).
pub(super) fn plan_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: &Plan,
) -> JsResult<'s, Value<'s>> {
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

fn repair_plan_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    repair: &script::acquire::tool::Repair,
) -> JsResult<'s, Value<'s>> {
    let kind = cb::string(scope, "repair");
    let broken = cb::string(scope, repair.broken_name);
    let label = cb::string(scope, repair.gear.label());
    let vendor = vendor_value(scope, shared, repair.vendor)?;
    let prefer = strings(scope, &acquire::REPAIR_PREFER);
    cb::object(
        scope,
        &[
            ("kind", kind),
            ("brokenName", broken),
            ("label", label),
            ("vendor", vendor),
            ("prefer", prefer),
        ],
    )
}

fn buy_plan_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    name: &str,
    cost: i32,
    vendor: Shopkeeper,
    reason: &str,
) -> JsResult<'s, Value<'s>> {
    let kind = cb::string(scope, "buy");
    let name = cb::string(scope, name);
    let cost = int(scope, cost);
    let qty = int(scope, 1);
    let vendor = vendor_value(scope, shared, vendor)?;
    let equip = boolean(scope, true);
    let reason = cb::string(scope, reason);
    cb::object(
        scope,
        &[
            ("kind", kind),
            ("name", name),
            ("cost", cost),
            ("qty", qty),
            ("vendor", vendor),
            ("equip", equip),
            ("reason", reason),
        ],
    )
}

fn smith_plan_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shared: &Shared,
    name: &str,
    bar: &str,
    smith_level: i32,
    reason: &str,
) -> JsResult<'s, Value<'s>> {
    let kind = cb::string(scope, "smith");
    let name = cb::string(scope, name);
    let bar = cb::string(scope, bar);
    let level = int(scope, smith_level);
    let bank = anvil_tile(scope, shared, SLOT_ANVIL_BANK, acquire::VARROCK_ANVIL_BANK)?;
    let stand = anvil_tile(
        scope,
        shared,
        SLOT_ANVIL_STAND,
        acquire::VARROCK_ANVIL_STAND,
    )?;
    let equip = boolean(scope, true);
    let reason = cb::string(scope, reason);
    cb::object(
        scope,
        &[
            ("kind", kind),
            ("name", name),
            ("bar", bar),
            ("smithLevel", level),
            ("vendorBank", bank),
            ("anvilStand", stand),
            ("equip", equip),
            ("reason", reason),
        ],
    )
}

/// Frozen `coinsToWithdraw(need, invCoins)`: `Math.max(0, need - invCoins)`.
pub(super) fn coins_to_withdraw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    need: Value<'s>,
    inv_coins: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let short = cb::sub(scope, need, inv_coins)?;
    let short = cb::number(scope, short)?;
    Ok(cb::num(scope, js_max(0.0, short)))
}

/// Frozen `canFundPlan(plan, invCoins, bankCoins)`: repairs and smiths are free, a buy needs the list price.
pub(super) fn can_fund_plan<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plan: Value<'s>,
    inv_coins: Value<'s>,
    bank_coins: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    for free in ["repair", "smith"] {
        let kind = cb::get(scope, plan, "kind")?;
        if is_string(scope, kind, free) {
            return Ok(boolean(scope, true));
        }
    }
    let total = cb::add(scope, inv_coins, bank_coins)?;
    let cost = cb::get(scope, plan, "cost")?;
    let funded = cb::ge(scope, total, cost)?;
    Ok(boolean(scope, funded))
}
