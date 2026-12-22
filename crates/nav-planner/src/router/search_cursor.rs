//! Split from the monolithic router; see [`super`] for the module docs.
use super::outcome::CursorStep;
use super::outcome::SearchCursorError;
use super::outcome::SearchFuture;
use super::reservations::search_future_layout_bytes;
use super::reservations::search_worst_case_reservation;
use super::route_errors::NODE_BUDGET;
use super::search_request::run_search_request;
use super::search_request::SearchPreflight;
use super::search_request::SearchRequest;
use super::search_request::SearchRequestShape;
use super::search_request::SearchReservation;
use super::*;

/// Owned, resumable search state. The cursor owns only a cloned handle to the
/// caller's shared world state; callers charge that backing once themselves.
pub struct SearchCursor {
    future: Option<SearchFuture>,
    progress: Arc<AtomicUsize>,
    input_bytes: usize,
    reservation: SearchReservation,
}

impl SearchCursor {
    /// Construct the owned request future after calculating its full static
    /// reservation without allocating a search cursor or zone filter.
    pub fn new(
        request: SearchRequest,
        lease: NavLease,
        state: Arc<WorldState>,
    ) -> Result<Self, SearchCursorError> {
        if request.max_settles() > NODE_BUDGET {
            return Err(SearchCursorError::SettleCapTooLarge);
        }
        state.check_loc_pack(lease.identity().pack())?;
        let shape = SearchRequestShape::from_request(&request)
            .ok_or(SearchCursorError::RetainedBytesOverflow)?;
        let preflight = Self::preflight(shape, &lease, &state)
            .ok_or(SearchCursorError::RetainedBytesOverflow)?;
        Self::new_preflighted(request, lease, state, preflight)
    }

    /// Construct a cursor only when the materialized inputs fit the
    /// admission-time shape and the lease that produced it.
    pub fn new_preflighted(
        request: SearchRequest,
        lease: NavLease,
        state: Arc<WorldState>,
        preflight: SearchPreflight,
    ) -> Result<Self, SearchCursorError> {
        if request.max_settles() > NODE_BUDGET {
            return Err(SearchCursorError::SettleCapTooLarge);
        }
        state.check_loc_pack(lease.identity().pack())?;
        let shape = SearchRequestShape::from_request(&request)
            .ok_or(SearchCursorError::RetainedBytesOverflow)?;
        if !preflight.covers(lease.identity().pack(), shape) {
            return Err(SearchCursorError::PreflightMismatch);
        }
        let input_bytes = shape
            .retained_input_bytes()
            .ok_or(SearchCursorError::RetainedBytesOverflow)?;
        if input_bytes > preflight.input_bytes {
            return Err(SearchCursorError::PreflightMismatch);
        }
        let reservation = preflight.reservation;
        let progress = Arc::new(AtomicUsize::new(0));
        let future: SearchFuture = Box::pin(run_search_request(
            request,
            lease,
            state,
            reservation,
            Some(Arc::clone(&progress)),
        ));
        if std::mem::size_of_val(future.as_ref().get_ref()) != reservation.future_layout_bytes {
            return Err(SearchCursorError::ResultNotRepresentable);
        }
        Ok(Self {
            future: Some(future),
            progress,
            input_bytes,
            reservation,
        })
    }

    /// Check exact shape capacities and all static charges without
    /// materializing request inputs or allocating a cursor.
    pub fn preflight(
        shape: SearchRequestShape,
        lease: &NavLease,
        state: &Arc<WorldState>,
    ) -> Option<SearchPreflight> {
        if !shape.is_consistent() || shape.max_settles() > NODE_BUDGET {
            return None;
        }
        if !shape.matches_pack(lease.identity().pack())
            || state.check_loc_pack(lease.identity().pack()).is_err()
        {
            return None;
        }
        let input_bytes = shape.retained_input_bytes()?;
        let envelope = lease.search_envelope();
        if !envelope.is_representable() {
            return None;
        }
        let mut reservation = search_worst_case_reservation(shape, lease.graph(), envelope)?;
        reservation.future_layout_bytes =
            search_future_layout_bytes(shape.max_settles(), lease, state)?;
        Some(SearchPreflight {
            shape,
            pack: lease.identity().pack(),
            input_bytes,
            reservation,
        })
    }

    /// Measure the concrete request-future layout with borrowed shared handles
    /// and empty request slices. The result is independent of request values.
    pub fn future_layout_bytes_for(
        request: &SearchRequest,
        lease: &NavLease,
        state: &Arc<WorldState>,
    ) -> Option<usize> {
        search_future_layout_bytes(request.max_settles(), lease, state)
    }

    /// Allocation-free checked upper bound for scratch, future, and result
    /// custody.
    pub fn worst_case_reservation(
        request: &SearchRequest,
        lease: &NavLease,
        state: &Arc<WorldState>,
    ) -> Option<SearchReservation> {
        let shape = SearchRequestShape::from_request(request)?;
        Self::preflight(shape, lease, state).map(|preflight| preflight.reservation())
    }

    /// Heap bytes owned by the request's boxed inputs.
    pub const fn input_bytes(&self) -> usize {
        self.input_bytes
    }

    /// Maximum simultaneously retained algorithm and result heap.
    pub const fn retained_bytes(&self) -> usize {
        self.reservation.peak_bytes
    }

    /// Concrete allocation size of the pinned future (its Arc/NavLease
    /// handles and inline request storage are included).
    pub const fn future_layout_bytes(&self) -> usize {
        self.reservation.future_layout_bytes
    }

    /// Static result and scratch bounds, including output-specific limits.
    pub const fn reservation(&self) -> SearchReservation {
        self.reservation
    }

    /// Cumulative forward-search settlements completed so far.
    ///
    /// This count excludes scratch initialization, proof preparation, and
    /// cooperative work units that do not settle a search label.
    pub fn forward_settled(&self) -> usize {
        self.progress.load(AtomicOrdering::Relaxed)
    }

    /// Advance only at work-unit boundaries. `ctx` is never stored in the
    /// future, so a returned cursor holds no slice-budget borrow.
    pub fn advance<P: WorkPhase>(&mut self, ctx: &mut StepContext<'_, P>) -> CursorStep {
        let mut context = Context::from_waker(Waker::noop());
        let mut checkpoint = ctx.checkpoint();
        loop {
            match checkpoint {
                Checkpoint::Continue => {}
                Checkpoint::Yield => return CursorStep::Yielded,
                Checkpoint::Cancel(reason) => {
                    self.future.take();
                    return CursorStep::Cancelled(reason);
                }
            }
            let polled = match self.future.as_mut() {
                Some(future) => future.as_mut().poll(&mut context),
                None => return CursorStep::Failed(SearchCursorError::AlreadyCompleted),
            };
            match polled {
                Poll::Ready(Ok(completion)) => {
                    self.future.take();
                    return CursorStep::Complete(Box::new(completion));
                }
                Poll::Ready(Err(error)) => {
                    self.future.take();
                    return CursorStep::Failed(error);
                }
                Poll::Pending => checkpoint = ctx.consume_unit(),
            }
        }
    }
}
