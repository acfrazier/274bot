//! Argument documents of the `combat` step and its end predicate.
use super::super::super::path::PredicateDocument;
use super::super::{AnchorArg, LineRuleDocument};
use super::*;
use crate::combat::{MeleeMode, RangedMode, Style};
use serde::Deserialize;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct CombatArgs {
    /// Target selector; exactly one supported target mode is required.
    pub(super) target: TargetArgs,
    /// Combat action and style configuration.
    pub(super) tactic: TacticArgs,
    /// Optional melee attack mode.
    #[serde(default)]
    pub(super) melee_mode: Option<MeleeMode>,
    /// Optional named loadout for the encounter: the loadout of the opening
    /// `tactic.style`.
    #[serde(default)]
    pub(super) loadout: Option<String>,
    /// Optional named loadout per combat style. The machine wears the
    /// loadout of a style when it switches to that style in the middle of a
    /// fight (when the opponent protects against the opening style, when
    /// ammunition or runes run out, and when the opponent stays out of melee
    /// reach). A style with no loadout is never a switch target. Naming the
    /// opening style here and in `loadout` is refused.
    #[serde(default)]
    pub(super) loadouts: Option<StyleLoadoutsArg>,
    /// Selected spell aliases in explicit manual order; null uses native selection.
    #[serde(default)]
    pub(super) spells: Option<Vec<String>>,
    /// Permit native selection after the explicit manual order is exhausted.
    #[serde(default)]
    pub(super) fallback_spells: bool,
    /// Optional sourced stand tile; `anchor` is accepted as an alias.
    #[serde(default, alias = "anchor")]
    pub(super) stand: Option<AnchorArg>,
    /// Danger-zone permissions for this step's return and abort walks.
    #[serde(default)]
    pub(super) cross: Vec<String>,
    /// Use protect to enable WalkGuard protection on this step's own walks.
    #[serde(default)]
    pub(super) guard: Option<String>,
    /// Optional named or inline search area.
    #[serde(default)]
    pub(super) area: Option<AreaArg>,
    /// Maximum distance in tiles before the target is considered lost.
    pub(super) lost_radius: u8,
    /// Opt in to START a fight with the named `target.player`. The global
    /// operator setting `pvp.start_fights` also opts in; without either the
    /// step is refused (`pvp-not-allowed`). Fighting back needs neither.
    #[serde(default)]
    pub(super) pvp: bool,
    /// Maximum game ticks to spend on a combat attempt.
    pub(super) kill_budget_ticks: u16,
    /// Optional loot configs with per-kill inventory thresholds, not total requirements.
    #[serde(default)]
    pub(super) loot: Vec<LootArg>,
    /// Optional dialogue with the exact NPC produced by the defeated target.
    #[serde(default)]
    pub(super) finish: Option<FinishArgs>,
    /// Optional predicate that ends the combat loop when true.
    #[serde(default)]
    pub(super) until: Option<PredicateDocument>,
    /// Optional success predicate that ends the combat loop when true.
    #[serde(default)]
    pub(super) win: Option<PredicateDocument>,
    /// Loot one selected item until held, re-engaging up to `max_kills`.
    #[serde(default)]
    pub(super) until_drop: Option<UntilDropArgs>,
}

/// Item and confirmed-kill budget for a combat step that waits for its drop.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct UntilDropArgs {
    /// Selected item alias to loot and hold.
    pub(super) obj: String,
    /// Maximum confirmed kills, including the kill whose loot is collected.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(super) max_kills: u32,
    /// Authored stop name reported when the kill budget is spent without the item.
    #[cfg_attr(feature = "path-schema", schemars(length(min = 1)))]
    #[cfg_attr(feature = "path-schema", schemars(regex(pattern = r"\S")))]
    pub(super) stop: String,
}

/// The named loadout of each combat style (PVP-DESIGN-1026 §4.1).
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct StyleLoadoutsArg {
    /// Name or Path-qualified name of the melee loadout.
    #[serde(default)]
    pub(super) melee: Option<String>,
    /// Name or Path-qualified name of the ranged loadout.
    #[serde(default)]
    pub(super) ranged: Option<String>,
    /// Name or Path-qualified name of the magic loadout.
    #[serde(default)]
    pub(super) mage: Option<String>,
}

/// One optional loot item, either a single-item or explicit per-kill threshold.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(super) enum LootArg {
    /// Optionally take a selected item when its inventory count is below one.
    Alias(String),
    /// Optionally take a selected item below its authored inventory threshold.
    Quantity(LootQuantityArg),
}

