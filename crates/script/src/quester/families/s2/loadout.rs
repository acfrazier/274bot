//! Loadout compile, plan and survival start.

use super::loadout_run::{LoadoutObservationWait, LoadoutRun};
use super::*;
use api::snapshot::SnapshotView;
use api::stock::Stock;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct LoadoutArgs {
    /// Name or Path-qualified name of the loadout to apply.
    pub(super) loadout: String,
    /// Bank selector: `quest_bank` or `nearest`.
    #[serde(default)]
    pub(super) at: Option<String>,
    /// Allow lower-tier alternatives when resolving the loadout.
    #[serde(default)]
    pub(super) allow_lower_tier: bool,
    /// Remove worn equipment that is not in the loadout.
    #[serde(default)]
    pub(super) strip: bool,
    /// Require exactly the listed worn items; remove other worn items into inventory.
    #[serde(default)]
    pub(super) exclusive: bool,
}

pub(in crate::quester::families) fn compile_loadout(
    args: LoadoutArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args.exclusive && (args.strip || args.allow_lower_tier) {
        return Err(CompileError::code("exclusive-loadout-requires-exact-items"));
    }
    if args
        .at
        .as_deref()
        .is_some_and(|at| at != "quest_bank" && at != "nearest")
    {
        return Err(CompileError::code("invalid-bank-target"));
    }
    let qualified = if args.loadout.contains('/') {
        args.loadout.clone()
    } else {
        format!("{}/{}", cx.path.0, args.loadout)
    };
    let row = cx
        .loadouts
        .resolve(&qualified)
        .ok_or_else(|| CompileError::code("unknown-loadout"))?
        .row();
    let carry = compile_loadout_carry(&qualified, row, cx)?;
    let resolved = resolve_loadout_items(cx, row, &carry)?;
    let melee_family = melee_family(cx);
    let doses = dose_families(cx, &carry);
    let (bank, bank_required) = resolve_bank_target(args.at.as_deref(), cx);
    Ok(Arc::new(LoadoutPlan {
        bank,
        bank_required,
        row: Arc::new(row.clone()),
        carry,
        doses,
        resolved: Arc::from(resolved),
        melee_family,
        keep_ids: Arc::from(cx.keep_ids),
        allow_lower_tier: args.allow_lower_tier,
        strip: args.strip,
        exclusive: args.exclusive,
    }))
}

/// Every item a loadout names or may substitute: its carried items, its worn items and the
/// matching canonical candidates. The plan and the ready predicate share this list, so the
/// tiers they accept cannot differ.
pub(super) fn resolve_loadout_items(
    cx: &CompileContext<'_>,
    row: &api::loadout::Loadout,
    carry: &[CompiledCarry],
) -> Result<Vec<BankItem>, CompileError> {
    let mut resolved = Vec::new();
    for entry in carry {
        push_unique(&mut resolved, &entry.item);
    }
    let worn_items = resolve_worn_items(cx, row, &mut resolved)?;
    add_matching_candidates(cx, carry, &worn_items, &mut resolved);
    Ok(resolved)
}

/// The loadout's worn items by slot, each added to `resolved`.
fn resolve_worn_items(
    cx: &CompileContext<'_>,
    row: &api::loadout::Loadout,
    resolved: &mut Vec<BankItem>,
) -> Result<Vec<(String, BankItem)>, CompileError> {
    let mut worn_items = Vec::with_capacity(row.worn.len());
    for (slot, wanted) in &row.worn {
        let item = named_item(cx, wanted)?;
        push_unique(resolved, &item);
        worn_items.push((slot.clone(), item));
    }
    Ok(worn_items)
}

/// The equipment melee-weapon families the content names, for tier resolution.
pub(super) fn melee_family(cx: &CompileContext<'_>) -> Arc<[api::game_data::EquipmentNameEntry]> {
    Arc::from(
        cx.selected
            .equipment_names()
            .map(|facts| facts.melee_weapons.clone())
            .unwrap_or_default(),
    )
}

/// Pushes the item unless the list already holds its id.
fn push_unique(resolved: &mut Vec<BankItem>, item: &BankItem) {
    if !resolved.iter().any(|known| known.id == item.id) {
        resolved.push(item.clone());
    }
}

