//! End-to-end concrete quest simulator and minimum-solve analyzer backed by `rs2vm::sim`.

use super::model::{AuditQuestDoc, AuditSequence, AuditStep};
use super::sim_eval::{
    eval_skip_if, init_sim_state, lookup_item_trigger, lookup_loc_trigger, lookup_npc_trigger,
    lookup_use_trigger, plan_nav_leg, skill_name,
};
use super::{AuditFinding, AuditWorld};
use rs2vm::sim::{run_script, Origin, SimContext, SimRun, SimState, SimStop, SimWorldView};
use rs2vm::{Coord, ScriptId, VarpId};
use std::collections::{BTreeMap, HashSet};

/// Minimum-solve math summary derived from executing the quest bytecode offline.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct MinSolveSummary {
    /// Highest stat threshold tested by executed bytecode per skill name.
    pub proven_min_skills: BTreeMap<String, i32>,
    /// Declared skills in the quest JSON header.
    pub declared_skills: BTreeMap<String, i32>,
    /// Peak occupied backpack slots observed during simulation.
    pub peak_inv_slots: usize,
    /// Sequence of quest varp values observed.
    pub stages_visited: Vec<i32>,
    /// Whether the simulated run reached the quest's completion varp/bit.
    pub reached_complete: bool,
    /// Combat NPCs encountered with HP/morph notes.
    pub combat_npcs: Vec<String>,
    /// Count of RNG rolls encountered (`random`/`stat_random`).
    pub rng_rolls: usize,
}

/// Combined simulation findings and minimum-solve math report for one quest.
#[derive(Debug, Clone, serde::Serialize)]
pub struct QuestSimReport {
    pub quest_id: String,
    pub findings: Vec<AuditFinding>,
    pub min_solve: MinSolveSummary,
}

struct SimCtx<'a> {
    world: &'a AuditWorld,
    doc: &'a AuditQuestDoc,
    quest_varp: Option<VarpId>,
    state: SimState,
    must_keep_ids: HashSet<i32>,
    findings: Vec<AuditFinding>,
    summary: MinSolveSummary,
    recent_msgs: Vec<String>,
}

pub fn simulate_quest(world: &AuditWorld, doc: &AuditQuestDoc) -> QuestSimReport {
    let quest_varp = world.find_varp(&doc.varp).map(|(id, _)| id);
    let state = init_sim_state(world, doc);
    let must_keep_ids = doc
        .must_keep
        .iter()
        .filter_map(|s| world.resolve_obj_id(s))
        .collect();
    let mut summary = MinSolveSummary::default();
    for s in &doc.skills {
        summary
            .declared_skills
            .insert(s.skill.to_ascii_lowercase(), s.level);
    }
    let mut sim = SimCtx {
        world,
        doc,
        quest_varp,
        state,
        must_keep_ids,
        findings: Vec::new(),
        summary,
        recent_msgs: Vec::new(),
    };
    sim.run_all_sequences();
    sim.summary.peak_inv_slots = sim.state.peak_inv_slots;
    if let Some(vid) = sim.quest_varp {
        sim.summary.reached_complete = doc.is_complete(sim.state.varp(vid));
    }
    QuestSimReport {
        quest_id: doc.id.clone(),
        findings: sim.findings,
        min_solve: sim.summary,
    }
}

impl<'a> SimCtx<'a> {
    fn run_all_sequences(&mut self) {
        let mut guard = 0usize;
        let max_iters = (self.doc.sequences.len() * 3).max(8);
        while guard < max_iters {
            guard += 1;
            let cur = self.quest_varp.map_or(0, |id| self.state.varp(id));
            if self.summary.stages_visited.last().copied() != Some(cur) {
                self.summary.stages_visited.push(cur);
            }
            if self.doc.is_complete(cur) {
                return;
            }
            let Some(si) = self.find_sequence_for(cur) else {
                self.findings.push(AuditFinding::new(
                    "SIM-NO-SEQ",
                    "runner",
                    format!(
                        "quest varp `{}` reached {cur}, which matches no sequence in JSON",
                        self.doc.varp
                    ),
                ));
                return;
            };
            self.run_sequence(si, cur);
            let after = self.quest_varp.map_or(0, |id| self.state.varp(id));
            if after == cur {
                self.handle_stuck_sequence(si, cur);
                let next_stage = self.doc.sequences.get(si + 1).map(|s| s.stage);
                match (self.quest_varp, next_stage) {
                    (Some(vid), Some(ns)) if ns > cur => {
                        self.state.set_varp(vid, ns);
                    }
                    _ => return,
                }
            }
        }
    }

