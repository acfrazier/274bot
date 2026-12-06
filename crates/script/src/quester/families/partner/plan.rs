//! Compiles a partner step into its reciprocal plan: one trade plan for each role of the phase.
use super::super::super::compile::{
    CompileContext, CompileError, CompiledPath, StepContext, StepPlan, StepRun,
};

use super::super::super::pair::*;
use super::super::validate_tile;
use super::args::{items, Args, Item};
use super::run::PartnerRun;
use super::trade::TradePlan;
use crate::native::ActionError;
use api::selected::FactKey;
use api::WorldTile;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(in crate::quester::families) fn compile(
    args: Args,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    let pair = cx
        .pair
        .ok_or_else(|| CompileError::code("partner-declaration-required"))?;
    if args.phase.is_empty() || args.phase.ends_with(":admission") {
        return Err(CompileError::code("partner-invalid-phase"));
    }
    validate_tile(args.rendezvous.tile, &args.rendezvous.source)?;
    let role = pair
        .declaration
        .roles
        .iter()
        .position(|role| &role.id == pair.role)
        .ok_or_else(|| CompileError::code("partner-invalid-role"))?;
    let give = items(args.give, cx)?;
    let take = items(args.take, cx)?;
    check_transfer(&give, &take)?;
    let budget = budget_ticks(args.timeout_ticks)?;
    let [x, z, level] = args.rendezvous.tile;
    let tile = WorldTile { x, z, level };
    let phase = FactKey::new(&args.phase);
    let (left_give, left_take) = if role == 0 {
        (&give, &take)
    } else {
        (&take, &give)
    };
    let signature = plan_signature(
        &pair.digest,
        &args.phase,
        [x, z, level, i32::from(budget)],
        left_give,
        left_take,
    );
    let actions = role_actions(role, phase.clone(), tile, budget, give, take);
    Ok(Arc::new(PartnerPlan {
        role: pair.role.clone(),
        plan: Arc::new(CompiledPairPlan {
            path: cx.path.clone(),
            protocol: pair.declaration.protocol.clone(),
            digest: pair.digest,
            phase,
            roles: pair.declaration.roles.clone(),
            signature,
            actions: Some(actions),
        }),
    }))
}

/// A transfer must move at least one item, and no item may be both given and taken.
fn check_transfer(give: &[Item], take: &[Item]) -> Result<(), CompileError> {
    if (give.is_empty() && take.is_empty()) || shares_item(give, take) {
        return Err(CompileError::code("partner-unprovable-transfer"));
    }
    Ok(())
}

/// The observed-tick budget of the trade, defaulting to 100 ticks.
fn budget_ticks(timeout: Option<u16>) -> Result<u16, CompileError> {
    let budget = timeout.unwrap_or(100);
    if !(1..=6000).contains(&budget) {
        return Err(CompileError::code("partner-invalid-budget"));
    }
    Ok(budget)
}

/// The two trade plans of the phase, ordered so that the caller's own role is first.
fn role_actions(
    role: usize,
    phase: FactKey,
    tile: WorldTile,
    budget: u16,
    give: Arc<[Item]>,
    take: Arc<[Item]>,
) -> [Arc<dyn StepPlan>; 2] {
    let forward: Arc<dyn StepPlan> = Arc::new(TradePlan {
        phase: phase.clone(),
        tile,
        give: Arc::clone(&give),
        take: Arc::clone(&take),
        budget,
    });
    let reverse: Arc<dyn StepPlan> = Arc::new(TradePlan {
        phase,
        tile,
        give: take,
        take: give,
        budget,
    });
    if role == 0 {
        [forward, reverse]
    } else {
        [reverse, forward]
    }
}

/// The digest that binds a phase to its path, rendezvous, budget and the transfer rows of the
/// caller's own role.
fn plan_signature(
    digest: &[u8],
    phase: &str,
    rendezvous: [i32; 4],
    left_give: &[Item],
    left_take: &[Item],
) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(digest);
    hash.update(phase.as_bytes());
    for value in rendezvous {
        hash.update(value.to_le_bytes());
    }
    for rows in [left_give, left_take] {
        hash.update((rows.len() as u32).to_le_bytes());
        for row in rows.iter() {
            hash.update(row.id.to_le_bytes());
            hash.update(row.qty.to_le_bytes());
        }
    }
    hash.finalize().into()
}

/// Whether an item of  is also in .
fn shares_item(give: &[Item], take: &[Item]) -> bool {
    give.iter().any(|row| contains_item(take, row.id))
}

fn contains_item(items: &[Item], id: i32) -> bool {
    items.iter().any(|item| item.id == id)
}

/// The runner performs this barrier before provisioning or either irreversible join.
pub(crate) fn admission(path: &CompiledPath) -> Result<Arc<dyn StepPlan>, ActionError> {
    let declaration = path.partner.as_ref().ok_or(ActionError::Stale)?;
    let role = path.role.as_ref().ok_or(ActionError::Stale)?.clone();
    let phase = FactKey::new(&format!("{}:admission", declaration.protocol.0));
    let mut hash = Sha256::new();
    hash.update(path.digest);
    hash.update(phase.0.as_bytes());
    Ok(Arc::new(PartnerPlan {
        role,
        plan: Arc::new(CompiledPairPlan {
            path: path.id.clone(),
            protocol: declaration.protocol.clone(),
            digest: path.digest,
            phase,
            roles: declaration.roles.clone(),
            signature: hash.finalize().into(),
            actions: None,
        }),
    }))
}

struct PartnerPlan {
    role: FactKey,
    plan: Arc<CompiledPairPlan>,
}
impl StepPlan for PartnerPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let port = cx.tick.pairs.ok_or_else(|| {
            ActionError::Unavailable(Arc::from(
                "partner capability is not installed in this Play",
            ))
        })?;
        let settings = port.settings(cx.tick.cx.run()).map_err(PairError::action)?;
        let partner = settings
            .partner
            .ok_or(PairError::MissingPartner)
            .map_err(PairError::action)?;
        let (observed_gang, owned) = port.gang(cx.tick.cx.run()).map_err(PairError::action)?;
        if owned.run != cx.tick.cx.run() {
            return Err(ActionError::Stale);
        }
        let token = port
            .begin(PairRequest {
                caller: cx.tick.cx.run(),
                partner,
                caller_role: self.role.clone(),
                phase: self.plan.phase.clone(),
                plan: Arc::clone(&self.plan),
                observed_gang,
                declared_gang: settings.gang,
                evidence: cx.tick.cx.evidence(),
            })
            .map_err(|error| match error {
                PairError::PartnerNotInPlay | PairError::NotReady | PairError::Busy => {
                    ActionError::Busy
                }
                error => error.action(),
            })?;
        Ok(Box::new(PartnerRun {
            port: port.shared(),
            token,
            phase: self.plan.phase.clone(),
            command: None,
            active: None,
            reported: false,
            waiting: true,
        }))
    }
}
