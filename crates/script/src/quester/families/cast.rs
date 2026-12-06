//! The `cast` step: one spellbook spell, cast on the player or onto an NPC, a
//! loc, a pack item or a ground item.
//!
//! The spell is named in the Path and resolved at compile time against the
//! selected spellbook ([`api::game_data::SelectedGameData::cast_spell`]: the
//! teleport, utility and combat spell tables, each with the magic-tab
//! component the client presses). A cast on the player is one press of that
//! component through the prompt machine (`prompt::self_cast_plan`). A cast
//! onto a target is the `use_on` machine with the spell in the item's place:
//! its approach, target choice, "I can't reach that!" re-pick and dialogue
//! handling all apply, and the request it sends is `UseWidgetOn` instead of a
//! held-item use.
//!
//! Both forms check the content's own cast requirements before they send
//! anything (`check_spell_requirements`, `skill_magic/scripts/magic.rs2:12-51`:
//! members world, Magic level, runes after staff substitution) and fail the
//! step with the reason. Getting runes stays with the Path (`buy` and `bank`
//! steps). The step's own `settle` proves the content outcome: its message, an
//! inventory change, a quest stage, or the arrival tile.

use super::super::compile::{CompileContext, CompileError, StepPlan};
use super::{
    anchor_tile, compile_dialogue, prompt, reach, resolve_use_on_target, AnchorArg,
    DialogueDocument, ResolvedUseOnTarget, UseOnPlan, UseOnTarget,
};
use crate::cast::CastSource;
use api::game_data::{CastAim, CastSpell};
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

/// Cast one spellbook spell, on the player or onto one target.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct CastArgs {
    /// The spell: its display name (`Charge water orb`, `Varrock Teleport`,
    /// `Wind Strike`), its content spell constant (`water_orb`,
    /// `varrock_teleport`) or its dbrow name. It is resolved against the
    /// selected spellbook at compile time.
    spell: String,
    /// What the spell is cast onto. Omit it for a spell cast on the player
    /// (teleports, Bones to Bananas, Charge); a spell that aims at something
    /// needs exactly one selector that its button accepts: `npc` (combat
    /// spells), `loc` (orb charging), `item` (enchant, alchemy, Superheat
    /// Item) or `ground` (Telekinetic Grab). A `loc` or `ground` target may
    /// pin one tile with `tile` and `source`.
    #[serde(default)]
    target: Option<UseOnTarget>,
    /// Optional approach anchor, as for `use_on`. Only with a target.
    #[serde(default)]
    anchor: Option<AnchorArg>,
    /// Maximum interaction distance, as for `use_on`; 0 or omitted means 1
    /// tile. Only with a target.
    #[serde(default)]
    radius: i32,
    /// Dialogue policy after the cast, as for `use_on`: omission drains chat
    /// and Scroll/Book pages without answering menus. Only with a target.
    #[serde(default)]
    dialogue: Option<DialogueDocument>,
    /// Content citation for the spell and the script that handles the cast.
    #[cfg_attr(feature = "path-schema", schemars(regex(pattern = r"\S")))]
    source: String,
}

pub(super) fn compile_cast(
    args: CastArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args.source.trim().is_empty() {
        return Err(CompileError::code("source-required"));
    }
    let spell = cx
        .selected
        .cast_spell(&args.spell)
        .ok_or_else(|| CompileError::code("unresolved-spell").with_detail(args.spell.as_str()))?;
    let source = Arc::new(CastSource::new(&spell, cx.selected));
    let Some(target) = &args.target else {
        return self_cast(&args, &spell, source);
    };
    check_target_selectors(target, args.radius)?;
    let resolved = resolve_use_on_target(target, cx)?;
    check_aim(&spell, resolved.kind)?;
    let target_tile = cast_target_tile(target, resolved.kind)?;
    let tile = anchor_tile(args.anchor.as_ref())?;
    let ResolvedUseOnTarget {
        kind,
        id,
        name,
        npc_ids,
    } = resolved;
    let radius = cast_radius(kind, target_tile, tile, args.radius);
    Ok(Arc::new(UseOnPlan {
        item: Arc::from(""),
        item_id: -1,
        kind: Arc::from(kind),
        target_id: id,
        npc_ids,
        target_name: Some(name),
        product: None,
        until: None,
        no_product: None,
        tile,
        radius,
        settle_ms: None,
        target_tile,
        default_dialogue: args.dialogue.is_none(),
        dialogue_options: compile_dialogue(args.dialogue)?,
        approach: cast_approach(kind),
        cast: Some(source),
    }))
}

/// A spell cast on the player: one press of its component, with no target arguments.
fn self_cast(
    args: &CastArgs,
    spell: &CastSpell<'_>,
    source: Arc<CastSource>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if !spell.aims.is_empty() {
        return Err(CompileError::code("cast-target-required").with_detail(spell.name));
    }
    if args.anchor.is_some() || args.radius != 0 || args.dialogue.is_some() {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(prompt::self_cast_plan(source))
}

/// Exactly one target selector, and a non-negative radius.
fn check_target_selectors(target: &UseOnTarget, radius: i32) -> Result<(), CompileError> {
    if [
        target.npc.is_some(),
        target.loc.is_some(),
        target.item.is_some(),
        target.ground.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count()
        != 1
        || radius < 0
    {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(())
}

/// The spell must aim at the kind of target the request resolved to.
fn check_aim(spell: &CastSpell<'_>, kind: &str) -> Result<(), CompileError> {
    let aim = match kind {
        "npc" => CastAim::Npc,
        "loc" => CastAim::Loc,
        "item" => CastAim::HeldItem,
        _ => CastAim::GroundItem,
    };
    if !spell.aims.contains(&aim) {
        return Err(CompileError::code("cast-target-mismatch").with_detail(spell.name));
    }
    Ok(())
}

/// The authored pinned tile of a `loc` or `obj` target, when one is given.
fn cast_target_tile(target: &UseOnTarget, kind: &str) -> Result<Option<WorldTile>, CompileError> {
    match target.tile {
        Some(tile) if matches!(kind, "loc" | "obj") => anchor_tile(Some(&AnchorArg {
            tile,
            source: target.source.clone().unwrap_or_default(),
        })),
        Some(_) => Err(CompileError::code("invalid-args")),
        None => Ok(None),
    }
}

fn cast_radius(
    kind: &str,
    target_tile: Option<WorldTile>,
    tile: Option<WorldTile>,
    radius: i32,
) -> i32 {
    // A pinned loc with no anchor is chosen around the player, as `interact`
    // does for its pinned loc. A ground item is served from the approach range
    // (below), so with no anchor it is chosen within that range of the player;
    // pinned to a tile (radius 0, the area's "anywhere") the tile names it, and
    // the walk into range is the step's.
    match (kind, target_tile, tile) {
        ("loc", Some(_), None) => radius.max(reach::PROBE_RADIUS),
        ("obj", Some(_), None) => radius,
        ("obj", None, None) => radius.max(reach::PROBE_RADIUS),
        _ => radius.max(1),
    }
}

fn cast_approach(kind: &str) -> reach::ApproachMode {
    // A spell on a ground item is served from the engine's approach range with
    // line of sight (`[apobjt,magic:telekinetic_grab]`,
    // `skill_magic/scripts/spells/telegrab.rs2:2`; no `p_aprange` call, so the
    // default range), never from a stand beside the item.
    if kind == "obj" {
        reach::ApproachMode::Always(reach::APPROACH_RANGE as u8)
    } else {
        reach::ApproachMode::Never
    }
}