    fn find_sequence_for(&self, stage: i32) -> Option<usize> {
        self.doc.sequences.iter().position(|seq| {
            let hi = seq.stage_max.unwrap_or(seq.stage);
            stage >= seq.stage && stage <= hi
        })
    }

    fn run_sequence(&mut self, si: usize, start_stage: i32) {
        let seq = &self.doc.sequences[si];
        for (ti, step) in seq.steps.iter().enumerate() {
            let cur = self.quest_varp.map_or(0, |id| self.state.varp(id));
            let hi = seq.stage_max.unwrap_or(seq.stage);
            if cur < seq.stage || cur > hi {
                break;
            }
            if let Some(skip) = step.skip_if() {
                if eval_skip_if(
                    self.world,
                    &self.state,
                    self.quest_varp,
                    &self.recent_msgs,
                    skip,
                ) {
                    continue;
                }
            }
            let site = format!("seq[{si}](s={start_stage}).step[{ti}]");
            self.run_step(step, &site);
        }
    }

    fn handle_stuck_sequence(&mut self, si: usize, cur: i32) {
        let seq: &AuditSequence = &self.doc.sequences[si];
        let has_opaque = steps_have_opaque(&seq.steps);
        if has_opaque {
            return;
        }
        let tail: Vec<String> = self.recent_msgs.iter().rev().take(3).cloned().collect();
        self.findings.push(AuditFinding::new(
            "SIM-STAGE-STUCK",
            &format!("seq[{si}](s={cur})"),
            format!(
                "sequence finished all {} steps without advancing `{}` (still {cur}); recent msgs={tail:?}",
                seq.steps.len(),
                self.doc.varp
            ),
        ));
    }

    fn run_step(&mut self, step: &AuditStep, site: &str) {
        self.nav_to_step(step, site);
        match step {
            AuditStep::Acquire { item, qty, .. } => self.step_acquire(item, *qty, site),
            AuditStep::Equip {
                locked_slots,
                forbid_slots,
                food_hp,
                reserved_slots,
                min_free_slots,
                ..
            } => self.step_equip(
                locked_slots,
                forbid_slots,
                *food_hp,
                *reserved_slots,
                *min_free_slots,
            ),
            AuditStep::Talk {
                npc,
                npc_id,
                action,
                tile,
                choices,
                continue_only,
                ..
            } if !continue_only => {
                self.step_talk(
                    npc.as_deref(),
                    *npc_id,
                    action.as_deref(),
                    *tile,
                    choices,
                    site,
                );
            }
            AuditStep::Interact {
                target_kind,
                name,
                id,
                action,
                tile,
                choices,
                until_item,
                until_qty,
                ..
            } => self.step_interact(
                InteractArgs {
                    target_kind,
                    name: name.as_deref(),
                    id: *id,
                    action,
                    tile: *tile,
                    choices,
                    until_item: until_item.as_deref(),
                    until_qty: *until_qty,
                },
                site,
            ),
            AuditStep::Use {
                item,
                target_kind,
                target,
                target_id,
                tile,
                choices,
                repeat,
                ..
            } => self.step_use(
                UseArgs {
                    item,
                    target_kind,
                    target: target.as_deref(),
                    target_id: *target_id,
                    tile: *tile,
                    choices,
                    repeat: *repeat,
                },
                site,
            ),
            AuditStep::Combat {
                npc,
                npc_id,
                tile,
                loot,
                ..
            } => self.step_combat(npc.as_deref(), *npc_id, *tile, loot.as_deref(), site),
            AuditStep::Repeat {
                until,
                max_iters,
                steps,
                ..
            } => self.step_repeat(until.as_ref(), *max_iters, steps, site),
            _ => {}
        }
    }

