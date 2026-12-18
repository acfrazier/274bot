//! Offline Quester v2 verifier backed by `rs2vm`, `.jm2` maps, client config, and `nav-planner`.

mod inv_check;
mod map_check;
mod model;
mod nav_check;
mod sim_check;
mod sim_eval;
mod sim_inspect;
mod vm_check;

use crate::bake::config_jag_for;
use crate::transport::index::{
    loc_positions, npc_positions, pack_ids_by_name, NpcPlacement, Placement,
};
use client_adapter::config::{Cache, LocType, NpcType, ObjType};
use client_adapter::io::JagFile;
use nav_planner::world::NavWorld;
use rs2vm::program::{Program, Varp};
use rs2vm::sim::SimWorldView;
use rs2vm::{Coord, ScriptId, VarpId};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

pub use model::AuditQuestDoc;
pub use sim_check::{MinSolveSummary, QuestSimReport};

/// One structured offline verification finding for a quest JSON step.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AuditFinding {
    /// Machine-readable category (`LOC-TILE`, `NPC-TILE`, `VM-CHOICE`, `NAV-NOPATH`, `INV-UNWITHDRAWN`, etc.).
    pub code: String,
    /// Sequence and step locator within the quest document.
    pub site: String,
    /// Actionable human-readable explanation and ground-truth hint.
    pub detail: String,
}

impl AuditFinding {
    pub(crate) fn new(code: &str, site: &str, detail: String) -> Self {
        Self {
            code: code.to_owned(),
            site: site.to_owned(),
            detail,
        }
    }
}

/// Loaded rev-289 engine bytecode, map placements, client configs, and baked nav world.
pub struct AuditWorld {
    pub(crate) program: Program,
    pub(crate) locs: Vec<LocType>,
    pub(crate) npcs: Vec<NpcType>,
    pub(crate) objs: Vec<ObjType>,
    pub(crate) loc_pack: HashMap<String, i32>,
    pub(crate) loc_names_by_id: HashMap<i32, String>,
    pub(crate) npc_pack: HashMap<String, i32>,
    pub(crate) npc_names_by_id: HashMap<i32, String>,
    pub(crate) obj_pack: HashMap<String, i32>,
    pub(crate) obj_names_by_id: HashMap<i32, String>,
    pub(crate) loc_pos: HashMap<i32, Vec<Placement>>,
    pub(crate) npc_pos: HashMap<i32, Vec<NpcPlacement>>,
    pub(crate) nav: Option<NavWorld>,
    pub(crate) testbit_varps: HashSet<u16>,
    pub(crate) label_script_ids: HashSet<u32>,
    pub(crate) scripts_by_name: HashMap<String, Vec<ScriptId>>,
    pub(crate) quest_completions: BTreeMap<String, (String, i32, Option<u8>)>,
}

impl AuditWorld {
    /// Load engine scripts via `rs2vm`, `.jm2` placements, client cache config, and optional navpack.
    pub fn load(
        engine: &Path,
        content: &Path,
        cache_dir: &Path,
        nav_pack: Option<&Path>,
    ) -> Result<Self, String> {
        let jag_path = config_jag_for(289, cache_dir).map_err(|e| e.to_string())?;
        let jag_bytes =
            fs::read(&jag_path).map_err(|e| format!("read {}: {e}", jag_path.display()))?;
        let jag = JagFile::new(jag_bytes);
        let varbits = jag
            .read("varbit.dat")
            .ok_or_else(|| format!("missing varbit.dat in {}", jag_path.display()))?;
        let cache = Cache::unpack(&jag);
        let program = Program::load(engine, content, &varbits).map_err(|e| e.to_string())?;
        let nav = match nav_pack {
            Some(path) => {
                Some(NavWorld::load_pack(path).map_err(|e| format!("load navpack: {e}"))?)
            }
            None => None,
        };
        Ok(Self::from_parts(program, cache, content, nav))
    }

