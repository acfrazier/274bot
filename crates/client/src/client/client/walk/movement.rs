use super::super::*;
use crate::client::outbound_377;

#[derive(Clone, Copy)]
pub(super) struct TryMoveTarget {
    pub(super) src_x: i32,
    pub(super) src_z: i32,
    pub(super) dx: i32,
    pub(super) dz: i32,
    pub(super) try_nearest: bool,
    pub(super) loc_width: i32,
    pub(super) loc_length: i32,
    pub(super) loc_angle: i32,
    pub(super) loc_shape: i32,
    pub(super) forceapproach: i32,
}

pub(super) struct TryMoveRoute {
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) arrived: bool,
    pub(super) nearest: bool,
}

pub(super) struct MoveWaypoints<'a> {
    pub(super) route_x: &'a [i32],
    pub(super) route_z: &'a [i32],
    pub(super) start: usize,
    pub(super) turns: usize,
    pub(super) start_x: i32,
    pub(super) start_z: i32,
}

impl Client {
    pub(super) fn try_move_route(
        &mut self,
        target: &TryMoveTarget,
        scratch: &mut scene_residency::TryMoveScratch,
    ) -> Option<TryMoveRoute> {
        let collision_map = &self.collision[self.minusedlevel as usize];
        let route = RouteSearch::new(target, scratch, collision_map).run();
        self.try_move_nearest = 0;
        if !route.arrived {
            return None;
        }
        self.try_move_nearest = i32::from(route.nearest);
        self.try_move_path = Self::try_move_tiles(
            &scratch.dir_map,
            route.x,
            route.z,
            target.src_x,
            target.src_z,
        );
        Some(route)
    }

    pub(super) fn move_waypoints<'a>(
        scratch: &'a mut scene_residency::TryMoveScratch,
        route: &TryMoveRoute,
        target: &TryMoveTarget,
    ) -> MoveWaypoints<'a> {
        let (start, turns, start_x, start_z) = {
            let mut builder = WaypointBuilder::new(scratch, route, target);
            builder.build();
            (
                builder.start,
                builder.turns,
                builder.start_x,
                builder.start_z,
            )
        };
        MoveWaypoints {
            route_x: &scratch.route_x,
            route_z: &scratch.route_z,
            start,
            turns,
            start_x,
            start_z,
        }
    }

    pub(super) fn write_move_trace(&mut self, waypoints: &MoveWaypoints<'_>, move_type: i32) {
        let Some(trace) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|trace| trace.active() && trace.routing)
        else {
            return;
        };
        trace.pending_write = true;
        trace.event(
            "movement",
            &[
                ("type", move_type as i64),
                (
                    "opcode",
                    self.revision.map_client_prot(ClientProt::MOVE_GAMECLICK).id as i64,
                ),
                ("length", (waypoints.turns + waypoints.turns + 3) as i64),
                ("run", (self.shell.key_held[5] == 1) as i64),
                (
                    "abs_x",
                    ((waypoints.start_x + self.map_build_base_x) as u16) as i64,
                ),
                (
                    "abs_z",
                    ((waypoints.start_z + self.map_build_base_z) as u16) as i64,
                ),
                ("turns", waypoints.turns as i64),
            ],
        );
        for index in 1..waypoints.turns {
            trace.event(
                "movement_delta",
                &[
                    ("index", index as i64),
                    (
                        "dx",
                        ((waypoints.route_x[waypoints.start - index] - waypoints.start_x) as i8)
                            as i64,
                    ),
                    (
                        "dz",
                        ((waypoints.route_z[waypoints.start - index] - waypoints.start_z) as i8)
                            as i64,
                    ),
                ],
            );
        }
    }

    pub(super) fn write_move_packet(
        &mut self,
        waypoints: &MoveWaypoints<'_>,
        move_type: i32,
    ) -> bool {
        if self.revision.spec().uses_legacy_wire {
            self.write_move_packet_legacy(waypoints, move_type);
        } else {
            self.write_move_packet_377(waypoints, move_type);
        }
        true
    }

    fn write_move_packet_377(&mut self, waypoints: &MoveWaypoints<'_>, move_type: i32) {
        outbound_377::movement_377(
            &mut self.out,
            move_type,
            waypoints.start_x + self.map_build_base_x,
            waypoints.start_z + self.map_build_base_z,
            self.shell.key_held[5] == 1,
            (1..waypoints.turns).map(|index| {
                (
                    waypoints.route_x[waypoints.start - index] - waypoints.start_x,
                    waypoints.route_z[waypoints.start - index] - waypoints.start_z,
                )
            }),
        );
        self.set_minimap_flag(waypoints);
    }

    fn write_move_packet_legacy(&mut self, waypoints: &MoveWaypoints<'_>, move_type: i32) {
        let opcode = match move_type {
            0 => Some(ClientProt::MOVE_GAMECLICK),
            1 => Some(ClientProt::MOVE_MINIMAPCLICK),
            2 => Some(ClientProt::MOVE_OPCLICK),
            _ => None,
        };
        if let Some(opcode) = opcode {
            self.out.p1_enc(self.client_opcode(opcode));
            let extra = if move_type == 1 { 14 } else { 0 };
            self.out
                .p1((waypoints.turns + waypoints.turns + 3 + extra) as i32);
        }
        self.out.p1((self.shell.key_held[5] == 1) as i32);
        self.out.p2(waypoints.start_x + self.map_build_base_x);
        self.out.p2(waypoints.start_z + self.map_build_base_z);
        self.set_minimap_flag(waypoints);
        for index in 1..waypoints.turns {
            self.out
                .p1(waypoints.route_x[waypoints.start - index] - waypoints.start_x);
            self.out
                .p1(waypoints.route_z[waypoints.start - index] - waypoints.start_z);
        }
        self.out.finish_packet();
    }

    fn set_minimap_flag(&mut self, waypoints: &MoveWaypoints<'_>) {
        self.minimap_flag_x = waypoints.route_x[0];
        self.minimap_flag_z = waypoints.route_z[0];
    }
}