    fn step_repeat(
        &mut self,
        until: Option<&serde_json::Value>,
        max_iters: u16,
        steps: &[AuditStep],
        site: &str,
    ) {
        let limit = if until.is_some() { max_iters.max(1) } else { 1 };
        for iter in 0..limit {
            if let Some(cond) = until {
                if eval_skip_if(
                    self.world,
                    &self.state,
                    self.quest_varp,
                    &self.recent_msgs,
                    cond,
                ) {
                    break;
                }
            }
            let before_coord = self.state.player_pos;
            let before_varp = self.quest_varp.map(|id| self.state.varp(id));
            let before_inv = self
                .state
                .inv(self.state.inv_id)
                .map(|inv| inv.slots.clone());
            for (i, inner) in steps.iter().enumerate() {
                if let Some(cond) = until {
                    if eval_skip_if(
                        self.world,
                        &self.state,
                        self.quest_varp,
                        &self.recent_msgs,
                        cond,
                    ) {
                        return;
                    }
                }
                if let Some(skip) = inner.skip_if() {
                    if eval_skip_if(
                        self.world,
                        &self.state,
                        self.quest_varp,
                        &self.recent_msgs,
                        skip,
                    ) {
                        continue;
                    }
                }
                let inner_site = format!("{site}.repeat[{iter}:{i}]");
                self.run_step(inner, &inner_site);
            }
            let after_inv = self
                .state
                .inv(self.state.inv_id)
                .map(|inv| inv.slots.clone());
            if self.state.player_pos == before_coord
                && self.quest_varp.map(|id| self.state.varp(id)) == before_varp
                && after_inv == before_inv
            {
                break;
            }
        }
    }

    fn nav_to_step(&mut self, step: &AuditStep, site: &str) {
        let Some((tile, radius)) = step.tile_and_radius() else {
            return;
        };
        let step_wildy = match step {
            AuditStep::Interact {
                allow_wilderness, ..
            }
            | AuditStep::Acquire {
                allow_wilderness, ..
            } => allow_wilderness.unwrap_or(false),
            _ => false,
        };
        let allow_wildy = self.doc.allow_wilderness || step_wildy;
        let in_wildy =
            tile[2] == 0 && (2944..=3392).contains(&tile[0]) && (3525..6400).contains(&tile[1]);
        if in_wildy && !allow_wildy {
            self.findings.push(AuditFinding::new(
                "SIM-WILDY",
                site,
                format!(
                    "target [{},{},{}] is in Wilderness with allow_wilderness=false",
                    tile[0], tile[1], tile[2]
                ),
            ));
        }
        match plan_nav_leg(
            self.world,
            &self.state,
            &self.doc.id,
            tile,
            radius,
            allow_wildy,
        ) {
            Ok(dest) => self.state.player_pos = dest,
            Err(msg) => {
                self.findings
                    .push(AuditFinding::new("SIM-NAV-NOPATH", site, msg));
                self.state.player_pos = Coord::new(tile[0], tile[2], tile[1]);
            }
        }
    }

    fn step_acquire(&mut self, item: &str, qty: i32, site: &str) {
        let Some(obj_id) = self.world.resolve_obj_id(item) else {
            return;
        };
        let inv_id = self.state.inv_id;
        let have = self.state.inv(inv_id).map_or(0, |i| i.total(obj_id));
        let need = (qty - have).max(0);
        if need == 0 {
            return;
        }
        let stackable = self.world.obj_stackable(obj_id);
        let added = self.state.inv_mut(inv_id).add(obj_id, need, stackable);
        self.state.track_peak_inv();
        if added < need {
            self.findings.push(AuditFinding::new(
                "SIM-INV-FULL",
                site,
                format!(
                    "acquire `{item}` qty={qty} overflowed backpack (added {added}/{need}, used={}/28)",
                    self.state.inv(inv_id).map_or(0, |i| i.used_slots())
                ),
            ));
        }
    }