    fn from_parts(program: Program, cache: Cache, content: &Path, nav: Option<NavWorld>) -> Self {
        let loc_pack = pack_ids_by_name(content, "loc.pack");
        let loc_names_by_id = loc_pack.iter().map(|(k, &v)| (v, k.clone())).collect();
        let npc_pack = pack_ids_by_name(content, "npc.pack");
        let npc_names_by_id = npc_pack.iter().map(|(k, &v)| (v, k.clone())).collect();
        let obj_pack = pack_ids_by_name(content, "obj.pack");
        let obj_names_by_id = obj_pack.iter().map(|(k, &v)| (v, k.clone())).collect();
        let testbit_varps = vm_check::build_testbit_varps(&program);
        let mut scripts_by_name: HashMap<String, Vec<ScriptId>> = HashMap::new();
        let mut label_script_ids: HashSet<u32> = HashSet::new();
        for (&sid, script) in &program.scripts {
            let lower = script.name.to_ascii_lowercase();
            if lower.starts_with("[label,") {
                label_script_ids.insert(sid.0);
            }
            scripts_by_name.entry(lower).or_default().push(sid);
        }
        Self {
            program,
            locs: cache.locs,
            npcs: cache.npcs,
            objs: cache.objs,
            loc_pack,
            loc_names_by_id,
            npc_pack,
            npc_names_by_id,
            obj_pack,
            obj_names_by_id,
            loc_pos: loc_positions(content),
            npc_pos: npc_positions(content),
            nav,
            testbit_varps,
            label_script_ids,
            scripts_by_name,
            quest_completions: BTreeMap::new(),
        }
    }

    /// Register completion varp metadata for all quest docs so prereqs seed accurately.
    pub fn register_quest_completions(&mut self, docs: &[AuditQuestDoc]) {
        for doc in docs {
            let entry = (doc.varp.clone(), doc.complete, doc.complete_bit);
            self.quest_completions
                .insert(doc.id.to_ascii_lowercase(), entry.clone());
            self.quest_completions
                .insert(doc.display.to_ascii_lowercase(), entry);
        }
    }

    /// Run concrete step-by-step `rs2vm::sim` verification and minimum-solve analysis on one quest.
    pub fn simulate_quest(&self, doc: &AuditQuestDoc) -> QuestSimReport {
        sim_check::simulate_quest(self, doc)
    }

    pub(crate) fn resolve_obj_id(&self, raw: &str) -> Option<i32> {
        let key = raw.trim();
        if key.is_empty() {
            return None;
        }
        if let Ok(id) = key.parse::<i32>() {
            return Some(id);
        }
        let lower = key.to_ascii_lowercase();
        if let Some(&id) = self.obj_pack.get(&lower) {
            return Some(id);
        }
        let under = lower.replace([' ', '-', '\''], "_");
        if let Some(&id) = self.obj_pack.get(&under) {
            return Some(id);
        }
        self.objs
            .iter()
            .enumerate()
            .find(|(_, o)| o.name.eq_ignore_ascii_case(key))
            .and_then(|(i, _)| i32::try_from(i).ok())
    }

    pub(crate) fn obj_label(&self, id: i32) -> String {
        let cfg = self
            .obj_names_by_id
            .get(&id)
            .map(String::as_str)
            .unwrap_or("?");
        let disp = usize::try_from(id)
            .ok()
            .and_then(|i| self.objs.get(i))
            .map(|o| o.name.as_str())
            .unwrap_or("");
        if disp.is_empty() {
            cfg.to_owned()
        } else {
            format!("{disp}/{cfg}")
        }
    }

    /// Run all offline map, `rs2vm` bytecode, nav-planner, and inventory flow checks on one quest.
    pub fn audit_quest(&self, doc: &AuditQuestDoc) -> Vec<AuditFinding> {
        let mut out = Vec::new();
        map_check::check_quest_map(self, doc, &mut out);
        vm_check::check_quest_vm(self, doc, &mut out);
        nav_check::check_quest_nav(self, doc, &mut out);
        inv_check::check_quest_inv(doc, &mut out);
        out
    }

    pub(crate) fn loc_label(&self, id: i32) -> String {
        let cfg = self
            .loc_names_by_id
            .get(&id)
            .map(String::as_str)
            .unwrap_or("?");
        let disp = usize::try_from(id)
            .ok()
            .and_then(|i| self.locs.get(i))
            .map(|l| l.name.as_str())
            .unwrap_or("");
        if disp.is_empty() {
            cfg.to_owned()
        } else {
            format!("{disp}/{cfg}")
        }
    }

