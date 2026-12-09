//! The live layers: actors, ground items, projectiles and the armed route.

use api::snapshot::WorldTile;
use frontend_core::OpRef;

use crate::vector::phosphor::Beam;

use super::draw::{Painter, SceneFrame, ITEM, LOCAL, MESH_RADIUS, MIN_DOTS, PAWN, ROUTE, SHOT};
use super::input::{tile_centre, Pawn, PawnKind, Shot};
use super::project::{Pt, TILE};

/// A person's height above the ground, scene units; an NPC's grows with its
/// size.
const PERSON: f32 = 190.0;
const NPC_BASE: f32 = 150.0;
/// The head diamond's radius and the heading tick's length.
const HEAD: f32 = 26.0;
const TICK: f32 = 44.0;
/// Half the span of a player's arms, at 70 % of its height.
const ARMS: f32 = 30.0;
/// The ring round the local player: radius and sides.
const RING: f32 = 58.0;
const RING_SIDES: usize = 16;
/// Half the width an actor is picked by, per tile of its size.
const PICK_HALF: f32 = 40.0;
/// A ground item's diamond radius.
const ITEM_RADIUS: f32 = 30.0;
/// A projectile's flight height and the share of its flight its streak spans.
const SHOT_HEIGHT: f32 = 100.0;
const STREAK: f32 = 0.12;
/// Route dashes: the share of each tile drawn, and the longest step drawn.
const DASH: f32 = 0.6;
const LONGEST_STEP: f32 = 2.5;
/// The client's 2048-circle yaw.
const YAW_FULL: f32 = 2048.0;

/// The ground direction an orientation faces (0 south, 512 west).
fn facing(yaw: i32) -> (f32, f32) {
    let (sin, cos) = (yaw as f32 * std::f32::consts::TAU / YAW_FULL).sin_cos();
    (-sin, -cos)
}

fn body_height(kind: PawnKind, size: u8) -> f32 {
    match kind {
        PawnKind::Player => PERSON,
        PawnKind::Npc => NPC_BASE * (1.0 + 0.35 * f32::from(size - 1)),
    }
}

