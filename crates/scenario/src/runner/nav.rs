//! Whole-world routing: nav options, quest evidence, route arming over the collision + transport graph, and the per-cycle follow poll.

use std::sync::Arc;

use api::snapshot::WorldTile;
use client::client::Client;
use nav_executor::{TravelOptions, TravelOutcome};
use nav_planner::router::FindOptions;

use super::ScenarioRunner;
use crate::StepKind;

impl ScenarioRunner {
    pub(super) fn nav_find_opts(&self, force_teleports: bool) -> FindOptions {
        let n = &self.scenario.settings.nav;
        FindOptions {
            allow_teleports: force_teleports || n.allow_teleports,
            allow_wilderness: n.allow_wilderness,
            zones: if n.allow_danger_zones {
                nav_planner::zones::ZoneExempt::all()
            } else {
                nav_planner::zones::ZoneExempt::NONE
            },
            ..FindOptions::default()
        }
    }

    pub(super) fn capture_quest_evidence(&self) -> Option<nav_planner::quest_gates::QuestEvidence> {
        let catalog = self.quest_catalog.as_ref()?;
        let gens = self.snapshot.gens();
        // This provider belongs only to this runner. Its freshness floor
        // follows the runner's observed session and PlayerInfo generation.
        let stamp = api::quest_progress::EvidenceStamp {
            run: api::selected::RunKey {
                slot: 0,
                run: 0,
                session: gens.session,
            },
            tick: u64::from(self.snapshot.tick()),
            sequence: gens.player_info,
        };
        let provider = api::quest_progress::QuestListEvidenceProvider::from_snapshot(
            catalog,
            api::snapshot::SnapshotView::new(Some(&self.snapshot), stamp),
        );
        let bytes = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
            .extend(std::alloc::Layout::new::<
                api::quest_progress::QuestListEvidenceProvider,
            >())
            .ok()?
            .0
            .pad_to_align()
            .size()
            .checked_add(provider.retained_status_bytes())?;
        Some(
            nav_planner::quest_gates::QuestEvidence::new(Arc::new(provider), stamp)
                .with_owned_provider_bytes(bytes),
        )
    }

    /// Arm a whole-world route: `nav_planner::router::find` over the packed
    /// collision + transport graph loaded into [`NavWorld`] (the same
    /// surface the route is then walked on — the pack is baked from the
    /// maps, so it matches the live world). The origin is the observed
    /// player tile — a loc-blocked tele landing is fine, the router only
    /// tests tiles stepped *onto*.
    pub(super) fn arm_route(&mut self, dest: WorldTile, opts: FindOptions) -> Result<(), String> {
        let Some((hx, hz, hl)) = self.snapshot.tile() else {
            return Err("no player tile to route from".into());
        };
        let Some(world) = self.nav_world.as_ref() else {
            return Err("no nav world (run nav-pack); cannot route".into());
        };
        let from = WorldTile {
            x: hx,
            z: hz,
            level: hl,
        };
        // The live snapshot's facts gate the route: an edge the player
        // cannot pay / has not earned is not relaxed, and a `state_is` row
        // reads the snapshot's completed loc observations under the lease
        // of the pack this route searches (§5.4). The traveller's
        // latched essence-mine session lets a route from inside the mine
        // use the exit portal's return hop to the entry wizard.
        let mut state = nav_planner::WorldState::from_snapshot(&self.snapshot)
            .with_map_members(self.map_members);
        state = match nav_planner::producer::lease(world) {
            Ok(lease) => state.with_loc_state(&lease, &self.snapshot),
            Err(_) => state,
        };
        state.quest_evidence = self.capture_quest_evidence();
        let opts = FindOptions {
            essence: self.traveller.essence(),
            ..opts
        };
        match nav_planner::router::find_with(
            &world.collision,
            &world.graph,
            from,
            dest,
            opts,
            &state,
        ) {
            Ok(route) => {
                self.route = Some(route);
                self.route_quest_evidence = state.quest_evidence;
                Ok(())
            }
            Err(e) => Err(format!(
                "no world path from {from:?} to {dest:?}: {e:?} (essence {:?})",
                opts.essence
            )),
        }
    }

    /// Poll the armed nav route one leg per delivered client-cycle frame
    /// (`dirty` — any family generation moved). `find` already proved the
    /// route at arm time; a terminal outcome other than `Arrived` is a
    /// stall/refusal/block and fails the step with the traveller's own
    /// message. `Arrived` leaves the arm predicate (`Proof::Arrived`) to
    /// fire on the same poll's snapshot read.
    ///
    /// The poll options are a fresh default each call — this runner never
    /// sets an `on_leg` callback, so nothing needs to survive across client
    /// cycles (and a stored `TravelOptions<'static>` would make the runner
    /// non-`Send`, which the panel's shared runner slot requires).
    pub(super) fn step_route(&mut self, client: &mut Client) {
        let Some(route) = self.route.as_ref() else {
            return;
        };
        if matches!(&self.current_step().kind, StepKind::FollowWhen { may_poll, .. } if !may_poll(client, &self.snapshot))
        {
            return;
        }
        let route = route.clone();
        if crate::debug_enabled() {
            let lp = client.local_player.as_ref();
            let phys = lp.map(|p| ((p.x - 64) / 128, (p.z - 64) / 128));
            eprintln!(
                "[nav-runner] game_tick={} snap={:?} phys={:?} dest={:?} legs={} base=({},{}) route={:?} player_gen={} snapshot_game_tick={}",
                self.total_game_ticks,
                self.snapshot.tile(),
                phys,
                route.dest,
                route.legs.len(),
                client.map_build_base_x, client.map_build_base_z,
                lp.map(|p| (p.route_x[0], p.route_z[0])), client.gens.player, self.snapshot.tick(),
            );
        }
        // Exact dest: default close_enough=2 reports Arrived a tile or two
        // short, the proof (exact tile) fails, and the next poll re-starts
        // the original route — walker yo-yos back to the door. The packed
        // teleport list rides along so a jewellery rub hop can answer the
        // destination dialog's choice for its own landing. The options
        // (and their `self.nav_world` borrow) drop inside the block, so
        // the terminal-outcome path below can borrow `self` again.
        let outcome = {
            let mut options = TravelOptions {
                close_enough: 0,
                teleports: self
                    .nav_world
                    .as_ref()
                    .map(|w| nav_planner::transport::GraphView::teleports(&w.graph)),
                edges: self
                    .nav_world
                    .as_ref()
                    .map(|w| nav_planner::transport::GraphView::edges(&w.graph)),
                quest_evidence: self.route_quest_evidence.as_ref(),
                ..TravelOptions::default()
            };
            self.traveller
                .follow(client, &self.snapshot, route, &mut options)
        };
        let Some(outcome) = outcome else {
            return;
        };
        if crate::debug_enabled() {
            eprintln!("[nav-runner] follow outcome={outcome:?}");
        }
        if let TravelOutcome::Arrived { .. } = outcome {
            // Don't re-arm the original outside→door→dest legs next client cycle.
            self.route = None;
            self.route_quest_evidence = None;
            return;
        }
        self.finish_fail(&format!(
            "step {} ({}): follow {outcome:?}",
            self.step + 1,
            self.current_step().name
        ));
    }
}
