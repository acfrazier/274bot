use super::*;

/// Borrowed view; evidence, bank corroboration and requirements are not copied.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    pub(super) catalogue: &'a Catalogue,
    pub(super) index: usize,
}
impl<'a> Entry<'a> {
    pub fn index(self) -> usize {
        self.index
    }
    pub fn records(self) -> impl Iterator<Item = &'a PoiRecord> {
        self.catalogue
            .records(self.data().origin)
            .into_iter()
            .flatten()
    }
    pub fn name(self) -> &'a str {
        match self.data().name {
            NameRef::Entry(i) => {
                return self
                    .catalogue
                    .entry(i as usize)
                    .expect("NameRef::Entry indexes a live catalogue entry")
                    .name()
            }
            NameRef::Spell(i) => {
                return &self
                    .catalogue
                    .game_data
                    .as_ref()
                    .expect("teleport names require loaded game data")
                    .teleports()[i as usize]
                    .name
            }
            NameRef::Source => {}
        }
        self.records()
            .last()
            .map(|r| r.name.as_str())
            .unwrap_or_else(|| {
                transport_name(
                    self.transports()
                        .next()
                        .expect("Edges origins carry at least one transport")
                        .kind(),
                )
            })
    }
    /// Stored names keep `/` as a world-map line break. Lists and canvas
    /// labels show a space instead; search still splits on `/`.
    pub fn display_name(self) -> DisplayName<'a> {
        DisplayName::new(self.name())
    }
    pub fn kind(self) -> PoiKind {
        self.records().last().map(|r| r.kind).unwrap_or_else(|| {
            if self.meaning() == Meaning::TeleportLanding {
                PoiKind::Teleport
            } else {
                PoiKind::Transport
            }
        })
    }
    pub fn meaning(self) -> Meaning {
        match self.data().origin {
            Origin::Edges { teleport: true, .. } => Meaning::TeleportLanding,
            Origin::Edges { .. } => Meaning::Transport,
            _ => match self
                .records()
                .next()
                .expect("non-Edges origins carry at least one record")
                .key
                .entity
            {
                EntityKind::Label => Meaning::PlaceLabel,
                EntityKind::MapFunction => Meaning::Annotation,
                _ => Meaning::Access,
            },
        }
    }
    pub fn anchor(self) -> Tile {
        self.records().next().map(anchor_tile).unwrap_or_else(|| {
            let edge = self
                .transports()
                .next()
                .expect("Edges origins carry at least one transport");
            tile(if self.meaning() == Meaning::TeleportLanding {
                edge.to()
            } else {
                edge.at()
            })
        })
    }
    pub fn walk_target(self) -> Option<Tile> {
        self.data().target
    }
    pub fn eligibility(self) -> Eligibility {
        self.records()
            .flat_map(|r| r.evidence.as_slice())
            .filter_map(|e| match e {
                CapabilityEvidence::SourceService { eligibility, .. } => Some(*eligibility),
                _ => None,
            })
            .max_by_key(|e| match e {
                Eligibility::Unknown => 0,
                Eligibility::Conditional => 1,
                Eligibility::Restricted => 2,
            })
            .unwrap_or(Eligibility::Unknown)
    }
    /// A cardinal, collision-valid tile is not proof of a permitted interaction
    /// side. A v1 POI does not carry LocType.forceapproach. WalkTo only walks.
    pub fn approach_known(self) -> bool {
        self.records().any(|r| r.walk_target.is_some())
    }
    pub fn provenance(self) -> &'static str {
        match self.data().origin {
            Origin::Records {
                client: Some(_),
                service: Some(_),
            } => "Client cache + navpois",
            Origin::Records {
                client: Some(_), ..
            } => "Client cache",
            Origin::Records { .. } => "navpois",
            Origin::Edges { .. } => "Navigation pack",
        }
    }
    pub fn bank_note(self) -> Option<&'static str> {
        matches!(self.kind(), PoiKind::Bank).then_some(BANK_API_NOTE)
    }
    /// Legacy packed anchors are corroboration only. Compare their raw plane to
    /// the raw source LOC, not its normalized bridge plane. They never add rows.
    pub fn packed_banks(self) -> impl Iterator<Item = &'a nav_planner::pack::BankStand> {
        self.catalogue
            .world
            .banks()
            .iter()
            .filter(move |bank| self.has_bank_record(bank))
    }
    /// Whether one of this entry's bank records stands on `bank`'s tile and access.
    fn has_bank_record(self, bank: &nav_planner::pack::BankStand) -> bool {
        self.records().any(|r| {
            let raw = match r.key.source {
                SourceSpace::ClientVisual { plane, .. }
                | SourceSpace::ServerGame { plane }
                | SourceSpace::Game { plane } => plane,
            };
            matches!(r.kind, PoiKind::Bank)
                && bank.tile.x == r.key.x
                && bank.tile.z == r.key.z
                && bank.tile.level == i32::from(raw)
                && matches!(
                    (&bank.access, r.key.entity),
                    (nav_planner::pack::BankAccess::Booth { .. }, EntityKind::Loc)
                        | (nav_planner::pack::BankAccess::Npc { .. }, EntityKind::Npc)
                )
        })
    }
    pub fn transports(self) -> impl Iterator<Item = EdgeFactsRef<'a>> {
        let (indices, teleport) = match self.data().origin {
            Origin::Edges {
                start,
                count,
                teleport,
            } => (
                &self.catalogue.edges[start as usize..(start + count) as usize],
                teleport,
            ),
            _ => (&[][..], false),
        };
        let graph = &self.catalogue.world.graph;
        indices.iter().filter_map(move |&i| {
            let edge = if teleport {
                graph.teleport(i as usize)
            } else {
                graph.edge(i as usize)
            }?;
            Some(EdgeFactsRef::Compact(edge))
        })
    }
    fn data(self) -> &'a Indexed {
        &self.catalogue.entries[self.index]
    }
}
