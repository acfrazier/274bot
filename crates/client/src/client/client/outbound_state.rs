// Outbound protocol state implementation.
use super::*;

impl OutboundState {
    pub(super) fn new(revision: ClientRevision) -> Self {
        if revision.is_377() {
            Self::R377(Box::default())
        } else {
            Self::Legacy(Default::default())
        }
    }

    pub(crate) fn legacy(&mut self) -> &mut super::super::outbound_289::Outbound289 {
        match self {
            Self::Legacy(state) => state,
            Self::R377(_) => unreachable!("legacy input writer on a 377 session"),
        }
    }

    pub(crate) fn r377(&self) -> &super::super::outbound_377::Outbound377 {
        match self {
            Self::R377(state) => state,
            Self::Legacy(_) => unreachable!("377 input writer on a legacy session"),
        }
    }

    pub(crate) fn r377_mut(&mut self) -> &mut super::super::outbound_377::Outbound377 {
        match self {
            Self::R377(state) => state,
            Self::Legacy(_) => unreachable!("377 input writer on a legacy session"),
        }
    }
}
