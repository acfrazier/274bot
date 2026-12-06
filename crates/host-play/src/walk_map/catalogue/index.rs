use super::*;
use nav_planner::transport::EdgeRef;

/// The client and service record rows a placement run reads from.
struct RecordSlices<'a> {
    clients: &'a [PoiRecord],
    services: &'a [PoiRecord],
}

impl<'a> RecordSlices<'a> {
    /// `(is_service, index)` for every record, client rows first.
    fn rows(&self) -> Vec<(bool, u16)> {
        (0..self.clients.len())
            .map(|i| (false, i as u16))
            .chain((0..self.services.len()).map(|i| (true, i as u16)))
            .collect()
    }

    fn get(&self, (service, i): (bool, u16)) -> &'a PoiRecord {
        if service {
            &self.services[i as usize]
        } else {
            &self.clients[i as usize]
        }
    }

    /// The origin of the placement run that starts at `rows[start]`, and the
    /// index just past the run.
    fn placement_run(
        &self,
        rows: &[(bool, u16)],
        start: usize,
    ) -> Result<(Origin, usize), MapError> {
        let first = self.get(rows[start]);
        let mut client = None;
        let mut service = None;
        let mut end = start;
        while end < rows.len() && placement(self.get(rows[end])) == placement(first) {
            let other = self.get(rows[end]);
            if first.footprint != other.footprint || first.key.source != other.key.source {
                return Err(MapError::Invalid("conflicting placement provenance"));
            }
            let (is_service, index) = rows[end];
            let slot = if is_service {
                &mut service
            } else {
                &mut client
            };
            if slot.replace(index).is_some() {
                return Err(MapError::Duplicate("normalized placement"));
            }
            end += 1;
        }
        Ok((Origin::Records { client, service }, end))
    }
}

impl Catalogue {
    /// Collect the place labels once per build. The normalized search text
    /// is the shown name in lower case, so the sort compares it directly.
    pub(super) fn index_towns(&mut self) {
        let mut towns: Vec<u32> = (0..self.entries.len())
            .filter(|&index| self.is_label(index))
            .map(|index| index as u32)
            .collect();
        towns.sort_unstable_by(|&a, &b| {
            self.entries[a as usize]
                .search
                .cmp(&self.entries[b as usize].search)
                .then(a.cmp(&b))
        });
        self.towns = towns;
    }

    fn is_label(&self, index: usize) -> bool {
        self.entry(index)
            .is_some_and(|entry| matches!(entry.kind(), PoiKind::Label { .. }))
    }

    pub(super) fn index_records(&mut self) -> Result<(), MapError> {
        let indexed = self.record_entries()?;
        self.entries.extend(indexed);
        Ok(())
    }

    /// The entries of every placement run, client and service records alike,
    /// in placement order.
    fn record_entries(&self) -> Result<Vec<Indexed>, MapError> {
        // At most 8192 small references, never all world LOC placements.
        let clients = self
            .client
            .as_ref()
            .map_or(&[][..], |p| p.records.as_slice());
        let services = self
            .services
            .as_ref()
            .map_or(&[][..], |p| p.records.as_slice());
        let records = RecordSlices { clients, services };
        let mut rows = records.rows();
        rows.sort_unstable_by_key(|&i| placement(records.get(i)));
        let mut entries = Vec::new();
        let mut i = 0;
        while i < rows.len() {
            let (origin, end) = records.placement_run(&rows, i)?;
            let first = records.get(rows[i]);
            let target = self.placement_stand(first, origin)?;
            entries.push(Indexed {
                origin,
                name: NameRef::Source,
                target,
                search: self.record_search(origin),
            });
            i = end;
        }
        Ok(entries)
    }

    /// The walkable stand of a placement run: the supplied walk target of a
    /// scenery object, its nearest adjacent stand, or the anchor tile.
    fn placement_stand(&self, first: &PoiRecord, origin: Origin) -> Result<Option<Tile>, MapError> {
        if !matches!(first.key.entity, EntityKind::Loc | EntityKind::Npc) {
            let anchor = anchor_tile(first);
            return Ok(safe_standable(&self.world, world_tile(anchor)).then_some(anchor));
        }
        let supplied = self
            .records(origin)
            .into_iter()
            .flatten()
            .find_map(|r| r.walk_target);
        match supplied {
            Some(t) if safe_standable(&self.world, t.tile.into()) => Ok(Some(tile(t.tile.into()))),
            Some(_) => Err(MapError::Invalid("unwalkable POI stand")),
            None => Ok(adjacent_stand(&self.world, first)),
        }
    }

    /// The normalized search text of a placement run: its record names in order.
    fn record_search(&self, origin: Origin) -> Box<str> {
        let mut search = String::new();
        for r in self.records(origin).into_iter().flatten() {
            normalize_into(&mut search, r.name.as_str());
        }
        search.into_boxed_str()
    }