/// Adds each canonical candidate item that matches a carried or worn item of the loadout.
fn add_matching_candidates(
    cx: &CompileContext<'_>,
    carry: &[CompiledCarry],
    worn_items: &[(String, BankItem)],
    resolved: &mut Vec<BankItem>,
) {
    for candidate in cx.selected.items() {
        if candidate.is_certificate() {
            continue;
        }
        let Some(name) = candidate.name.as_deref() else {
            continue;
        };
        let relevant = carry.iter().any(|entry| entry.item.id == candidate.id)
            || worn_items.iter().any(|(slot, wanted)| {
                wanted.id == candidate.id
                    || (wanted.name.eq_ignore_ascii_case("dragon longsword")
                        && name.eq_ignore_ascii_case("rune sword"))
                    || (wanted.name.eq_ignore_ascii_case("rune platebody")
                        && name.eq_ignore_ascii_case("rune chainbody"))
                    || crate::melee_weapons::same_or_lower_metal_item(name, &wanted.name)
                    || (slot.eq_ignore_ascii_case("righthand")
                        && crate::melee_weapons::same_or_lower_melee_weapon(name, &wanted.name))
            });
        if relevant
            && cx
                .selected
                .resolve_item_name(name)
                .is_some_and(|item| item.id == candidate.id)
            && !resolved.iter().any(|known| known.id == candidate.id)
        {
            resolved.push(BankItem {
                id: candidate.id,
                name: Arc::from(name),
            });
        }
    }
}

pub(in crate::quester::families) fn compile_loadout_carry(
    qualified: &str,
    row: &api::loadout::Loadout,
    cx: &CompileContext<'_>,
) -> Result<Arc<[CompiledCarry]>, CompileError> {
    if let Some(carry) = cx.loadout_carry.get(qualified) {
        return Ok(Arc::clone(carry));
    }
    row.carry
        .iter()
        .map(|entry| {
            let (item, stackable) = named_item_with_stackable(cx, &entry.item)?;
            Ok(CompiledCarry {
                item,
                qty: i32::try_from(entry.qty).unwrap_or(i32::MAX),
                stackable,
                latch_index: u8::MAX,
            })
        })
        .collect()
}

#[derive(Clone)]
pub(super) struct LoadoutPlan {
    pub(super) bank: Option<api::named_banks::NamedBank>,
    pub(super) bank_required: bool,
    pub(super) row: Arc<api::loadout::Loadout>,
    pub(super) carry: Arc<[CompiledCarry]>,
    /// The dose family of each carried item, parallel to `carry`.
    pub(super) doses: Arc<[Option<DoseFamily>]>,
    pub(super) resolved: Arc<[BankItem]>,
    pub(super) melee_family: Arc<[api::game_data::EquipmentNameEntry]>,
    pub(super) keep_ids: Arc<[i32]>,
    pub(super) allow_lower_tier: bool,
    pub(super) strip: bool,
    pub(super) exclusive: bool,
}

impl StepPlan for LoadoutPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let snapshot = cx.tick.cx.snapshot();
        if snapshot.inventory().is_none() || snapshot.equipment().is_none() {
            return Ok(Box::new(LoadoutObservationWait {
                plan: LoadoutStartPlan::Authored(self.clone()),
                run: None,
                deadline: cx.tick.cx.active_now() + LOADOUT_OBSERVATION_TIMEOUT,
            }));
        }
        Ok(Box::new(self.begin_observed(cx)?))
    }
}

impl LoadoutPlan {
    pub(super) fn begin_observed(
        &self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<LoadoutRun, ActionError> {
        let snapshot = cx.tick.cx.snapshot();
        let facts = tier_facts(snapshot);
        let available = self
            .resolved
            .iter()
            .map(|candidate| candidate.name.to_string())
            .collect::<Vec<_>>();
        let mut bank_actions = Vec::new();
        let mut worn = Vec::new();
        if !self.strip {
            self.carry_bank_actions(snapshot, &mut bank_actions);
            for (slot, name) in &self.row.worn {
                worn.push(self.worn_slot_items(
                    snapshot,
                    slot,
                    name,
                    facts,
                    &available,
                    &mut bank_actions,
                )?);
            }
        }
        Ok(LoadoutRun {
            bank: (!bank_actions.is_empty()).then(|| {
                AcquireRun::new(
                    AcquireRequest::bank_actions(
                        self.bank,
                        crate::acquire::BankSequence {
                            required: self.bank_required,
                            partial_ok: false,
                        },
                        Arc::from(bank_actions),
                        cx.required_after,
                    ),
                    AcquirePlan::authored(),
                    cx.banks,
                    &cx.tick.cx,
                )
            }),
            worn: Arc::from(worn),
            keep_ids: Arc::clone(&self.keep_ids),
            carried_ids: Arc::from([]),
            equipment_slots: 0,
            selected: None,
            worn_index: 0,
            equipment: None,
            strip: self.strip,
            stripped: false,
            exclusive: self.exclusive,
            removing: false,
            receipt: None,
            survival: None,
            survival_attempted: None,
        })
    }
}
impl LoadoutPlan {
    fn resolve_item(&self, name: &str) -> Result<BankItem, ActionError> {
        self.resolved
            .iter()
            .find(|item| item.name.eq_ignore_ascii_case(name))
            .cloned()
            .ok_or_else(|| ActionError::Unavailable(Arc::from("unresolved loadout item")))
    }