struct RouteSearch<'a> {
    target: &'a TryMoveTarget,
    scratch: &'a mut scene_residency::TryMoveScratch,
    collision_map: &'a CollisionMap,
    x: i32,
    z: i32,
    length: usize,
    steps: usize,
    arrived: bool,
}

impl<'a> RouteSearch<'a> {
    fn new(
        target: &'a TryMoveTarget,
        scratch: &'a mut scene_residency::TryMoveScratch,
        collision_map: &'a CollisionMap,
    ) -> Self {
        // Only `dir_map` marks visited tiles (`0` = unvisited); `dist_map` is
        // only read after checking `dir_map[index] != 0`, so skipping its
        // 43 KiB fill cuts initialization in half while keeping the inner
        // BFS loop to a single zero-check.
        scratch.dir_map.fill(0);
        let source = Client::collision_index(target.src_x, target.src_z);
        scratch.dir_map[source] = 99;
        scratch.dist_map[source] = 0;
        scratch.route_x[0] = target.src_x;
        scratch.route_z[0] = target.src_z;
        Self {
            target,
            scratch,
            collision_map,
            x: target.src_x,
            z: target.src_z,
            length: 0,
            steps: 1,
            arrived: false,
        }
    }

    fn run(mut self) -> TryMoveRoute {
        while self.length != self.steps {
            self.x = self.scratch.route_x[self.length];
            self.z = self.scratch.route_z[self.length];
            self.length = (self.length + 1) % self.scratch.route_x.len();
            if self.at_destination() || self.at_location() {
                self.arrived = true;
                break;
            }
            self.add_neighbors();
        }
        if !self.arrived {
            return self.nearest();
        }
        TryMoveRoute {
            x: self.x,
            z: self.z,
            arrived: true,
            nearest: false,
        }
    }

    fn at_destination(&self) -> bool {
        self.x == self.target.dx && self.z == self.target.dz
    }

    fn at_location(&self) -> bool {
        self.at_wall() || self.at_decoration() || self.at_loc()
    }

    fn at_wall(&self) -> bool {
        self.target.loc_shape != LocShape::WALL_STRAIGHT
            && (self.target.loc_shape < LocShape::WALLDECOR_STRAIGHT_OFFSET
                || self.target.loc_shape == LocShape::CENTREPIECE_STRAIGHT)
            && self.collision_map.test_wall(
                self.x,
                self.z,
                self.target.dx,
                self.target.dz,
                self.target.loc_shape - 1,
                self.target.loc_angle,
            )
    }