    fn step_equip(
        &mut self,
        locked_slots: &BTreeMap<String, String>,
        forbid_slots: &[String],
        food_hp: Option<i32>,
        reserved_slots: Option<u8>,
        min_free_slots: Option<u8>,
    ) {
        let inv_id = self.state.inv_id;
        let worn_id = self.state.worn_id;
        if food_hp.is_some_and(|h| h > 0) || min_free_slots.is_some() || !forbid_slots.is_empty() {
            let keep = &self.must_keep_ids;
            let coins_id = self.world.resolve_obj_id("coins").unwrap_or(995);
            for slot in &mut self.state.inv_mut(inv_id).slots {
                if let Some((id, _)) = *slot {
                    if id != coins_id && !keep.contains(&id) {
                        *slot = None;
                    }
                }
            }
        }
        if !forbid_slots.is_empty() {
            self.state.inv_mut(worn_id).slots.fill(None);
        }
        for item_name in locked_slots.values() {
            if let Some(id) = self.world.resolve_obj_id(item_name) {
                self.state.inv_mut(worn_id).add(id, 1, false);
            }
        }
        if let Some(hp) = food_hp.filter(|&h| h > 0) {
            let sharks = (hp + 19) / 20;
            let shark_id = self.world.resolve_obj_id("shark").unwrap_or(385);
            let reserve = usize::from(reserved_slots.unwrap_or(0));
            let free = self.state.inv(inv_id).map_or(0, |i| i.free_space()) as usize;
            let to_add = (sharks as usize).min(free.saturating_sub(reserve)) as i32;
            self.state.inv_mut(inv_id).add(shark_id, to_add, false);
            self.state.track_peak_inv();
        }
    }

    fn step_talk(
        &mut self,
        npc: Option<&str>,
        npc_id: Option<i32>,
        action: Option<&str>,
        tile: Option<[i32; 3]>,
        choices: &[String],
        site: &str,
    ) {
        let Some((nid, npos)) = self.resolve_npc_at(npc_id, npc, tile) else {
            return;
        };
        let Some(sid) = lookup_npc_trigger(self.world, nid, action) else {
            return;
        };
        let mut ctx = SimContext::new(sid);
        ctx.active_npc = Some((nid, npos));
        ctx.choices = choices.to_vec();
        let before = self.quest_varp.map_or(0, |v| self.state.varp(v));
        let run = run_script(&self.world.program, &mut self.state, &ctx, self.world);
        self.inspect_run(&run, before, site, choices);
    }

    fn step_interact(&mut self, args: InteractArgs<'_>, site: &str) {
        if args.target_kind == "ground" {
            if let Some(name) = args.name {
                self.step_acquire(name, args.until_qty.max(1), site);
            }
            return;
        }
        let Some((sid, ctx_base)) = self.build_interact_ctx(&args, site) else {
            return;
        };
        let target_obj = args.until_item.and_then(|u| self.world.resolve_obj_id(u));
        let max_reps = if target_obj.is_some() { 12 } else { 1 };
        for rep in 0..max_reps {
            let before = self.quest_varp.map_or(0, |v| self.state.varp(v));
            let mut ctx = ctx_base.clone();
            ctx.script = sid;
            ctx.random_value = rep;
            let run = run_script(&self.world.program, &mut self.state, &ctx, self.world);
            self.inspect_run(&run, before, site, args.choices);
            if let Some(uid) = target_obj {
                let have = self
                    .state
                    .inv(self.state.inv_id)
                    .map_or(0, |i| i.total(uid));
                if have >= args.until_qty {
                    break;
                }
            }
        }
    }