impl<B: Beam> Painter<'_, B> {
    /// A bright point; projected, unclipped by the pane edges.
    fn dot(&mut self, at: Pt, energy: f32) {
        if let Some(ndc) = self.proj.project(at) {
            self.beam.point_deep(ndc, energy, self.hidden);
        }
    }

    /// The armed route as dashes along the ground. It shows through walls,
    /// dotted, so a destination behind one is still found.
    pub(super) fn route(&mut self, route: &[WorldTile]) {
        self.dotted(|painter| painter.route_dashes(route));
    }

    fn route_dashes(&mut self, route: &[WorldTile]) {
        let base = self.input.base;
        for pair in route.windows(2) {
            let from = tile_centre(base, pair[0].x, pair[0].z);
            let to = tile_centre(base, pair[1].x, pair[1].z);
            let step = (to.0 - from.0).hypot(to.1 - from.1);
            if step > LONGEST_STEP * TILE || !self.within(from.0, from.1, MESH_RADIUS) {
                continue;
            }
            let end = (
                from.0 + (to.0 - from.0) * DASH,
                from.1 + (to.1 - from.1) * DASH,
            );
            self.drape(from, end, ROUTE);
        }
    }

    pub(super) fn shots(&mut self) {
        let input = self.input;
        for shot in &input.shots {
            self.shot(shot);
        }
    }

    fn shot(&mut self, shot: &Shot) {
        let at = |t: f32| {
            let (x, z) = (
                shot.from.0 + (shot.to.0 - shot.from.0) * t,
                shot.from.1 + (shot.to.1 - shot.from.1) * t,
            );
            self.on_ground(x, z).up(SHOT_HEIGHT)
        };
        let (tail, head) = (at((shot.progress - STREAK).max(0.0)), at(shot.progress));
        self.line(tail, head, SHOT);
    }

    pub(super) fn items(&mut self) {
        let input = self.input;
        for (k, &(x, z)) in input.items.iter().enumerate() {
            if self.within(x, z, MESH_RADIUS) {
                let foot = self.on_ground(x, z);
                self.diamond(foot, ITEM_RADIUS, ITEM);
                if let Some(&target) = input.book.items.get(k) {
                    self.scratch.picks.push_diamond(target, foot, ITEM_RADIUS);
                }
            }
        }
    }

    /// A flat diamond centred on `at`.
    fn diamond(&mut self, at: Pt, radius: f32, energy: f32) {
        let corners = [
            Pt::new(at.x + radius, at.y, at.z),
            Pt::new(at.x, at.y, at.z + radius),
            Pt::new(at.x - radius, at.y, at.z),
            Pt::new(at.x, at.y, at.z - radius),
        ];
        for k in 0..4 {
            self.line(corners[k], corners[(k + 1) % 4], energy);
        }
    }

    /// The other actors and, brightest, the local player with its ring. The
    /// local player shows through walls, dotted; a near NPC with a cache model
    /// is drawn from it.
    pub(super) fn pawns(&mut self, frame: &SceneFrame<'_>) {
        let input = self.input;
        let models = self.models;
        for (index, pawn) in input.pawns.iter().enumerate() {
            if !self.within(pawn.x, pawn.z, MESH_RADIUS) {
                continue;
            }
            self.pick_pawn(pawn);
            if let Some(placed) = models.npc(index) {
                if self.wire(placed, PAWN) {
                    continue;
                }
            }
            self.pawn(pawn, PAWN);
        }
        let local = Pawn {
            kind: PawnKind::Player,
            index: 0,
            npc_type: None,
            x: frame.focus.x,
            z: frame.focus.z,
            yaw: input.here_yaw,
            size: 1,
        };
        self.dotted(|painter| {
            painter.pawn(&local, LOCAL);
            painter.ring(painter.on_ground(local.x, local.z));
        });
    }

    /// Record the box an actor can be pointed at by.
    fn pick_pawn(&mut self, pawn: &Pawn) {
        let target = match pawn.kind {
            PawnKind::Npc => OpRef::Npc {
                index: pawn.index as i32,
                type_id: pawn.npc_type.map(|id| id as i32),
            },
            PawnKind::Player => OpRef::Player {
                index: pawn.index as i32,
            },
        };
        let reach = PICK_HALF * f32::from(pawn.size);
        let foot = self.on_ground(pawn.x, pawn.z);
        let height = body_height(pawn.kind, pawn.size);
        self.scratch
            .picks
            .push_box(target, foot, (reach, reach), height);
    }

    /// Record the boxes of the locs that offer a menu action.
    pub(super) fn pick_locs(&mut self) {
        let input = self.input;
        for loc in &input.book.locs {
            let (cx, cz) = (loc.x + loc.width * 0.5, loc.z + loc.length * 0.5);
            if !self.within(cx, cz, MESH_RADIUS) {
                continue;
            }
            let foot = self.on_ground(cx, cz);
            self.scratch.picks.push_box(
                loc.target,
                foot,
                (loc.width * 0.5, loc.length * 0.5),
                loc.height,
            );
        }
    }

    /// A stem with a head diamond and a heading tick; players have arms.
    fn pawn(&mut self, pawn: &Pawn, energy: f32) {
        let foot = self.on_ground(pawn.x, pawn.z);
        let height = body_height(pawn.kind, pawn.size);
        if self.dots_tall(foot, height) < MIN_DOTS {
            self.dot(foot.up(height * 0.5), energy);
            return;
        }
        let head = foot.up(height);
        self.line(foot, head, energy);
        self.diamond(head, HEAD, energy);
        let (dx, dz) = facing(pawn.yaw);
        let tip = self.on_ground(pawn.x + dx * TICK, pawn.z + dz * TICK);
        self.line(foot, tip, energy);
        if pawn.kind == PawnKind::Player {
            let shoulder = foot.up(height * 0.7);
            let (px, pz) = (-dz * ARMS, dx * ARMS);
            let (left, right) = (
                Pt::new(shoulder.x + px, shoulder.y, shoulder.z + pz),
                Pt::new(shoulder.x - px, shoulder.y, shoulder.z - pz),
            );
            self.line(left, right, energy);
        }
    }

    fn ring_point(&self, at: Pt, k: usize) -> Pt {
        let angle = k as f32 * std::f32::consts::TAU / RING_SIDES as f32;
        self.on_ground(at.x + RING * angle.cos(), at.z + RING * angle.sin())
    }

    fn ring(&mut self, at: Pt) {
        let mut last = self.ring_point(at, 0);
        for k in 1..=RING_SIDES {
            let next = self.ring_point(at, k);
            self.line(last, next, LOCAL);
            last = next;
        }
    }
}