    /// Withdrawals for each carried item that the bank must supply. A dose
    /// potion is met by any mix of its doses; when the bank cannot make up the
    /// rest, the run proceeds with the doses it holds.
    fn carry_bank_actions(&self, snapshot: SnapshotView<'_>, bank_actions: &mut Vec<BankAction>) {
        let stock = snapshot.stock();
        for (carry, family) in self.carry.iter().zip(self.doses.iter()) {
            if carry_met(&stock, carry, family.as_ref()) == Truth::True {
                continue;
            }
            let qty = match family {
                Some(family) => family.withdraw_target(&stock, carry),
                None => carry.qty,
            };
            bank_actions.push(BankAction::Withdraw {
                item: carry.item.clone(),
                qty,
            });
        }
    }

    /// The items one worn slot accepts, and the withdrawals it needs when none is carried.
    /// A non-quest metal armor piece takes any lower tier, and is left unworn when no tier
    /// is carried or banked (it was lost on a death): the fight goes on with what is worn.
    fn worn_slot_items(
        &self,
        snapshot: SnapshotView<'_>,
        slot: &str,
        name: &str,
        facts: crate::quester::loadouts::TierFacts,
        available: &[String],
        bank_actions: &mut Vec<BankAction>,
    ) -> Result<Arc<[BankItem]>, ActionError> {
        let stock = snapshot.stock();
        let flexible = !self.exclusive && armor_flexible(slot, name);
        let lower_tier = self.allow_lower_tier || flexible;
        let names = if lower_tier {
            crate::quester::loadouts::tier_candidates(
                slot,
                name,
                available,
                facts,
                &self.melee_family,
            )
        } else {
            vec![name.to_owned()]
        };
        if names.is_empty() && flexible {
            return Ok(Arc::from([]));
        }
        if names.is_empty() {
            return Err(ActionError::Unavailable(Arc::from(
                "no stat/quest-legal loadout tier",
            )));
        }
        let items = names
            .iter()
            .map(|name| self.resolve_item(name))
            .collect::<Result<Vec<_>, _>>()?;
        let carried = items
            .iter()
            .any(|item| stock.has(item.id, 1) == Truth::True);
        if !carried {
            if flexible && slot_unobtainable(&stock, items.iter().map(|item| item.id)) {
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Warn,
                    "quester loadout: no {name} tier is carried or banked; the {slot} slot stays as worn"
                );
                return Ok(Arc::from([]));
            }
            bank_actions.push(slot_withdrawal(&stock, &items, lower_tier));
        }
        Ok(Arc::from(items))
    }
}

/// The withdrawal that supplies one worn piece: the tier the session bank holds, any permitted
/// tier when lower tiers are allowed, otherwise the wanted item.
fn slot_withdrawal(stock: &Stock<'_>, items: &[BankItem], lower_tier: bool) -> BankAction {
    let banked = items
        .iter()
        .find(|item| stock.bank_has(item.id, 1) == Truth::True)
        .filter(|_| stock.banked_origin() == Origin::Session);
    match banked {
        Some(item) => BankAction::Withdraw {
            item: item.clone(),
            qty: 1,
        },
        None if lower_tier => BankAction::WithdrawAny {
            items: Arc::from(items),
            qty: 1,
        },
        None => BankAction::Withdraw {
            item: items[0].clone(),
            qty: 1,
        },
    }
}

/// The doses of one potion-like item (`Prayer potion(4)`): the lower-dose items
/// whose doses add up to the same total.
#[derive(Clone)]
pub(super) struct DoseFamily {
    full: i32,
    /// `(item id, doses)` of each lower-dose item.
    lower: Arc<[(i32, i32)]>,
}

