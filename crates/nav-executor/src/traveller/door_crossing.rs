//! Request-owned door-crossing observations.

use super::*;

/// Request-owned observations. Walks without a measured Open need no allocation.
#[derive(Default)]
pub struct DoorCrossings(Option<Box<CrossingState>>);

#[derive(Default)]
struct CrossingState {
    progress: Option<DoorCrossingProgress>,
    completed: Option<DoorCrossing>,
}

impl DoorCrossings {
    /// Drain one completed crossing, without synthesizing an unobserved milestone.
    pub fn take(&mut self) -> Option<DoorCrossing> {
        self.0.as_deref_mut()?.completed.take()
    }

    pub(super) fn progress(&mut self) -> Option<&mut DoorCrossingProgress> {
        self.0.as_deref_mut()?.progress.as_mut()
    }

    pub(super) fn complete(&mut self, tile: WorldTile, tick: u32) {
        if let Some(state) = self.0.as_deref_mut() {
            if let Some(row) = state.progress.take().and_then(|p| p.crossed(tile, tick)) {
                state.completed = Some(row);
            }
        }
    }

    pub(super) fn end_hop(&mut self) {
        if let Some(state) = self.0.as_deref_mut() {
            state.progress = None;
        }
    }
}

pub(super) struct DoorCrossingProgress {
    open_sent: u64,
    opened: Option<u64>,
    stepped: Option<u64>,
    name: Option<String>,
}

impl DoorCrossingProgress {
    fn sent(tick: u32, name: Option<&str>) -> Self {
        Self {
            open_sent: u64::from(tick),
            opened: None,
            stepped: None,
            name: name.map(str::to_owned),
        }
    }

    fn note_send(&mut self, tick: u32, name: Option<&str>) {
        self.open_sent = u64::from(tick);
        self.opened = None;
        self.stepped = None;
        if self.name.is_none() {
            self.name = name.map(str::to_owned);
        }
    }

    pub(super) fn observe_open(&mut self, tick: u32, name: Option<&str>) {
        let tick = u64::from(tick);
        if self.opened.is_none() && self.open_sent != tick {
            self.opened = Some(tick);
        }
        if self.name.is_none() {
            self.name = name.map(str::to_owned);
        }
    }

    pub(super) fn step_sent(&mut self, tick: u32) {
        if self.opened.is_some() && self.stepped.is_none() {
            self.stepped = Some(u64::from(tick));
        }
    }

    fn crossed(self, tile: WorldTile, tick: u32) -> Option<DoorCrossing> {
        Some(DoorCrossing {
            tile,
            name: self.name.unwrap_or_default(),
            open_sent: self.open_sent,
            opened: self.opened?,
            stepped: self.stepped?,
            crossed: u64::from(tick),
        })
    }
}

fn door_crossing_enabled(edge: &TransportEdge, options: &TravelOptions<'_>) -> bool {
    options.door_crossings.is_some()
        && edge.kind == TransportKind::Door
        && edge.dir.is_some()
        && !edge.is_slashable_web()
        && !drives_hop_dialogs(edge, options)
        && !has_authored_crossing_metadata(edge, options)
}

pub(super) fn note_door_open_sent(
    edge: &TransportEdge,
    tick: u32,
    name: Option<&str>,
    options: &mut TravelOptions<'_>,
) {
    if !door_crossing_enabled(edge, options) {
        return;
    }
    let Some(tracker) = options.door_crossings.as_deref_mut() else {
        return;
    };
    let progress = &mut tracker.0.get_or_insert_with(Default::default).progress;
    if let Some(progress) = progress.as_mut() {
        progress.note_send(tick, name);
    } else {
        *progress = Some(DoorCrossingProgress::sent(tick, name));
    }
}