/// Optional per-kill looting threshold for one selected item.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct LootQuantityArg {
    /// Selected item config, resolved to an exact item identity.
    pub(super) obj: String,
    /// Positive inventory threshold for optional looting; caller until/settle proves the total.
    pub(super) qty: u32,
}

/// Dialogue which completes the post-combat transformation phase.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct FinishArgs {
    /// Selected config of the transformed NPC.
    pub(super) npc: String,
    /// Ordered text fragments used by the shared dialogue answer selector.
    #[serde(default)]
    pub(super) prefer: Vec<String>,
    /// Optional one-based dialogue option index.
    #[serde(default)]
    pub(super) choose: Option<i32>,
    /// Current-page text rules checked before the general preferences.
    #[serde(default)]
    pub(super) line_rules: Vec<LineRuleDocument>,
    /// Refuse missing or ambiguous answer text instead of choosing a fallback.
    #[serde(default)]
    pub(super) strict: bool,
    /// Skip a `prefer` entry that already answered a page in this
    /// conversation, so a repeated menu can be answered once and left.
    /// `line_rules` and `choose` are unaffected. With this option on,
    /// `prefer` holds at most 32 entries; a longer list fails compilation.
    #[serde(default)]
    pub(super) answer_once: bool,
    /// Positive game-tick budget for the complete transformation and dialogue.
    pub(super) max_ticks: u32,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct TargetArgs {
    /// One or more NPC config names to target.
    #[serde(default)]
    pub(super) npc: Option<NpcArg>,
    /// Select NPCs or players that are already attacking the player.
    #[serde(default)]
    pub(super) attacker: Option<AttackerArgs>,
    /// A named player to fight. Where the game allows player combat (the
    /// Wilderness and a duel pen) and the step or the global setting opts in.
    #[serde(default)]
    pub(super) player: Option<String>,
    /// Require the chosen NPC not to be targeting another player.
    #[serde(default)]
    pub(super) not_targeting_others: Option<bool>,
    /// Policy used when choosing among matching targets.
    #[serde(default)]
    pub(super) pick: Option<PickArg>,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(super) enum NpcArg {
    /// A single NPC config name.
    One(String),
    /// Several alternative NPC config names.
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct AttackerArgs {
    /// Include NPC attackers.
    pub(super) npcs: bool,
    /// Include player attackers.
    pub(super) players: bool,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum PickArg {
    /// Choose the closest matching target.
    Nearest,
    /// Choose a matching target at random.
    Random,
    /// Choose the matching target with the lowest health.
    LowestHealth,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct TacticArgs {
    /// Combat opening mode; only `open` is currently supported.
    pub(super) kind: String,
    /// Attack style; `melee`, `ranged`, and `mage` are supported.
    pub(super) style: String,
    #[serde(default)]
    pub(super) ranged_style: RangedMode,
    /// Maximum distance at which to engage a target.
    pub(super) engage_radius: u8,
    /// Whether to enable auto-retaliation; defaults to true.
    #[serde(default = "default_auto_retaliate")]
    pub(super) auto_retaliate: bool,
    /// Optional fallback; only `abort` is currently supported.
    #[serde(default)]
    pub(super) fallback: Option<String>,
}

pub(super) fn default_auto_retaliate() -> bool {
    true
}

pub(super) fn validate_style_options(
    style: Style,
    melee_mode: Option<MeleeMode>,
) -> Result<(), CompileError> {
    if style == Style::Ranged && melee_mode.is_some() {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(super) enum AreaArg {
    /// Name of an area declared in the quest header.
    Named(String),
    /// Inline one or more sourced region boxes.
    Inline(InlineArea),
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct InlineArea {
    /// Optional single region box `[x1, z1, x2, z2, level]`.
    #[serde(default, rename = "box")]
    pub(super) one: Option<[i32; 5]>,
    /// Optional list of region boxes `[x1, z1, x2, z2, level]`.
    #[serde(default)]
    pub(super) boxes: Option<Vec<[i32; 5]>>,
    /// Source citation for these authored region boxes.
    pub(super) source: String,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct CombatEndArgs {
    /// Combat outcome to match.
    pub(super) end: CombatEndName,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum CombatEndName {
    Killed,
    TargetGone,
    NoTarget,
    Budget,
    Died,
    Aborted,
    AbortedUnattackable,
}