    pub(crate) fn npc_label(&self, id: i32) -> String {
        let cfg = self
            .npc_names_by_id
            .get(&id)
            .map(String::as_str)
            .unwrap_or("?");
        let disp = usize::try_from(id)
            .ok()
            .and_then(|i| self.npcs.get(i))
            .map(|n| n.name.as_str())
            .unwrap_or("");
        if disp.is_empty() {
            cfg.to_owned()
        } else {
            format!("{disp}/{cfg}")
        }
    }

    pub(crate) fn resolve_loc_ids(
        &self,
        id: Option<i32>,
        name: Option<&str>,
        want_op: Option<&str>,
    ) -> Vec<i32> {
        if let Some(exact) = id {
            return vec![exact];
        }
        let Some(raw) = name.map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        if let Some(&cid) = self.loc_pack.get(raw) {
            ids.push(cid);
        }
        for (idx, loc) in self.locs.iter().enumerate() {
            let Ok(lid) = i32::try_from(idx) else {
                continue;
            };
            if loc.name.eq_ignore_ascii_case(raw)
                && !ids.contains(&lid)
                && want_op.is_none_or(|op| loc_matches_op(loc, op))
            {
                ids.push(lid);
            }
        }
        ids
    }

    pub(crate) fn resolve_npc_ids(&self, id: Option<i32>, name: Option<&str>) -> Vec<i32> {
        if let Some(exact) = id {
            return vec![exact];
        }
        let Some(raw) = name.map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        if let Some(&cid) = self.npc_pack.get(raw) {
            ids.push(cid);
        }
        for (idx, npc) in self.npcs.iter().enumerate() {
            let Ok(nid) = i32::try_from(idx) else {
                continue;
            };
            if npc.name.eq_ignore_ascii_case(raw) && !ids.contains(&nid) {
                ids.push(nid);
            }
        }
        ids
    }

    pub(crate) fn nearest_loc_placement(
        &self,
        ids: &[i32],
        tile: [i32; 3],
    ) -> Option<(i32, Placement)> {
        let mut best: Option<(i32, Placement)> = None;
        for id in ids {
            let Some(rows) = self.loc_pos.get(id) else {
                continue;
            };
            for &pl in rows {
                if pl.level != tile[2] {
                    continue;
                }
                let d = (pl.x - tile[0]).abs().max((pl.z - tile[1]).abs());
                if best.is_none_or(|(prev, _)| d < prev) {
                    best = Some((d, pl));
                }
            }
        }
        best
    }

    pub(crate) fn nearest_loc_any_level(&self, ids: &[i32], tile: [i32; 3]) -> Option<Placement> {
        let mut best: Option<(i32, Placement)> = None;
        for id in ids {
            let Some(rows) = self.loc_pos.get(id) else {
                continue;
            };
            for &pl in rows {
                let d = (pl.x - tile[0]).abs().max((pl.z - tile[1]).abs());
                if best.is_none_or(|(prev, _)| d < prev) {
                    best = Some((d, pl));
                }
            }
        }
        best.map(|(_, p)| p)
    }

    pub(crate) fn nearest_npc_placement(
        &self,
        ids: &[i32],
        tile: [i32; 3],
    ) -> Option<(i32, &NpcPlacement)> {
        let mut best: Option<(i32, &NpcPlacement)> = None;
        for id in ids {
            let Some(rows) = self.npc_pos.get(id) else {
                continue;
            };
            for pl in rows {
                if pl.level != tile[2] {
                    continue;
                }
                let d = (pl.x - tile[0]).abs().max((pl.z - tile[1]).abs());
                if best.is_none_or(|(prev, _)| d < prev) {
                    best = Some((d, pl));
                }
            }
        }
        best
    }

    pub(crate) fn nearest_npc_any_level(
        &self,
        ids: &[i32],
        tile: [i32; 3],
    ) -> Option<&NpcPlacement> {
        let mut best: Option<(i32, &NpcPlacement)> = None;
        for id in ids {
            let Some(rows) = self.npc_pos.get(id) else {
                continue;
            };
            for pl in rows {
                let d = (pl.x - tile[0]).abs().max((pl.z - tile[1]).abs());
                if best.is_none_or(|(prev, _)| d < prev) {
                    best = Some((d, pl));
                }
            }
        }
        best.map(|(_, p)| p)
    }

    pub(crate) fn find_varp(&self, name: &str) -> Option<(VarpId, &Varp)> {
        self.program
            .packs
            .varps
            .iter()
            .find(|(_, v)| v.name.eq_ignore_ascii_case(name))
            .map(|(&id, v)| (id, v))
    }

