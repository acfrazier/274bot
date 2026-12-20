// Construction-only state shared with the Client constructor.
use super::*;

pub(crate) struct ClientConstruction {
    pub(crate) error_loading: bool,
    pub(crate) jag_checksum: [i32; 9],
    pub(crate) revision: ClientRevision,
    pub(crate) session_profile: Option<Arc<ClientSessionProfile>>,
    pub(crate) on_demand: Option<OnDemand>,
}