/// The dose family of each carried item.
pub(super) fn dose_families(
    cx: &CompileContext<'_>,
    carry: &[CompiledCarry],
) -> Arc<[Option<DoseFamily>]> {
    carry
        .iter()
        .map(|entry| dose_family(cx, &entry.item))
        .collect()
}

/// The dose family of `item` when its name ends in a dose count of two or more.
fn dose_family(cx: &CompileContext<'_>, item: &BankItem) -> Option<DoseFamily> {
    let (base, full) = dose_split(&item.name)?;
    let mut lower = Vec::new();
    for dose in 1..full {
        let name = format!("{base}({dose})");
        let Some(found) = cx.selected.resolve_item_name(&name) else {
            continue;
        };
        if found
            .name
            .as_deref()
            .is_some_and(|found| found.eq_ignore_ascii_case(&name))
        {
            lower.push((found.id, dose));
        }
    }
    Some(DoseFamily {
        full,
        lower: Arc::from(lower),
    })
}

/// `Prayer potion(4)` into its base name and dose count, when two or more.
fn dose_split(name: &str) -> Option<(&str, i32)> {
    let open = name.rfind('(')?;
    let doses: i32 = name[open + 1..].strip_suffix(')')?.parse().ok()?;
    (doses >= 2).then(|| (&name[..open], doses))
}

impl DoseFamily {
    /// The doses of the family in the pack, when the pack is observed.
    fn held_doses(&self, stock: &Stock<'_>, full_id: i32) -> Option<i32> {
        let mut doses = stock.held(full_id)?.saturating_mul(self.full);
        for &(id, dose) in self.lower.iter() {
            doses = doses.saturating_add(stock.held(id)?.saturating_mul(dose));
        }
        Some(doses)
    }

    /// The held count of the full-dose item to withdraw up to: what makes the
    /// doses up to `carry.qty` full items, capped at what the bank holds.
    fn withdraw_target(&self, stock: &Stock<'_>, carry: &CompiledCarry) -> i32 {
        let held_full = stock.held(carry.item.id).unwrap_or(0);
        let Some(doses) = self.held_doses(stock, carry.item.id) else {
            return carry.qty;
        };
        let missing = carry
            .qty
            .saturating_mul(self.full)
            .saturating_sub(doses)
            .max(0);
        let wanted = held_full.saturating_add((missing + self.full - 1) / self.full);
        match stock.banked(carry.item.id) {
            Some(banked) if stock.banked_origin() == Origin::Session && banked > 0 => {
                wanted.min(held_full.saturating_add(banked))
            }
            _ => wanted,
        }
    }
}

/// Whether a carried item is met: held in full count, or as dose-equivalent
/// potions, or as the doses held when the bank has no full-dose item to add.
pub(super) fn carry_met(
    stock: &Stock<'_>,
    carry: &CompiledCarry,
    family: Option<&DoseFamily>,
) -> Truth {
    let exact = stock.holds(carry.item.id, carry.qty);
    let Some(family) = family else {
        return exact;
    };
    if exact == Truth::True {
        return Truth::True;
    }
    let Some(doses) = family.held_doses(stock, carry.item.id) else {
        return exact;
    };
    let wanted = carry.qty.saturating_mul(family.full);
    if doses >= wanted {
        return Truth::True;
    }
    let bank_dry =
        stock.banked_origin() == Origin::Session && stock.banked(carry.item.id) == Some(0);
    if doses > 0 && bank_dry {
        Truth::True
    } else {
        Truth::False
    }
}

/// Whether the slot's wanted item is non-quest metal armor (not a weapon): a
/// piece the fight can do without, or wear at a lower tier.
pub(super) fn armor_flexible(slot: &str, wanted: &str) -> bool {
    !slot.eq_ignore_ascii_case("righthand")
        && crate::melee_weapons::metal_tier_rank(wanted).is_some()
}

/// Whether the known bank memory shows none of the items carried or banked.
pub(super) fn slot_unobtainable(stock: &Stock<'_>, ids: impl Iterator<Item = i32>) -> bool {
    if stock.banked_origin() != Origin::Session {
        return false;
    }
    let mut ids = ids;
    ids.all(|id| stock.carried(id) == Some(0) && stock.banked(id) == Some(0))
}