    pub(super) fn index_edges(&mut self, teleport: bool) -> Result<(), MapError> {
        let source_len = edge_source_len(&self.world, teleport);
        let begin = self.edges.len();
        let world = &self.world;
        self.edges.extend(
            (0..source_len)
                .filter(|&i| is_transport(world, teleport, i))
                .map(|i| i as u32),
        );
        self.edges[begin..].sort_unstable_by_key(|&i| {
            edge_key(
                edge_at(&self.world, teleport, i as usize).expect("edge index in range"),
                teleport,
            )
        });
        let mut at = begin;
        while at < self.edges.len() {
            at = self.push_edge_run(at, teleport)?;
        }
        Ok(())
    }

    /// Index the run of transport edges with one key that starts at
    /// `self.edges[at]`, and return the index just past the run.
    fn push_edge_run(&mut self, at: usize, teleport: bool) -> Result<usize, MapError> {
        let edge =
            edge_at(&self.world, teleport, self.edges[at] as usize).expect("edge index in range");
        let mut end = at + 1;
        while end < self.edges.len()
            && edge_key(
                edge_at(&self.world, teleport, self.edges[end] as usize)
                    .expect("edge index in range"),
                teleport,
            ) == edge_key(edge, teleport)
        {
            end += 1;
        }
        if self.entries.len() == MAX_ENTRIES {
            return Err(MapError::Limit("merged POI count"));
        }
        let anchor = if teleport { edge.to() } else { edge.at() };
        let label = transport_name(edge.kind());
        // Cache/service names are matched by actual definition+placement,
        // not a town-radius join. Unknown nav labels remain honest kinds/IDs.
        let matched = self.placed_entry(i64::from(edge.loc_id()), anchor);
        let name = matched
            .and_then(|i| self.entry(i))
            .map_or(label, |e| e.name());
        let search = edge_search_text(name, label, edge.loc_id(), anchor);
        self.entries.push(Indexed {
            name: matched.map_or(NameRef::Source, |i| NameRef::Entry(i as u32)),
            origin: Origin::Edges {
                start: at as u32,
                count: (end - at) as u32,
                teleport,
            },
            target: safe_standable(&self.world, anchor).then_some(tile(anchor)),
            search,
        });
        Ok(end)
    }

    /// The first entry whose records place object `loc_id` on `anchor`.
    fn placed_entry(&self, loc_id: i64, anchor: WorldTile) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| self.origin_places(e.origin, loc_id, anchor))
    }

    /// Whether the records of `origin` place object `loc_id` on `anchor`.
    fn origin_places(&self, origin: Origin, loc_id: i64, anchor: WorldTile) -> bool {
        self.records(origin).into_iter().flatten().any(|r| {
            r.key.id as i64 == loc_id
                && r.key.x == anchor.x
                && r.key.z == anchor.z
                && i32::from(r.effective_plane) == anchor.level
        })
    }
}

/// The normalized search text of a transport: its entry name, label, object and tile.
fn edge_search_text(
    name: &str,
    label: &str,
    loc_id: impl std::fmt::Display,
    anchor: WorldTile,
) -> Box<str> {
    normalize(&format!(
        "{name} {label} {loc_id} {} {} {}",
        anchor.x, anchor.z, anchor.level
    ))
    .into_boxed_str()
}

/// The transport edge at `index` in the teleport or the walk table of `world`.
fn edge_at(world: &NavWorld, teleport: bool, index: usize) -> Option<EdgeRef<'_>> {
    if teleport {
        world.graph.teleport(index)
    } else {
        world.graph.edge(index)
    }
}

fn edge_source_len(world: &NavWorld, teleport: bool) -> usize {
    if teleport {
        world.graph.teleport_count()
    } else {
        world.graph.edge_count()
    }
}

/// Whether the edge at `index` is a transport the index keeps (not an essence exit).
fn is_transport(world: &NavWorld, teleport: bool, index: usize) -> bool {
    edge_at(world, teleport, index).is_some_and(|edge| edge.kind() != TransportKind::EssenceExit)
}

fn placement(r: &PoiRecord) -> (EntityKind, u32, i32, i32, u8, u8, u8) {
    (
        r.key.entity,
        r.key.id,
        r.key.x,
        r.key.z,
        r.effective_plane,
        r.key.shape,
        r.key.rotation,
    )
}
fn edge_key<'a>(e: impl EdgeFacts<'a>, teleport: bool) -> (i32, i32, i32, u8, i32) {
    let t = if teleport { e.to() } else { e.at() };
    (
        t.level,
        t.x,
        t.z,
        if teleport { 0 } else { e.kind() as u8 },
        if teleport { 0 } else { e.loc_id() },
    )
}
pub(super) fn transport_name(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::Door => "Door",
        TransportKind::Ladder => "Ladder",
        TransportKind::Stairs => "Stairs",
        TransportKind::Boat => "Boat",
        TransportKind::Teleport => "Teleport landing",
        TransportKind::AgilityShortcut => "Agility shortcut",
        TransportKind::Glider => "Gnome glider",
        TransportKind::SpiritTree => "Spirit tree",
        TransportKind::Npc => "NPC transport",
        TransportKind::EssenceExit => "Observed essence exit",
    }
}