    fn at_decoration(&self) -> bool {
        self.target.loc_shape != LocShape::WALL_STRAIGHT
            && self.target.loc_shape < LocShape::CENTREPIECE_STRAIGHT
            && self.collision_map.test_w_decor(
                self.x,
                self.z,
                self.target.dx,
                self.target.dz,
                self.target.loc_shape - 1,
                self.target.loc_angle,
            )
    }

    fn at_loc(&self) -> bool {
        self.target.loc_width != 0
            && self.target.loc_length != 0
            && self.collision_map.test_loc(
                self.x,
                self.z,
                LocTarget {
                    x: self.target.dx,
                    z: self.target.dz,
                    size_x: self.target.loc_width,
                    size_z: self.target.loc_length,
                    forceapproach: self.target.forceapproach,
                },
            )
    }

    fn add_neighbors(&mut self) {
        for neighbor in [
            (self.x - 1, self.z, 2, CollisionFlag::PL_WALK_E),
            (self.x + 1, self.z, 8, CollisionFlag::PL_WALK_W),
            (self.x, self.z - 1, 1, CollisionFlag::PL_WALK_N),
            (self.x, self.z + 1, 4, CollisionFlag::PL_WALK_S),
        ] {
            self.add_cardinal(neighbor);
        }
        for neighbor in [
            (self.x - 1, self.z - 1, 3, CollisionFlag::PL_WALK_NE),
            (self.x + 1, self.z - 1, 9, CollisionFlag::PL_WALK_NW),
            (self.x - 1, self.z + 1, 6, CollisionFlag::PL_WALK_SE),
            (self.x + 1, self.z + 1, 12, CollisionFlag::PL_WALK_SW),
        ] {
            self.add_diagonal(neighbor);
        }
    }

    fn add_cardinal(&mut self, neighbor: (i32, i32, i32, i32)) {
        let (x, z, direction, flag) = neighbor;
        let (flag_x, flag_z, allowed) = match direction {
            2 => (self.x - 1, self.z, self.x > 0),
            8 => (self.x + 1, self.z, self.x < BuildArea::SIZE - 1),
            1 => (self.x, self.z - 1, self.z > 0),
            4 => (self.x, self.z + 1, self.z < BuildArea::SIZE - 1),
            _ => return,
        };
        if !allowed {
            return;
        }
        let index = Client::collision_index(x, z);
        let cost = self.scratch.dist_map[Client::collision_index(self.x, self.z)] + 1;
        if self.scratch.dir_map[index] == 0
            && (self.collision_map.flags[flag_x as usize][flag_z as usize] & flag)
                == CollisionFlag::_OPEN
        {
            self.enqueue(x, z, direction, cost);
        }
    }

    fn add_diagonal(&mut self, neighbor: (i32, i32, i32, i32)) {
        let (x, z, direction, diagonal_flag) = neighbor;
        let (allowed, horizontal_x, vertical_z, horizontal_flag, vertical_flag) = match direction {
            3 => (
                self.x > 0 && self.z > 0,
                self.x - 1,
                self.z - 1,
                CollisionFlag::PL_WALK_E,
                CollisionFlag::PL_WALK_N,
            ),
            9 => (
                self.x < BuildArea::SIZE - 1 && self.z > 0,
                self.x + 1,
                self.z - 1,
                CollisionFlag::PL_WALK_W,
                CollisionFlag::PL_WALK_N,
            ),
            6 => (
                self.x > 0 && self.z < BuildArea::SIZE - 1,
                self.x - 1,
                self.z + 1,
                CollisionFlag::PL_WALK_E,
                CollisionFlag::PL_WALK_S,
            ),
            12 => (
                self.x < BuildArea::SIZE - 1 && self.z < BuildArea::SIZE - 1,
                self.x + 1,
                self.z + 1,
                CollisionFlag::PL_WALK_W,
                CollisionFlag::PL_WALK_S,
            ),
            _ => return,
        };
        if !allowed {
            return;
        }
        let cost = self.scratch.dist_map[Client::collision_index(self.x, self.z)] + 1;
        if self.scratch.dir_map[Client::collision_index(x, z)] == 0
            && (self.collision_map.flags[x as usize][z as usize] & diagonal_flag) == 0
            && (self.collision_map.flags[horizontal_x as usize][self.z as usize] & horizontal_flag)
                == CollisionFlag::_OPEN
            && (self.collision_map.flags[self.x as usize][vertical_z as usize] & vertical_flag)
                == CollisionFlag::_OPEN
        {
            self.enqueue(x, z, direction, cost);
        }
    }

