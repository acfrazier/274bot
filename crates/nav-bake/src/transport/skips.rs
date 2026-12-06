//! Skip-reason strings and the skip accounting helpers. Every reason is
//! counted once per unit it drops, and each string is the report's wording.

// ---------------------------------------------------------------------------
// Skip reasons (m8aq strings kept verbatim where they exist there).
// ---------------------------------------------------------------------------

use super::*;

pub(super) const SKIP_NO_RULE: &str = "no rule for this placement (script reports it unhandled)";
pub(super) const SKIP_DIALOG: &str = "destination is behind a dialog";
pub(super) const SKIP_HANDOFF: &str = "destination handed to another script";
pub(super) const SKIP_RANDOM: &str = "destination is randomised";
pub(super) const SKIP_UNPARSED: &str = "destination expression not understood";
pub(super) const SKIP_DEST_OUTSIDE: &str = "destination outside the grid box";
pub(super) const SKIP_SCATTER_NO_TILE: &str = "scattered landing has no walkable tile in its ring";
pub(super) const SKIP_UNPRICED: &str = "no measured tick cost for this loc name";
pub(super) const SKIP_NO_DOOR_CONFIGS: &str = "no door configs parsed under scripts/doors/configs";
pub(super) const SKIP_TELEPORT_BAD_DEST: &str = "teleport destination does not parse";
pub(super) const SKIP_TELEPORT_UNRESOLVED_RUNE: &str = "teleport rune name not in pack/obj.pack";
pub(super) const SKIP_TELEPORT_UNRESOLVED_ITEM: &str = "jewellery item name not in pack/obj.pack";
pub(super) const SKIP_TELEPORT_UNPROVEN_CONSUMPTION: &str =
    "jewellery inventory transformation is not proven";
pub(super) const SKIP_WILDERNESS_RULES: &str =
    "wilderness level formula or zones cannot be derived";
pub(super) const SKIP_TELEPORT_WILDY_CAP: &str = "teleport wilderness cap cannot be derived";
pub(super) const SKIP_SPIRIT_NO_DEST: &str = "spirit tree block lists no resolvable destination";
pub(super) const SKIP_ESSENCE_JOURNAL_NAME: &str =
    "Rune Mysteries journal name unresolved for essence-mine hops";
pub(super) const SKIP_ELKOY_JOURNAL_NAME: &str =
    "Tree Gnome Village journal name unresolved for Elkoy hops";
pub(super) const SKIP_SHILO_CART_JOURNAL_NAME: &str =
    "Shilo Village journal name unresolved for cart routes";
pub(super) const SKIP_SHILO_CART_HANDLER: &str =
    "cart dialogue has no recognized completion-gate shape";
pub(super) const SKIP_WEB_NO_FAR: &str = "slashable web has no standable far side";
pub(super) const SKIP_FREE_ARM_GATE_CONFLICT: &str =
    "door reads as both a varp-gated door and a directional free arm (gate kept)";
pub(super) const SKIP_GATE_MEMBER_OVERRIDE: &str =
    "closed gate member has a loc-specific open script (named override wins)";
pub(super) const SKIP_GATE_MEMBER_HANDLER: &str =
    "closed gate category has no generic open handler";
pub(super) const SKIP_GATE_MEMBER_SHAPE: &str =
    "closed gate member declares no Open op (unsupported shape)";
pub(super) const SKIP_DOOR_SHAPE: &str =
    "door placement shape has no ~door_open crossing (wall corner/L, or a non-generic diagonal)";
pub(super) const SKIP_DOOR_MEMBER_CONFLICT: &str =
    "closed door member is defined twice with different data";
pub(super) const SKIP_DOOR_MEMBER_SHAPE: &str = "closed door member declares no Open op";
pub(super) const SKIP_DOOR_MEMBER_HANDLER: &str =
    "closed door category has no generic open handler";
pub(super) const SKIP_DOOR_MEMBER_OVERRIDE: &str =
    "closed door member has a loc-specific open script (named override wins)";
