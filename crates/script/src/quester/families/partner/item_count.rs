//! The partner item-count predicate: the quest items the reciprocal role holds.
use super::super::super::compile::{CompileContext, CompileError, PredicateContext, PredicatePlan};
use super::super::super::pair::*;
use super::super::resolve_obj;
use api::selected::Truth;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct PartnerItemCountArgs {
    /// Unnoted Arrav shield-half or certificate alias.
    pub(super) obj: String,
    /// Minimum quantity in the current reciprocal role's backpack, from 1 to 28.
    pub(super) qty: i32,
}

pub(in crate::quester::families) fn compile_partner_item_count(
    args: PartnerItemCountArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let pair = cx
        .pair
        .ok_or_else(|| CompileError::code("partner-declaration-required"))?;
    let obj = args.obj.strip_prefix("obj:").unwrap_or(&args.obj);
    if !PairQuest::from_path(cx.path.0.as_ref())
        .is_some_and(|quest| quest.recovery_items().contains(&obj))
    {
        return Err(CompileError::code("partner-item-not-a-recovery-item"));
    }
    if !(1..=28).contains(&args.qty) {
        return Err(CompileError::code("partner-invalid-quantity"));
    }
    let own = pair
        .declaration
        .roles
        .iter()
        .position(|role| &role.id == pair.role)
        .ok_or_else(|| CompileError::code("partner-invalid-role"))?;
    Ok(Arc::new(PartnerItemCount {
        request: PairItemRequest {
            path: cx.path.clone(),
            protocol: pair.declaration.protocol.clone(),
            digest: pair.digest,
            own: pair.declaration.roles[own].clone(),
            peer: pair.declaration.roles[1 - own].clone(),
            obj: resolve_obj(cx, obj)?,
        },
        minimum: args.qty,
    }))
}

struct PartnerItemCount {
    request: PairItemRequest,
    minimum: i32,
}
impl PredicatePlan for PartnerItemCount {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(port) = cx.pairs else {
            return Truth::Unknown;
        };
        match port.partner_item_count(cx.cx.evidence(), &self.request) {
            Ok(count) if count >= self.minimum => Truth::True,
            Ok(_) => Truth::False,
            Err(_) => Truth::Unknown,
        }
    }
}