    pub(crate) fn varp_uses_testbit(&self, name: &str) -> bool {
        self.find_varp(name)
            .is_some_and(|(id, _)| self.testbit_varps.contains(&id.0))
    }

    pub(crate) fn npc_entry_scripts(&self, ids: &[i32]) -> Vec<ScriptId> {
        let mut out = Vec::new();
        for id in ids {
            let Some(cfg) = self.npc_names_by_id.get(id) else {
                continue;
            };
            let lower = cfg.to_ascii_lowercase();
            for prefix in ["opnpc1", "apnpc1", "opnpc3", "apnpc3", "opnpcu"] {
                let key = format!("[{prefix},{lower}]");
                if let Some(sids) = self.scripts_by_name.get(&key) {
                    out.extend_from_slice(sids);
                }
            }
        }
        out
    }

    pub(crate) fn loc_entry_scripts(&self, ids: &[i32]) -> Vec<ScriptId> {
        let mut out = Vec::new();
        for id in ids {
            let Some(cfg) = self.loc_names_by_id.get(id) else {
                continue;
            };
            let lower = cfg.to_ascii_lowercase();
            for prefix in ["oploc", "aploc"] {
                for slot in 1..=5 {
                    let key = format!("[{prefix}{slot},{lower}]");
                    if let Some(sids) = self.scripts_by_name.get(&key) {
                        out.extend_from_slice(sids);
                    }
                }
            }
        }
        out
    }
}

fn loc_matches_op(loc: &LocType, want: &str) -> bool {
    let openable =
        map_check::op_matches(want, "Search") || map_check::op_matches(want, "Climb-down");
    loc.op
        .iter()
        .flatten()
        .any(|o| map_check::op_matches(o, want) || (openable && map_check::op_matches(o, "Open")))
}

impl SimWorldView for AuditWorld {
    fn obj_stackable(&self, obj_id: i32) -> bool {
        usize::try_from(obj_id)
            .ok()
            .and_then(|i| self.objs.get(i))
            .is_some_and(|o| o.stackable)
    }

    fn obj_name(&self, obj_id: i32) -> Option<&str> {
        usize::try_from(obj_id)
            .ok()
            .and_then(|i| self.objs.get(i))
            .map(|o| o.name.as_str())
    }

    fn obj_cost(&self, obj_id: i32) -> i32 {
        usize::try_from(obj_id)
            .ok()
            .and_then(|i| self.objs.get(i))
            .map_or(0, |o| o.cost)
    }

    fn obj_members(&self, obj_id: i32) -> bool {
        usize::try_from(obj_id)
            .ok()
            .and_then(|i| self.objs.get(i))
            .is_some_and(|o| o.members)
    }

    fn npc_name(&self, npc_id: i32) -> Option<&str> {
        usize::try_from(npc_id)
            .ok()
            .and_then(|i| self.npcs.get(i))
            .map(|n| n.name.as_str())
    }

    fn loc_name(&self, loc_id: i32) -> Option<&str> {
        usize::try_from(loc_id)
            .ok()
            .and_then(|i| self.locs.get(i))
            .map(|l| l.name.as_str())
    }

    fn loc_exists(&self, coord: Coord, loc_id: i32) -> bool {
        let Some(rows) = self.loc_pos.get(&loc_id) else {
            return false;
        };
        rows.iter()
            .any(|p| p.x == coord.x() && p.z == coord.z() && p.level == coord.level())
    }

    fn npc_find(&self, coord: Coord, npc_id: i32, distance: i32) -> Option<Coord> {
        let rows = self.npc_pos.get(&npc_id)?;
        rows.iter()
            .filter(|p| p.level == coord.level())
            .map(|p| {
                let d = (p.x - coord.x()).abs().max((p.z - coord.z()).abs());
                (d, Coord::new(p.x, p.level, p.z))
            })
            .filter(|(d, _)| *d <= distance.max(8))
            .min_by_key(|(d, _)| *d)
            .map(|(_, c)| c)
    }

    fn map_blocked(&self, coord: Coord) -> bool {
        let Some(nav) = self.nav.as_ref() else {
            return false;
        };
        let tile = api::snapshot::WorldTile {
            x: coord.x(),
            z: coord.z(),
            level: coord.level(),
        };
        !nav.collision.walkable(tile)
    }
}