pub(super) const SKIP_DOOR_MEMBER_STAGE: &str =
    "closed door member's next_loc_stage open leaf is unresolved";
pub(super) const SKIP_SWAP_DOOR_BLOCKS: &str = "in-place swap door's open loc still blocks walk";
pub(super) const SKIP_SCRIPTED_DOOR_SOURCE: &str =
    "scripted wall crossing opener is missing or declared twice, or its worn obj is unresolved";
pub(super) const SKIP_STAGE_DOOR_PROCS: &str =
    "no modelled engine door open proc is defined exactly once (no stage doors)";
pub(super) const SKIP_STAGE_DOOR_CONFLICT: &str =
    "named wall/ladder opener is declared more than once, unparsed, or split across aliases";
pub(super) const SKIP_STAGE_DOOR_UNPROVEN: &str =
    "named wall/ladder opener never provably moves the player across (dialog, NPC, key, write, or unmodelled check)";
pub(super) const SKIP_STAGE_DOOR_UNOBSERVABLE: &str =
    "named wall/ladder opener moves the player only behind a varp with no transmission or unique journal proof";
pub(super) const SKIP_GATE_MEMBER_STAGE: &str =
    "closed gate member's next_loc_stage open leaf is unresolved or mismatched";
pub(super) const SKIP_BRASS_KEY_SOURCE: &str =
    "brass-key door aliases, config, or handlers did not resolve";
pub(super) const SKIP_BRASS_KEY_SHAPE: &str =
    "brass-key door placement is not a level-0 straight wall";
pub(super) const SKIP_BRASS_KEY_ENDPOINT: &str =
    "brass-key door source teleport endpoint is not standable";
pub(super) const SKIP_GATE_MEMBER_PAIR: &str =
    "closed gate member has no adjacent paired open-stage placement";
pub(super) const SKIP_GATE_MEMBER_CONFLICT: &str =
    "closed gate member is defined twice with different data";
pub(super) const SKIP_MEMBERGATE_HANDLER: &str = "membergate named handler is missing";
pub(super) const SKIP_MEMBERGATE_CONFLICT: &str = "membergate is defined twice with different data";
pub(super) const SKIP_MEMBERGATE_STAGE: &str = "membergate open leaf is unresolved or mismatched";
pub(super) const SKIP_MEMBERGATE_PAIR: &str = "membergate has no complementary paired placement";
pub(super) const SKIP_MEMBERGATE_SHAPE: &str =
    "membergate declares no Open op or the wrong closed category";
pub(super) const SKIP_LEVER_SOURCE: &str = "wilderness lever script or constants did not load";
pub(super) const SKIP_LEVER_ROUTE: &str = "wilderness lever oploc1 block did not resolve to a hop";
pub(super) const SKIP_LEVER_GATE_PLACEMENT: &str = "state lever block has no placed lever or wall";
pub(super) const SKIP_LEVER_GATE_LANDING: &str =
    "state lever crossing has no two standable endpoints";
pub(super) const SKIP_LEVER_GATE_ZONE: &str =
    "state lever, stand or probe is more than two zones from the crossing";
pub(super) const SKIP_LEVER_GATE_STAND: &str =
    "state lever has no standable tile the engine operates it from, with a walk to the crossing";
pub(super) const SKIP_LEVER_GATE_NO_OPEN: &str =
    "state lever action does not open the crossing collaterally";
pub(super) const SKIP_LEVER_GATE_LIFE: &str = "state lever walk does not fit inside the open life";
pub(super) const SKIP_LEVER_GATE_STATE: &str = "state lever rows could not be indexed after sort";
pub(super) const SKIP_TOLL_OBJ_PACK: &str = "toll or shantay item name missing from pack/obj.pack";
pub(super) const SKIP_TOLL_CONFIG: &str =
    "Al Kharid border_gate.loc did not load or parse toll gates";
pub(super) const SKIP_TOLL_GATE: &str =
    "Al Kharid border toll gate placement did not derive crossings";
