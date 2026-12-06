//! Entry lookup, machine execution and the entry-level peak records of a candidate run.

use std::time::Instant;

use rs2vm::machine::{EntryFailure, Limits, Machine, View};
use rs2vm::{LocTypeId, ScriptId};

use super::*;

impl NavShadow {
    /// The placed world entry matching a candidate's placement.
    pub(super) fn world_placed_id(&self, loc_type: i32, placement: &Placement) -> Option<PlacedId> {
        self.world
            .placements(loc_type)
            .iter()
            .find(|world_placement| world_placement.placement == *placement)
            .map(|world_placement| world_placement.placed_id)
    }

    /// The OPLOC1 handler script selected for a loc type.
    pub(super) fn oploc1_script(&self, loc_type: i32) -> Option<ScriptId> {
        let trigger = self.program.trigger("OPLOC1")?;
        let category = self
            .program
            .packs
            .locs
            .get(&LocTypeId(loc_type))
            .and_then(|config| config.category);
        self.program.lookup(trigger, Some(loc_type), category)
    }

    /// The report of one entry before its run, carrying the handler's identity.
    pub(super) fn entry_report(
        &self,
        candidate: CandidateEntry<'_>,
        placed_id: PlacedId,
        script_id: Option<ScriptId>,
    ) -> EntryReport {
        let script = script_id.and_then(|id| self.program.script(id));
        EntryReport {
            loc_type: candidate.loc_type,
            placed_id: placed_id.0,
            handler_script: script_id.map(|id| id.0),
            handler_name: script.map(|script| script.name.to_string()),
            handler_source: script.map(|script| script.source.to_string()),
            role: candidate.role_name.to_owned(),
            placement: Some(placement_summary(candidate.placement)),
            stand: candidate.stand.map(tile_summary),
            stage_owned: candidate.stage_owned,
            legacy_handler: candidate.legacy_handler.to_owned(),
            execution: empty_execution("missing OPLOC1 handler"),
        }
    }

    /// Run the machine over one entry, returning its outcome and wall-clock nanoseconds.
    pub(super) fn run_entry(&self, entry: Entry) -> (Result<Run, EntryFailure>, u128) {
        let run_started = Instant::now();
        let machine = Machine::new(&self.program, self.profile, &self.world);
        let run = machine.run(entry, View::NAV, Limits::default());
        (run, run_started.elapsed().as_nanos())
    }
}