    fn build_interact_ctx(
        &mut self,
        args: &InteractArgs<'_>,
        site: &str,
    ) -> Option<(ScriptId, SimContext)> {
        match args.target_kind {
            "loc" => {
                let (lid, lpos, shape, angle) =
                    self.resolve_loc_at(args.id, args.name, Some(args.action), args.tile)?;
                let sid = lookup_loc_trigger(self.world, lid, args.action)?;
                let mut ctx = SimContext::new(sid);
                ctx.active_loc = Some((lid, lpos, shape, angle));
                ctx.choices = args.choices.to_vec();
                Some((sid, ctx))
            }
            "npc" => {
                let (nid, npos) = self.resolve_npc_at(args.id, args.name, args.tile)?;
                let sid = lookup_npc_trigger(self.world, nid, Some(args.action))?;
                let mut ctx = SimContext::new(sid);
                ctx.active_npc = Some((nid, npos));
                ctx.choices = args.choices.to_vec();
                Some((sid, ctx))
            }
            "item" => {
                let name = args.name?;
                let oid = self.world.resolve_obj_id(name)?;
                let slot = self
                    .state
                    .inv(self.state.inv_id)
                    .and_then(|i| i.find_slot(oid));
                let Some(slot) = slot else {
                    self.findings.push(AuditFinding::new(
                        "SIM-MISSING-ITEM",
                        site,
                        format!("interact item `{name}` not in simulated backpack"),
                    ));
                    return None;
                };
                let sid = lookup_item_trigger(self.world, oid, args.action)?;
                let mut ctx = SimContext::new(sid);
                ctx.last_item = oid;
                ctx.last_slot = slot as i32;
                ctx.choices = args.choices.to_vec();
                Some((sid, ctx))
            }
            _ => None,
        }
    }

    fn step_use(&mut self, args: UseArgs<'_>, site: &str) {
        let Some(src_id) = self.world.resolve_obj_id(args.item) else {
            return;
        };
        let Some(src_slot) = self
            .state
            .inv(self.state.inv_id)
            .and_then(|i| i.find_slot(src_id))
        else {
            self.findings.push(AuditFinding::new(
                "SIM-MISSING-ITEM",
                site,
                format!("use item `{}` not in simulated backpack", args.item),
            ));
            return;
        };
        let Some((sid, mut ctx)) = self.build_use_ctx(&args, src_id, src_slot as i32, site) else {
            return;
        };
        let reps = match args.repeat {
            Some(0) => self
                .state
                .inv(self.state.inv_id)
                .map_or(1, |i| i.total(src_id).clamp(1, 28)) as u32,
            Some(n) => n.clamp(1, 28),
            None => 1,
        };
        for _ in 0..reps {
            let Some(cur_slot) = self
                .state
                .inv(self.state.inv_id)
                .and_then(|i| i.find_slot(src_id))
            else {
                break;
            };
            ctx.last_useslot = cur_slot as i32;
            ctx.script = sid;
            let before = self.quest_varp.map_or(0, |v| self.state.varp(v));
            let run = run_script(&self.world.program, &mut self.state, &ctx, self.world);
            self.inspect_run(&run, before, site, args.choices);
        }
    }

