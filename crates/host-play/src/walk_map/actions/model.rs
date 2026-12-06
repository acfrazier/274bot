use super::*;

#[derive(Debug, Clone, Copy)]
pub struct Layers {
    pub terrain: bool,
    pub banks: bool,
    pub transports: bool,
    pub teleports: bool,
    pub labels: bool,
    pub other_pois: bool,
    pub doors: bool,
    pub dots: bool,
    pub collision: bool,
    pub reach: bool,
}
impl Default for Layers {
    fn default() -> Self {
        Self {
            terrain: true,
            banks: true,
            transports: true,
            teleports: true,
            labels: true,
            other_pois: false,
            doors: false,
            dots: false,
            collision: false,
            reach: false,
        }
    }
}
/// One map click or search. `requested` is the exact tile; `target` is the
/// optional radius-16 walk snap. Walk needs `target`. Debug Teleport uses
/// `requested`, including blocked ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub requested: Tile,
    pub target: Option<Tile>,
    pub poi: Option<usize>,
    context: Option<MapContext>,
}
/// One operator view, independent of routing policy and independent of bots.
pub struct MapModel {
    pub center: [f64; 2],
    pub scale: f64,
    pub plane: u8,
    pub layers: Layers,
    context: Option<MapContext>,
    pending: Option<Selection>,
}
impl Default for MapModel {
    fn default() -> Self {
        Self {
            center: [3222.5, 3218.5],
            scale: 4.0,
            plane: 0,
            layers: Layers::default(),
            context: None,
            pending: None,
        }
    }
}
impl MapModel {
    pub fn bind(&mut self, context: MapContext) -> bool {
        if self.context.is_some_and(|c| c.dest_eq(&context)) {
            self.context = Some(context);
            return false;
        }
        self.context = Some(context);
        self.clear_selection();
        true
    }
    pub fn context(&self) -> Option<MapContext> {
        self.context
    }
    pub fn pending(&self) -> Option<&Selection> {
        self.pending.as_ref()
    }
    pub fn clear_selection(&mut self) {
        self.pending = None;
    }
    pub fn close(&mut self) {
        self.pending = None;
        self.context = None;
    }
    pub fn set_plane(&mut self, plane: u8) -> bool {
        if plane >= 4 || self.plane == plane {
            return false;
        }
        self.plane = plane;
        self.clear_selection();
        true
    }
    pub fn recenter(&mut self, observed: Option<Tile>) {
        self.clear_selection();
        let t = observed
            .filter(|t| (0..4).contains(&t.level))
            .unwrap_or(Tile {
                x: 3222,
                z: 3218,
                level: 0,
            });
        self.center = [f64::from(t.x) + 0.5, f64::from(t.z) + 0.5];
        self.plane = t.level as u8;
    }
    pub fn select_tile(&mut self, world: &NavWorld, requested: Tile) -> Option<Tile> {
        let target = u8::try_from(requested.level)
            .ok()
            .and_then(|plane| snap_requested(world, requested, plane))
            .map(|t| tile(t.into()));
        if (0..4).contains(&requested.level) {
            self.plane = requested.level as u8;
        }
        self.pending = Some(Selection {
            requested,
            target,
            poi: None,
            context: self.context,
        });
        target
    }
    pub fn parse_coordinates(input: &str) -> Result<Tile, ActionError> {
        let mut parts = input
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty());
        let t = Tile {
            x: next_coordinate(&mut parts)?,
            z: next_coordinate(&mut parts)?,
            level: next_coordinate(&mut parts)?,
        };
        if parts.next().is_some() || !(0..4).contains(&t.level) {
            return Err(ActionError::InvalidCoordinates);
        }
        Ok(t)
    }
    pub fn select_poi(&mut self, catalogue: &Catalogue, index: usize) -> Result<(), ActionError> {
        if self
            .context
            .is_none_or(|c| c.nav != catalogue.nav_pack_id() || c.overlay != Some(catalogue.key()))
        {
            self.clear_selection();
            return Err(ActionError::Stale);
        }
        let entry = catalogue.entry(index).ok_or(ActionError::NoSelection)?;
        let requested = entry.anchor();
        self.plane = requested.level as u8;
        self.center = [f64::from(requested.x) + 0.5, f64::from(requested.z) + 0.5];
        // Never radius-snap a label/annotation: it remains a view jump unless
        // the actual anchor (or the physical entity's separate stand) is valid.
        self.pending = Some(Selection {
            requested,
            target: entry.walk_target(),
            poi: Some(index),
            context: self.context,
        });
        Ok(())
    }
    /// Walk destination is the snapped target. Teleport destination is the
    /// requested tile. Does not consume the selection. Destination identity is
    /// nav/overlay/generation. Walk/Teleport use the bot focused at confirm.
    pub fn availability(
        &self,
        kind: ActionKind,
        current: &MapContext,
        origin: Option<Tile>,
    ) -> Result<Tile, ActionError> {
        let pending = self.pending.as_ref().ok_or(ActionError::NoSelection)?;
        if !pending.context.is_some_and(|c| c.dest_eq(current)) {
            return Err(ActionError::Stale);
        }
        let destination = match kind {
            ActionKind::Walk => pending.target.ok_or(ActionError::Blocked)?,
            ActionKind::Teleport => {
                let t = pending.requested;
                if !(0..4).contains(&t.level) || t.x < 0 || t.z < 0 {
                    return Err(ActionError::InvalidCoordinates);
                }
                t
            }
        };
        let origin = origin.ok_or(ActionError::NoOrigin)?;
        if !(0..4).contains(&origin.level) {
            return Err(ActionError::InvalidCoordinates);
        }
        current.focus.ok_or(ActionError::NoFocus)?;
        Ok(destination)
    }
    /// Consume even a refused confirmation; no login/focus change can execute a
    /// latent click. MapCommand is deliberately not Clone/Copy.
    /// Walk uses the snapped target (Blocked on a miss). Teleport uses the
    /// requested tile, including blocked ground.
    pub fn confirm(
        &mut self,
        kind: ActionKind,
        current: &MapContext,
        origin: Option<Tile>,
        options: FindOptions,
    ) -> Result<MapCommand, ActionError> {
        let result = self.availability(kind, current, origin);
        self.pending = None;
        let destination = result?;
        Ok(MapCommand {
            kind,
            context: *current,
            origin: origin.ok_or(ActionError::NoOrigin)?,
            destination,
            options,
            danger_override: false,
            slot: String::new(),
        })
    }

    /// Consume the pending Walk destination once. Each bot then gets its own
    /// command from the returned plan. Origin is per-bot, not part of dest.
    pub fn confirm_walk_plan(
        &mut self,
        current: &MapContext,
        options: FindOptions,
    ) -> Result<MapWalkPlan, ActionError> {
        let pending = self.pending.take().ok_or(ActionError::NoSelection)?;
        if !pending.context.is_some_and(|c| c.dest_eq(current)) {
            return Err(ActionError::Stale);
        }
        let destination = pending.target.ok_or(ActionError::Blocked)?;
        Ok(MapWalkPlan {
            dest: MapContext {
                focus: None,
                nav: current.nav,
                overlay: current.overlay,
                generation: current.generation,
            },
            destination,
            options,
            danger_override: false,
        })
    }
}

/// The standable tile nearest `requested` on `plane`: the snap of a selection.
fn snap_requested(world: &NavWorld, requested: Tile, plane: u8) -> Option<GameTile> {
    snap_walkable(
        GameTile {
            x: requested.x,
            z: requested.z,
            plane,
        },
        |t| {
            let t = t.into();
            safe_standable(world, t) && world.collision.walkable(t)
        },
    )
}

/// The next whitespace- or comma-separated integer of a coordinate entry.
fn next_coordinate<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<i32, ActionError> {
    parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or(ActionError::InvalidCoordinates)
}
