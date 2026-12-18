//! Trace inspection and world-entity resolution helpers for `SimCtx`.

use super::sim_check::SimCtx;
use super::sim_eval::skill_name;
use super::AuditFinding;
use rs2vm::sim::{Origin, SimRun, SimStop};
use rs2vm::Coord;

impl<'a> SimCtx<'a> {
    pub(super) fn inspect_run(
        &mut self,
        run: &SimRun,
        before_stage: i32,
        site: &str,
        authored: &[String],
    ) {
        self.summary.rng_rolls += run.trace.rng_rolls.len();
        for m in &run.trace.messages {
            self.recent_msgs.push(m.clone());
        }
        if self.recent_msgs.len() > 24 {
            let drain = self.recent_msgs.len() - 24;
            self.recent_msgs.drain(..drain);
        }
        let after_stage = self.quest_varp.map_or(before_stage, |v| self.state.varp(v));
        let advanced = after_stage != before_stage
            || !run.trace.moves.is_empty()
            || run.trace.inv_deltas.iter().any(|d| d.delta != 0);

        for d in &run.trace.dialogs {
            if d.matched_choice.is_none() {
                self.findings.push(AuditFinding::new(
                    "SIM-DIALOG-MISS",
                    site,
                    format!(
                        "dialog offered {:?} but authored choices {:?} matched none (fell back to option 1)",
                        d.options, authored
                    ),
                ));
            }
        }
        for delta in &run.trace.inv_deltas {
            if delta.overflow > 0 {
                self.findings.push(AuditFinding::new(
                    "SIM-INV-FULL",
                    site,
                    format!(
                        "inv_add({}) overflowed by {} (backpack full)",
                        self.world.obj_label(delta.obj),
                        delta.overflow
                    ),
                ));
            }
        }
        self.inspect_branch_checks(run, advanced, site);
        if let SimStop::Error { reason, site: at } = &run.stop {
            self.findings.push(AuditFinding::new(
                "SIM-VM-ERR",
                site,
                format!(
                    "VM error at {}: {reason}",
                    self.world.program.format_site(*at)
                ),
            ));
        }
    }

    fn inspect_branch_checks(&mut self, run: &SimRun, advanced: bool, site: &str) {
        for chk in &run.trace.branch_checks {
            match chk.origin {
                Origin::Stat { id, .. } => {
                    let sname = skill_name(id).to_owned();
                    let is_gate_refusal = matches!(chk.op, "<" | "<=") && chk.taken;
                    let needed = match chk.op {
                        "<" => chk.threshold,
                        "<=" => chk.threshold + 1,
                        _ => 0,
                    };
                    if needed > 1 && needed <= 99 {
                        let e = self
                            .summary
                            .proven_min_skills
                            .entry(sname.clone())
                            .or_insert(0);
                        *e = (*e).max(needed);
                    }
                    if !advanced && is_gate_refusal && needed > chk.actual && needed <= 99 {
                        self.findings.push(AuditFinding::new(
                            "SIM-STAT-REQ",
                            site,
                            format!(
                                "script checked {sname} ({} {} {}) at {} and did not advance",
                                chk.actual,
                                chk.op,
                                chk.threshold,
                                self.world.program.format_site(chk.site)
                            ),
                        ));
                    }
                }
                Origin::InvCat { inv, category }
                    if !advanced && chk.actual > 0 && chk.threshold == 0 =>
                {
                    let offenders: Vec<String> = self
                        .state
                        .inv(inv)
                        .map(|c| c.items_in_cat(&self.world.program.packs, category))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|id| self.world.obj_label(id))
                        .collect();
                    self.findings.push(AuditFinding::new(
                        "SIM-CONTRABAND",
                        site,
                        format!(
                            "script checked inv_totalcat(inv={inv}, cat={category})={} > 0 (carrying {offenders:?}) and did not advance",
                            chk.actual
                        ),
                    ));
                }
                Origin::InvFree { inv } if !advanced && chk.actual < chk.threshold => {
                    self.findings.push(AuditFinding::new(
                        "SIM-INV-FULL",
                        site,
                        format!(
                            "script checked inv_freespace(inv={inv})={} {} {} and did not advance",
                            chk.actual, chk.op, chk.threshold
                        ),
                    ));
                }
                _ => {}
            }
        }
    }

    pub(super) fn resolve_npc_at(
        &self,
        id: Option<i32>,
        name: Option<&str>,
        tile: Option<[i32; 3]>,
    ) -> Option<(i32, Coord)> {
        let ids = self.world.resolve_npc_ids(id, name);
        if let Some(t) = tile {
            if let Some((_, pl)) = self.world.nearest_npc_placement(&ids, t) {
                return Some((pl.id, Coord::new(pl.x, pl.level, pl.z)));
            }
            return ids.first().map(|&nid| (nid, Coord::new(t[0], t[2], t[1])));
        }
        ids.first().map(|&nid| (nid, self.state.player_pos))
    }

    pub(super) fn resolve_loc_at(
        &self,
        id: Option<i32>,
        name: Option<&str>,
        action: Option<&str>,
        tile: Option<[i32; 3]>,
    ) -> Option<(i32, Coord, u8, u8)> {
        let ids = self.world.resolve_loc_ids(id, name, action);
        if let Some(t) = tile {
            if let Some((_, pl)) = self.world.nearest_loc_placement(&ids, t) {
                return Some((
                    pl.id,
                    Coord::new(pl.x, pl.level, pl.z),
                    pl.shape as u8,
                    pl.angle as u8,
                ));
            }
            return ids
                .first()
                .map(|&lid| (lid, Coord::new(t[0], t[2], t[1]), 10, 0));
        }
        ids.first().map(|&lid| (lid, self.state.player_pos, 10, 0))
    }
}
