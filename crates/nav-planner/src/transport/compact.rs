//! Compact shared transport graph storage (V21 slice 2b).
//!
//! Bodies hold the row-invariant facts, rows are `(body, requirement set)`
//! pairs, and the takeoff index stores runs of row indexes. The owned
//! `TransportEdge` remains the baker's construction form and the route-leg
//! payload; [`TransportGraphBuilder`] converts it into this representation.
mod builder;
mod edge_body;
mod edge_facts;
mod edge_ref;
mod edge_state;
mod graph;
mod graph_view;
mod intern;
mod req_table;
mod row_index;

pub use builder::TransportGraphBuilder;
pub use edge_body::EdgeBody;
pub(crate) use edge_body::{pack_approach, NO_OPEN_LOC, PLAYER_RELATIVE, TAKEOFF_PRESENT};
pub use edge_ref::EdgeRef;
pub use graph::TransportGraph;
pub use graph_view::{GraphCounts, GraphView};
pub use req_table::{ReqSet, ReqTable};
pub(crate) use req_table::{
    MEMBERS_FLAG, REQ_RUN_COUNT, RUN_CONDITIONS, RUN_CONSUMED, RUN_FORBIDDEN_HELD,
    RUN_FORBIDDEN_WORN, RUN_ITEM, RUN_QUEST, RUN_RETURNS, RUN_SKILL, RUN_STATE_CONDITIONS,
    RUN_VARP, RUN_WORN, RUN_WORN_ALL,
};
pub(crate) use row_index::{pack_run, MAX_RUN_LEN, MAX_RUN_START};
pub use row_index::{EdgeRow, RowRun, TakeoffIndex};
