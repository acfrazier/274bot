//! Bank, loadout and pack predicates.

use super::super::NoArgs;
use super::*;

pub(in crate::quester::families) fn compile_bank_known(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(BankKnown))
}

/// `True` once the account's bank memory is known (`Hint` or `Session`);
/// `Unknown` — never `False` — while it was never observed (design-bank-
/// snapshot §6 bug 6). The runner resolves the `Unknown` with one
/// provisioning scan, so an authored `scan` guarded by `bank_known` is
/// skipped after the memory learns the bank.
pub(super) struct BankKnown;
impl PredicatePlan for BankKnown {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        if cx.cx.snapshot().stock().banked_origin() == Origin::Unknown {
            Truth::Unknown
        } else {
            Truth::True
        }
    }
    fn requires_bank(&self) -> bool {
        true
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct BankHasArgs {
    /// Symbolic item config name.
    pub(super) obj: String,
    /// Minimum count; omitted or below 1 uses 1.
    #[serde(default = "one")]
    pub(super) qty: i32,
}

pub(in crate::quester::families) fn compile_bank_has(
    args: BankHasArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(BankHas {
        id: item(cx, &args.obj)?.id,
        qty: args.qty.max(1),
    }))
}

pub(super) struct BankHas {
    pub(super) id: i32,
    pub(super) qty: i32,
}
impl PredicatePlan for BankHas {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        cx.cx.snapshot().stock().bank_has(self.id, self.qty)
    }

    fn requires_bank(&self) -> bool {
        true
    }
}

/// The item ids a loadout slot accepts: its wanted item and, with `allow_lower_tier`, the
/// canonical items at its tier or a lower one, plus the named substitutes.
fn slot_ids(
    cx: &CompileContext<'_>,
    slot: &str,
    wanted_item: &BankItem,
    allow_lower_tier: bool,
) -> Vec<i32> {
    let mut ids = vec![wanted_item.id];
    if allow_lower_tier {
        for candidate in cx.selected.items() {
            if candidate.is_certificate() {
                continue;
            }
            let Some(name) = candidate.name.as_deref() else {
                continue;
            };
            let canonical = cx
                .selected
                .resolve_item_name(name)
                .is_some_and(|item| item.id == candidate.id);
            let same_tier = crate::melee_weapons::same_or_lower_metal_item(name, &wanted_item.name)
                || (slot.eq_ignore_ascii_case("righthand")
                    && crate::melee_weapons::same_or_lower_melee_weapon(name, &wanted_item.name));
            let special = (wanted_item.name.eq_ignore_ascii_case("dragon longsword")
                && name.eq_ignore_ascii_case("rune sword"))
                || (wanted_item.name.eq_ignore_ascii_case("rune platebody")
                    && name.eq_ignore_ascii_case("rune chainbody"));
            if canonical && (same_tier || special) {
                ids.push(candidate.id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
    }
    ids
}

/// Whether some worn slot of a loadout accepts the item id.
fn worn_by_some_slot(worn: &[Arc<[i32]>], id: i32) -> bool {
    worn.iter().any(|ids| ids.contains(&id))
}

pub(in crate::quester::families) fn compile_loadout_ready(
    args: LoadoutArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if args.exclusive && (args.strip || args.allow_lower_tier) {
        return Err(CompileError::code("exclusive-loadout-requires-exact-items"));
    }
    let qualified = if args.loadout.contains('/') {
        args.loadout
    } else {
        format!("{}/{}", cx.path.0, args.loadout)
    };
    let row = cx
        .loadouts
        .resolve(&qualified)
        .ok_or_else(|| CompileError::code("unknown-loadout"))?
        .row();
    let carry = compile_loadout_carry(&qualified, row, cx)?;
    let doses = dose_families(cx, &carry);
    let mut flexible = Vec::with_capacity(row.worn.len());
    let worn = row
        .worn
        .iter()
        .map(|(slot, wanted)| {
            let wanted_item = named_item(cx, wanted)?;
            let flex = !args.exclusive && armor_flexible(slot, wanted);
            flexible.push(flex);
            Ok(Arc::from(slot_ids(
                cx,
                slot,
                &wanted_item,
                args.allow_lower_tier || flex,
            )))
        })
        .collect::<Result<Vec<_>, CompileError>>()?;
    Ok(Arc::new(LoadoutReady {
        carry,
        doses,
        flexible: Arc::from(flexible),
        worn: Arc::from(worn),
        keep_ids: Arc::from(cx.keep_ids),
        strip: args.strip,
        exclusive: args.exclusive,
    }))
}

pub(super) struct LoadoutReady {
    pub(super) carry: Arc<[CompiledCarry]>,
    /// The dose family of each carried item, parallel to `carry`.
    pub(super) doses: Arc<[Option<DoseFamily>]>,
    /// Per worn slot: a non-quest metal armor piece that may stay unworn once
    /// no tier of it is carried or banked.
    pub(super) flexible: Arc<[bool]>,
    pub(super) worn: Arc<[Arc<[i32]>]>,
    pub(super) strip: bool,
    pub(super) keep_ids: Arc<[i32]>,
    pub(super) exclusive: bool,
}
impl PredicatePlan for LoadoutReady {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        if snapshot.inventory().is_none() {
            return Truth::Unknown;
        }
        let Some(equipment) = snapshot.equipment() else {
            return Truth::Unknown;
        };
        let stock = snapshot.stock();
        let carry_ready = self
            .carry
            .iter()
            .zip(self.doses.iter())
            .all(|(carry, family)| carry_met(&stock, carry, family.as_ref()) == Truth::True);
        let worn_ready = if self.strip {
            equipment
                .value
                .iter()
                .all(|row| row.count <= 0 || self.keep_ids.contains(&row.def.id))
        } else {
            self.worn
                .iter()
                .zip(self.flexible.iter())
                .all(|(ids, &flex)| {
                    stock.wears_any(ids) == Truth::True
                        || (flex && slot_unobtainable(&stock, ids.iter().copied()))
                })
        };
        let no_extra_equipment = !self.exclusive
            || equipment
                .value
                .iter()
                .all(|item| item.count <= 0 || worn_by_some_slot(&self.worn, item.def.id));
        if carry_ready && worn_ready && no_extra_equipment {
            Truth::True
        } else {
            Truth::False
        }
    }
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct PackOnlyArgs {
    /// Object aliases the pack may hold; none of them is required. The Path's
    /// protected items (the set `bank deposit_all` always keeps) are allowed too.
    pub(super) objs: Vec<String>,
}

pub(in crate::quester::families) fn compile_pack_only(
    args: PackOnlyArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let mut ids = cx.keep_ids.to_vec();
    for alias in &args.objs {
        ids.push(item(cx, alias)?.id);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(Arc::new(PackOnly {
        ids: Arc::from(ids),
    }))
}

/// True when every held pack row is an allowed id: a `bank deposit_all`
/// with the same keep list would move nothing.
pub(super) struct PackOnly {
    pub(super) ids: Arc<[i32]>,
}

impl PredicatePlan for PackOnly {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(inventory) = cx.cx.snapshot().inventory() else {
            return Truth::Unknown;
        };
        if inventory
            .value
            .iter()
            .all(|item| item.count <= 0 || self.ids.binary_search(&item.def.id).is_ok())
        {
            Truth::True
        } else {
            Truth::False
        }
    }
}
