use super::*;

fn selected_effects_equal(a: &[EffectRecord], b: &[EffectRecord], view: View) -> bool {
    a.iter()
        .filter(|r| view.holds(&r.effect))
        .map(|r| (&r.effect, r.ticks))
        .eq(b
            .iter()
            .filter(|r| view.holds(&r.effect))
            .map(|r| (&r.effect, r.ticks)))
}
pub(in crate::machine) fn state_eq(
    a: &State,
    b: &State,
    view: View,
    loop_item: Option<usize>,
) -> bool {
    a.frames == b.frames
        && a.ints == b.ints
        && a.strings == b.strings
        && a.player == b.player
        && a.protected == b.protected
        && a.active_loc == b.active_loc
        && a.active_npc
            .iter()
            .zip(&b.active_npc)
            .enumerate()
            .all(|(slot, (a, b))| loop_item == Some(slot) || a == b)
        && a.loc_iter == b.loc_iter
        && a.npc_iter == b.npc_iter
        && a.vars == b.vars
        && a.world == b.world
        && a.modal == b.modal
        && a.layout == b.layout
        && a.ticks == b.ticks
        && a.epoch == b.epoch
        && a.suspended == b.suspended
        && a.population_epoch == b.population_epoch
        && selected_effects_equal(&a.effects, &b.effects, view)
}
pub(super) fn result_eq(a: &PathResult, b: &PathResult, view: View) -> bool {
    matches!(a.end, End::Finished | End::AwaitingInput)
        && a.end == b.end
        && a.player == b.player
        && a.modal == b.modal
        && selected_effects_equal(&a.effects, &b.effects, view)
}