pub(super) const SKIP_TOLL_HENGE: &str = "Shantay henge doorway did not resolve to hops";
pub(super) const SKIP_MAGICGUILD_SCRIPT: &str = "magic guild opener script did not load or parse";
pub(super) const SKIP_MAGICGUILD_CONFIG: &str = "magic guild door config did not admit named doors";
pub(super) const SKIP_MAGICGUILD_DOOR: &str = "magic guild door placement did not derive crossings";
pub(super) const SKIP_RANGINGGUILD_CONFIG: &str =
    "ranging guild ranging.loc did not load or admit Open";
pub(super) const SKIP_RANGINGGUILD_SCRIPT: &str = "ranging guild door opener did not parse";
pub(super) const SKIP_RANGINGGUILD_PLACEMENT: &str =
    "ranging guild door placement is not the expected single diagonal";
pub(super) const SKIP_ZANARIS_SOURCE: &str =
    "Zanaris shed door script did not load or declare oploc1";
pub(super) const SKIP_ZANARIS_ROUTE: &str = "Zanaris shed door block did not resolve to a hop";
pub(super) const SKIP_ISLAND_ROPE_CONFIG: &str =
    "shortcuts.loc did not load or admit island_rope_swing";
pub(super) const SKIP_ISLAND_ROPE_PARAMS: &str =
    "island_rope_swing block missing start_coord or end_coord";
pub(super) const SKIP_ISLAND_ROPE_JOIN: &str =
    "island_rope_swing placement does not join start_coord";

/// Pack names for wilderness lever `[oploc1,*]` blocks (one skip unit each).
pub(super) const WILDERNESS_LEVER_LOC_NAMES: &[&str] = &["wildinlever", "wildoutlever"];
/// Pack names for Al Kharid border toll gates (one skip unit each).
pub(super) const TOLL_GATE_LOC_NAMES: &[&str] =
    &["border_gate_toll_left", "border_gate_toll_right"];
pub(super) const SHANTAY_HENGE_LOC_NAME: &str = "shantay_pass_henge_doorway";
/// One reciprocal enter/exit pair for ranging guild door 2514.
pub(super) const RANGINGGUILD_DECLARED_PAIR: usize = 1;
/// One Zanaris shed `[oploc1,zanarisdoor]` hop (per level-0 wall placement).
pub(super) const ZANARIS_DECLARED_ROUTES: usize = 1;

pub(super) fn bump(skipped: &mut HashMap<&'static str, usize>, reason: &'static str, n: usize) {
    if n > 0 {
        *skipped.entry(reason).or_default() += n;
    }
}

/// How many declared producer loc names are present in the selected pack.
pub(super) fn packed_declared_names(ids: &HashMap<String, i32>, names: &[&str]) -> usize {
    names.iter().filter(|name| ids.contains_key(**name)).count()
}

pub(super) fn wilderness_lever_applicable(ids: &HashMap<String, i32>) -> usize {
    packed_declared_names(ids, WILDERNESS_LEVER_LOC_NAMES)
}

pub(super) fn toll_gate_applicable(ids: &HashMap<String, i32>) -> usize {
    packed_declared_names(ids, TOLL_GATE_LOC_NAMES)
}

pub(super) fn toll_applicable_route_count(gate_applicable: usize, henge_applicable: bool) -> usize {
    gate_applicable + usize::from(henge_applicable)
}

/// One skip per unique packed declared loc id that is not in `admitted`.
/// Duplicate pack names for the same id are not counted twice.
pub(super) fn bump_unadmitted_packed_ids(
    skipped: &mut HashMap<&'static str, usize>,
    reason: &'static str,
    ids: &HashMap<String, i32>,
    names: &[&str],
    admitted: &HashSet<i32>,
) {
    let mut seen = HashSet::new();
    for name in names {
        let Some(&id) = ids.get(*name) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        if !admitted.contains(&id) {
            bump(skipped, reason, 1);
        }
    }
}
