//! Debug formatting for compact routes; split from [`super::compact`].
use super::compact::{
    CompactOperateStep, CompactRoute, CompactRouteCursor, CompactRouteLeg, CompactTransportStep,
};
use super::*;

impl std::fmt::Debug for CompactRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(graph) = self.graph() else {
            return f
                .debug_struct("CompactRoute")
                .field("dest", &self.destination())
                .field("ticks", &self.ticks())
                .field("leg_count", &self.leg_count())
                .finish_non_exhaustive();
        };
        std::fmt::Debug::fmt(&CompactRouteDebug { route: self, graph }, f)
    }
}

pub(crate) struct CompactRouteDebug<'a> {
    route: &'a CompactRoute,
    graph: &'a TransportGraph,
}

impl std::fmt::Debug for CompactRouteDebug<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Route")
            .field(
                "legs",
                &CompactDebugLegs {
                    route: self.route,
                    graph: self.graph,
                },
            )
            .field("dest", &self.route.destination())
            .field("ticks", &self.route.ticks())
            .finish()
    }
}

pub(crate) struct CompactDebugLegs<'a> {
    route: &'a CompactRoute,
    graph: &'a TransportGraph,
}

impl std::fmt::Debug for CompactDebugLegs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(CompactDebugIter {
                cursor: self.route.cursor(self.graph),
            })
            .finish()
    }
}

pub(crate) struct CompactDebugIter<'a> {
    cursor: CompactRouteCursor<'a>,
}

impl<'a> std::iter::Iterator for CompactDebugIter<'a> {
    type Item = CompactDebugLeg<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        self.cursor.next_leg().map(|leg| match leg {
            CompactRouteLeg::Walk(tiles) => CompactDebugLeg::Walk(tiles),
            CompactRouteLeg::Transport(step) => CompactDebugLeg::Transport(step),
            CompactRouteLeg::Operate(step) => CompactDebugLeg::Operate(step),
        })
    }
}

pub(crate) enum CompactDebugLeg<'a> {
    Walk(&'a [WorldTile]),
    Transport(CompactTransportStep<'a>),
    Operate(CompactOperateStep<'a>),
}

impl std::fmt::Debug for CompactDebugLeg<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Walk(tiles) => f.debug_struct("Walk").field("tiles", tiles).finish(),
            Self::Transport(step) => f
                .debug_struct("Transport")
                .field("edge", &CompactEdgeDebug(*step))
                .finish(),
            Self::Operate(step) => f
                .debug_struct("Operate")
                .field("action", &step.action())
                .finish(),
        }
    }
}

pub(crate) struct CompactEdgeDebug<'a>(CompactTransportStep<'a>);

/// Format one essence-exit transport step as a `TransportEdge` debug
/// struct with empty requirement fields.
fn fmt_essence_exit(
    f: &mut std::fmt::Formatter<'_>,
    step: CompactTransportStep<'_>,
) -> std::fmt::Result {
    let empty_pairs: &[(i32, i32)] = &[];
    let empty_quests: &[String] = &[];
    let empty_ids: &[i32] = &[];
    f.debug_struct("TransportEdge")
        .field("kind", &crate::transport::TransportKind::EssenceExit)
        .field("at", &step.anchor())
        .field("to", &step.actual_to())
        .field("takeoff", &Option::<WorldTile>::None)
        .field("player_delta", &Option::<WorldTile>::None)
        .field("loc_id", &crate::essence::ESSENCE_MINE_PORTAL_LOC_ID)
        .field("option", &1)
        .field("ticks", &ESSENCE_MINE_EXIT_TICKS)
        .field("dir", &Option::<crate::transport::DoorDir>::None)
        .field("open_loc_id", &Option::<i32>::None)
        .field("skill_req", &empty_pairs)
        .field("item_req", &empty_pairs)
        .field("consumed_req", &empty_pairs)
        .field("item_returns", &empty_pairs)
        .field("quest_req", &empty_quests)
        .field("varp_req", &empty_pairs)
        .field("worn_req", &empty_ids)
        .field("worn_all_req", &empty_ids)
        .field("forbidden_held", &empty_ids)
        .field("forbidden_worn", &empty_ids)
        .field("members_req", &false)
        .field("wildy_cap", &Option::<i32>::None)
        .field(
            "quest_gates",
            &Option::<crate::quest_gates::QuestGates>::None,
        )
        .finish()
}

impl std::fmt::Debug for CompactEdgeDebug<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let step = self.0;
        if let Some(edge) = step.source() {
            let to = if edge.player_delta().is_some() {
                step.actual_to()
            } else {
                edge.to()
            };
            return crate::transport::fmt_edge(f, edge, to, edge.extra_debug());
        }
        fmt_essence_exit(f, step)
    }
}