    fn enqueue(&mut self, x: i32, z: i32, direction: i32, cost: i32) {
        let index = Client::collision_index(x, z);
        self.scratch.route_x[self.steps] = x;
        self.scratch.route_z[self.steps] = z;
        self.steps = (self.steps + 1) % self.scratch.route_x.len();
        self.scratch.dir_map[index] = direction;
        self.scratch.dist_map[index] = cost;
    }

    fn in_bounds(&self, x: i32, z: i32) -> bool {
        x >= 0 && z >= 0 && x < BuildArea::SIZE && z < BuildArea::SIZE
    }

    fn nearest(self) -> TryMoveRoute {
        if !self.target.try_nearest {
            return TryMoveRoute {
                x: self.x,
                z: self.z,
                arrived: false,
                nearest: false,
            };
        }
        let mut minimum = 100;
        let mut nearest = (self.x, self.z);
        for padding in 1..2 {
            self.find_nearest_at_padding(padding, &mut minimum, &mut nearest);
            if minimum < 100 {
                break;
            }
        }
        TryMoveRoute {
            x: nearest.0,
            z: nearest.1,
            arrived: minimum < 100,
            nearest: minimum < 100,
        }
    }

    fn find_nearest_at_padding(&self, padding: i32, minimum: &mut i32, nearest: &mut (i32, i32)) {
        for px in (self.target.dx - padding)..=(self.target.dx + padding) {
            for pz in (self.target.dz - padding)..=(self.target.dz + padding) {
                if !self.in_bounds(px, pz) {
                    continue;
                }
                let index = Client::collision_index(px, pz);
                if self.scratch.dir_map[index] == 0 {
                    continue;
                }
                let distance = self.scratch.dist_map[index];
                if distance < *minimum {
                    *minimum = distance;
                    *nearest = (px, pz);
                }
            }
        }
    }
}

struct WaypointBuilder<'a> {
    scratch: &'a mut scene_residency::TryMoveScratch,
    target: &'a TryMoveTarget,
    x: i32,
    z: i32,
    length: usize,
    direction: i32,
    next: i32,
    start: usize,
    turns: usize,
    start_x: i32,
    start_z: i32,
}

impl<'a> WaypointBuilder<'a> {
    fn new(
        scratch: &'a mut scene_residency::TryMoveScratch,
        route: &TryMoveRoute,
        target: &'a TryMoveTarget,
    ) -> Self {
        let direction = scratch.dir_map[Client::collision_index(route.x, route.z)];
        Self {
            scratch,
            target,
            x: route.x,
            z: route.z,
            length: 1,
            direction,
            next: direction,
            start: 0,
            turns: 0,
            start_x: 0,
            start_z: 0,
        }
    }

    fn build(&mut self) {
        self.scratch.route_x[0] = self.x;
        self.scratch.route_z[0] = self.z;
        while self.x != self.target.src_x || self.z != self.target.src_z {
            self.record_turn();
            self.advance();
            self.next = self.scratch.dir_map[Client::collision_index(self.x, self.z)];
        }
        self.turns = self.length.min(25);
        self.start = self.length - 1;
        self.start_x = self.scratch.route_x[self.start];
        self.start_z = self.scratch.route_z[self.start];
    }

    fn record_turn(&mut self) {
        if self.next != self.direction {
            self.direction = self.next;
            self.scratch.route_x[self.length] = self.x;
            self.scratch.route_z[self.length] = self.z;
            self.length += 1;
        }
    }

    fn advance(&mut self) {
        if self.next & DirectionFlag::EAST != 0 {
            self.x += 1;
        } else if self.next & DirectionFlag::WEST != 0 {
            self.x -= 1;
        }
        if self.next & DirectionFlag::NORTH != 0 {
            self.z += 1;
        } else if self.next & DirectionFlag::SOUTH != 0 {
            self.z -= 1;
        }
    }
}