    fn build_use_ctx(
        &mut self,
        args: &UseArgs<'_>,
        src_id: i32,
        src_slot: i32,
        site: &str,
    ) -> Option<(ScriptId, SimContext)> {
        match args.target_kind {
            "loc" => {
                let (lid, lpos, shape, angle) =
                    self.resolve_loc_at(args.target_id, args.target, None, args.tile)?;
                let sid = lookup_use_trigger(self.world, "loc", lid)?;
                let mut ctx = SimContext::new(sid);
                ctx.active_loc = Some((lid, lpos, shape, angle));
                ctx.last_useitem = src_id;
                ctx.last_useslot = src_slot;
                ctx.choices = args.choices.to_vec();
                Some((sid, ctx))
            }
            "npc" => {
                let (nid, npos) = self.resolve_npc_at(args.target_id, args.target, args.tile)?;
                let sid = lookup_use_trigger(self.world, "npc", nid)?;
                let mut ctx = SimContext::new(sid);
                ctx.active_npc = Some((nid, npos));
                ctx.last_useitem = src_id;
                ctx.last_useslot = src_slot;
                ctx.choices = args.choices.to_vec();
                Some((sid, ctx))
            }
            "item" => {
                let tname = args.target?;
                let tid = self.world.resolve_obj_id(tname)?;
                let Some(tslot) = self
                    .state
                    .inv(self.state.inv_id)
                    .and_then(|i| i.find_slot(tid))
                else {
                    self.findings.push(AuditFinding::new(
                        "SIM-MISSING-ITEM",
                        site,
                        format!("use target item `{tname}` not in simulated backpack"),
                    ));
                    return None;
                };
                let sid = lookup_use_trigger(self.world, "item", tid)
                    .or_else(|| lookup_use_trigger(self.world, "item", src_id))?;
                let mut ctx = SimContext::new(sid);
                ctx.last_useitem = src_id;
                ctx.last_useslot = src_slot;
                ctx.last_item = tid;
                ctx.last_slot = tslot as i32;
                ctx.choices = args.choices.to_vec();
                Some((sid, ctx))
            }
            _ => None,
        }
    }

    fn step_combat(
        &mut self,
        npc: Option<&str>,
        npc_id: Option<i32>,
        tile: Option<[i32; 3]>,
        loot: Option<&str>,
        site: &str,
    ) {
        if let Some((nid, npos)) = self.resolve_npc_at(npc_id, npc, tile) {
            let hp = self
                .world
                .program
                .packs
                .npcs
                .get(&nid)
                .map_or(0, |c| c.stats[3]);
            let range = self
                .world
                .program
                .packs
                .npcs
                .get(&nid)
                .map_or(1, |c| c.attackrange);
            let cat = self
                .world
                .program
                .packs
                .npcs
                .get(&nid)
                .and_then(|c| c.category);
            let mut morphs = Vec::new();
            if let Some(trig) = self.world.program.trigger("AI_QUEUE3") {
                if let Some(sid) = self.world.program.lookup(trig, Some(nid), cat) {
                    let mut ctx = SimContext::new(sid);
                    ctx.active_npc = Some((nid, npos));
                    let run = run_script(&self.world.program, &mut self.state, &ctx, self.world);
                    morphs.extend(run.trace.npc_morphs.iter().copied());
                }
            }
            if !morphs.is_empty() {
                self.findings.push(AuditFinding::new(
                    "SIM-COMBAT-MORPH",
                    site,
                    format!(
                        "combat NPC {} (id={nid}) death script morphs via npc_changetype: {morphs:?}",
                        self.world.npc_label(nid)
                    ),
                ));
            }
            self.summary.combat_npcs.push(format!(
                "{}(id={nid},hp={hp},range={range},morphs={})",
                self.world.npc_label(nid),
                morphs.len()
            ));
        }
        if let Some(l) = loot {
            self.step_acquire(l, 1, site);
        }
    }

    fn inspect_run(&mut self, run: &SimRun, before_stage: i32, site: &str, authored: &[String]) {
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

    fn resolve_npc_at(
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

    fn resolve_loc_at(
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

struct InteractArgs<'a> {
    target_kind: &'a str,
    name: Option<&'a str>,
    id: Option<i32>,
    action: &'a str,
    tile: Option<[i32; 3]>,
    choices: &'a [String],
    until_item: Option<&'a str>,
    until_qty: i32,
}

struct UseArgs<'a> {
    item: &'a str,
    target_kind: &'a str,
    target: Option<&'a str>,
    target_id: Option<i32>,
    tile: Option<[i32; 3]>,
    choices: &'a [String],
    repeat: Option<u32>,
}

fn steps_have_opaque(steps: &[AuditStep]) -> bool {
    steps.iter().any(|s| match s {
        AuditStep::Custom { .. } | AuditStep::Combat { .. } | AuditStep::Widget { .. } => true,
        AuditStep::Repeat { steps, .. } => steps_have_opaque(steps),
        _ => false,
    })
}
