//! Loadout compile, plan and survival start.

use super::loadout_run::{LoadoutObservationWait, LoadoutRun};
use super::*;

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
    let mut resolved = Vec::new();
    let carry = compile_loadout_carry(&qualified, row, cx)?;
    for entry in carry.iter() {
        let item = &entry.item;
        if !resolved.iter().any(|known: &BankItem| known.id == item.id) {
            resolved.push(item.clone());
        }
    }
    let mut worn_items = Vec::with_capacity(row.worn.len());
    for (slot, wanted) in &row.worn {
        let item = named_item(cx, wanted)?;
        if !resolved.iter().any(|known| known.id == item.id) {
            resolved.push(item.clone());
        }
        worn_items.push((slot.clone(), item));
    }
    let melee_family: Arc<[api::game_data::EquipmentNameEntry]> = Arc::from(
        cx.selected
            .equipment_names()
            .map(|facts| facts.melee_weapons.clone())
            .unwrap_or_default(),
    );
    for candidate in cx.selected.items() {
        if candidate.is_certificate() {
            continue;
        }
        let Some(name) = candidate.name.as_deref() else {
            continue;
        };
        // Name resolution can scan aliases and ambiguous display rows. Only
        // candidates that match this loadout need that canonicality check.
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
    Ok(Arc::new(LoadoutPlan {
        bank: cx.bank,
        bank_required: cx.bank_required,
        row: Arc::new(row.clone()),
        carry,
        resolved: Arc::from(resolved),
        melee_family,
        keep_ids: Arc::from(cx.keep_ids),
        allow_lower_tier: args.allow_lower_tier,
        strip: args.strip,
        exclusive: args.exclusive,
    }))
}

pub(in crate::quester::families) fn compile_loadout_carry(
    qualified: &str,
    row: &api::loadout::Loadout,
    cx: &CompileContext<'_>,
) -> Result<Arc<[CompiledCarry]>, CompileError> {
    if let Some(carry) = cx.loadout_carry.get(qualified) {
        return Ok(Arc::clone(carry));
    }
    // Operator-only rows have no authored Path carry to reuse.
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
        let skill = |name: &str| {
            snapshot.stats().and_then(|stats| {
                stats
                    .value
                    .iter()
                    .find(|stat| stat.name.eq_ignore_ascii_case(name))
                    .map(|stat| stat.base)
            })
        };
        let quest_complete = |name: &str| {
            snapshot.quest_statuses().is_some_and(|rows| {
                rows.value.iter().any(|row| {
                    row.name.eq_ignore_ascii_case(name)
                        && row.status() == api::snapshot::QuestListStatus::Complete
                })
            })
        };
        let facts = crate::quester::loadouts::TierFacts {
            attack: skill("attack").unwrap_or(0),
            defence: skill("defence").unwrap_or(0),
            ranged: skill("ranged").unwrap_or(0),
            lost_city: quest_complete("Lost City"),
            heroes: quest_complete("Heroes' Quest"),
            dragon_slayer: quest_complete("Dragon Slayer"),
        };
        let available = self
            .resolved
            .iter()
            .map(|candidate| candidate.name.to_string())
            .collect::<Vec<_>>();
        let resolve = |name: &str| {
            self.resolved
                .iter()
                .find(|item| item.name.eq_ignore_ascii_case(name))
                .cloned()
                .ok_or_else(|| ActionError::Unavailable(Arc::from("unresolved loadout item")))
        };
        let stock = snapshot.stock();
        let mut bank_actions = Vec::new();
        let mut worn = Vec::new();
        if !self.strip {
            for carry in self.carry.iter() {
                if stock.holds(carry.item.id, carry.qty) != Truth::True {
                    bank_actions.push(BankAction::Withdraw {
                        item: carry.item.clone(),
                        qty: carry.qty,
                    });
                }
            }
            for (slot, name) in &self.row.worn {
                let names = if self.allow_lower_tier {
                    crate::quester::loadouts::tier_candidates(
                        slot,
                        name,
                        &available,
                        facts,
                        &self.melee_family,
                    )
                } else {
                    vec![name.clone()]
                };
                if names.is_empty() {
                    return Err(ActionError::Unavailable(Arc::from(
                        "no stat/quest-legal loadout tier",
                    )));
                }
                let items = names
                    .iter()
                    .map(|name| resolve(name))
                    .collect::<Result<Vec<_>, _>>()?;
                // Only a session observation fixes a tier before the bank opens.
                let carried = items
                    .iter()
                    .any(|item| stock.has(item.id, 1) == Truth::True);
                if !carried {
                    if let Some(banked) = items
                        .iter()
                        .find(|item| stock.bank_has(item.id, 1) == Truth::True)
                        .filter(|_| stock.banked_origin() == Origin::Session)
                    {
                        bank_actions.push(BankAction::Withdraw {
                            item: banked.clone(),
                            qty: 1,
                        });
                    } else if self.allow_lower_tier {
                        bank_actions.push(BankAction::WithdrawAny {
                            items: Arc::from(items.clone()),
                            qty: 1,
                        });
                    } else {
                        bank_actions.push(BankAction::Withdraw {
                            item: items[0].clone(),
                            qty: 1,
                        });
                    }
                }
                worn.push(Arc::from(items));
            }
            // No `Close` here: the trip leaves the bank open for the next
            // step's run to reuse (design-bank-snapshot §4 F3).
        }
        Ok(LoadoutRun {
            bank: (!bank_actions.is_empty()).then(|| {
                AcquireRun::new(
                    AcquireRequest::bank_actions(
                        self.bank,
                        self.bank_required,
                        Arc::from(bank_actions),
                        false,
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