/// The stat and quest facts that gate which loadout tiers the player may wear.
pub(super) fn tier_facts(snapshot: SnapshotView<'_>) -> crate::quester::loadouts::TierFacts {
    crate::quester::loadouts::TierFacts {
        attack: skill_base(snapshot, "attack").unwrap_or(0),
        defence: skill_base(snapshot, "defence").unwrap_or(0),
        ranged: skill_base(snapshot, "ranged").unwrap_or(0),
        lost_city: quest_complete(snapshot, "Lost City"),
        heroes: quest_complete(snapshot, "Heroes' Quest"),
        dragon_slayer: quest_complete(snapshot, "Dragon Slayer"),
    }
}

/// The base level of the named skill, when the stats are observed.
fn skill_base(snapshot: SnapshotView<'_>, name: &str) -> Option<i32> {
    let stats = snapshot.stats()?;
    stats
        .value
        .iter()
        .find(|stat| stat.name.eq_ignore_ascii_case(name))
        .map(|stat| stat.base)
}

/// Whether the named quest is complete, when the quest statuses are observed.
fn quest_complete(snapshot: SnapshotView<'_>, name: &str) -> bool {
    match snapshot.quest_statuses() {
        Some(rows) => rows.value.iter().any(|row| {
            row.name.eq_ignore_ascii_case(name)
                && row.status() == api::snapshot::QuestListStatus::Complete
        }),
        None => false,
    }
}

#[derive(Clone)]
pub(super) enum LoadoutStartPlan {
    Authored(LoadoutPlan),
    Survival {
        bank: Option<api::named_banks::NamedBank>,
        bank_required: bool,
        items: Arc<[BankItem]>,
        keep_ids: Arc<[i32]>,
        carried_ids: Arc<[i32]>,
        equipment_slots: u16,
        protect_worn: bool,
    },
}

impl LoadoutStartPlan {
    pub(super) fn begin_observed(
        &self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<LoadoutRun, ActionError> {
        match self {
            Self::Authored(plan) => plan.begin_observed(cx),
            Self::Survival {
                bank,
                bank_required,
                items,
                keep_ids,
                carried_ids,
                equipment_slots,
                protect_worn,
            } => {
                let selected = Some(api::game_data::for_revision(cx.tick.cx.revision()).map_err(
                    |_| ActionError::Unavailable(Arc::from("selected equipment facts unavailable")),
                )?);
                Ok(LoadoutRun {
                    bank: None,
                    worn: Arc::from(Vec::<Arc<[BankItem]>>::new()),
                    worn_index: 0,
                    equipment: None,
                    keep_ids: Arc::clone(keep_ids),
                    carried_ids: Arc::clone(carried_ids),
                    equipment_slots: *equipment_slots,
                    selected,
                    strip: false,
                    stripped: false,
                    exclusive: false,
                    removing: false,
                    receipt: None,
                    survival: Some(SurvivalLoadout {
                        bank: *bank,
                        bank_required: *bank_required,
                        items: Arc::clone(items),
                        protect_worn: *protect_worn,
                    }),
                    survival_attempted: None,
                })
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct SurvivalLoadout {
    pub(super) bank: Option<api::named_banks::NamedBank>,
    pub(super) bank_required: bool,
    pub(super) items: Arc<[BankItem]>,
    pub(super) protect_worn: bool,
}

pub(crate) struct SurvivalLoadoutRequest<'a> {
    pub items: &'a [BankItem],
    pub bank: Option<api::named_banks::NamedBank>,
    pub bank_required: bool,
    pub keep_ids: Arc<[i32]>,
    pub carried_ids: Arc<[i32]>,
    pub equipment_slots: u16,
    pub protect_worn: bool,
}

pub(crate) fn begin_survival_loadout(
    request: SurvivalLoadoutRequest<'_>,
    cx: &mut StepContext<'_, '_>,
) -> Result<Box<dyn StepRun>, ActionError> {
    let plan = LoadoutStartPlan::Survival {
        bank: request.bank,
        bank_required: request.bank_required,
        items: Arc::from(request.items),
        keep_ids: request.keep_ids,
        carried_ids: request.carried_ids,
        equipment_slots: request.equipment_slots,
        protect_worn: request.protect_worn,
    };
    let snapshot = cx.tick.cx.snapshot();
    if snapshot.inventory().is_none() || snapshot.equipment().is_none() {
        return Ok(Box::new(LoadoutObservationWait {
            plan,
            run: None,
            deadline: cx.tick.cx.active_now() + LOADOUT_OBSERVATION_TIMEOUT,
        }));
    }
    Ok(Box::new(plan.begin_observed(cx)?))
}
