//! Bounded, cycle-safe traversal state shared by every serde [`Reader`](super::serde_read::Reader).
//!
//! A guest object graph can be cyclic, arbitrarily deep, or a DAG that expands
//! to far more nodes than it has objects. The budget rejects all three with a
//! typed [`SerdeError`], and aborts immediately when the watchdog interrupt or
//! the heap latch fires so native conversion never outlives a termination.

use super::serde_bridge::SerdeError;
use super::{Obj, Scope, Throw};
use std::cell::{Cell, RefCell};

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 131_072;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct TraversalBudget<'js> {
    nodes: Cell<usize>,
    bytes: Cell<usize>,
    active: RefCell<Vec<Obj<'js>>>,
}

/// Keeps one container on the active path until its accessor is dropped.
pub(super) struct ContainerGuard<'a, 'js> {
    budget: &'a TraversalBudget<'js>,
}

impl Drop for ContainerGuard<'_, '_> {
    fn drop(&mut self) {
        self.budget.active.borrow_mut().pop();
    }
}

impl<'js> TraversalBudget<'js> {
    pub(super) fn new() -> Self {
        Self {
            nodes: Cell::new(0),
            bytes: Cell::new(0),
            active: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn charge_bytes(&self, scope: &Scope<'js>, amount: usize) -> Result<(), SerdeError> {
        if scope.is_interrupted() || scope.is_heap_exhausted() {
            return Err(SerdeError::from_throw(scope, Throw::Terminated));
        }
        let next = self.bytes.get().saturating_add(amount);
        if next > MAX_BYTES {
            return Err(SerdeError::msg(format!(
                "JS value exceeds the {MAX_BYTES}-byte conversion limit"
            )));
        }
        self.bytes.set(next);
        Ok(())
    }

    /// Count one visited element or entry; fails on termination or exhaustion.
    pub(super) fn tick(&self, scope: &Scope<'js>) -> Result<(), SerdeError> {
        if scope.is_interrupted() || scope.is_heap_exhausted() {
            return Err(SerdeError::from_throw(scope, Throw::Terminated));
        }
        let nodes = self.nodes.get() + 1;
        if nodes > MAX_NODES {
            return Err(SerdeError::msg(format!(
                "JS value has more than {MAX_NODES} elements"
            )));
        }
        self.nodes.set(nodes);
        Ok(())
    }

    /// Put `obj` on the active path; fails on a cycle or excessive nesting.
    pub(super) fn enter<'a>(
        &'a self,
        scope: &Scope<'js>,
        obj: &Obj<'js>,
    ) -> Result<ContainerGuard<'a, 'js>, SerdeError> {
        self.tick(scope)?;
        let mut active = self.active.borrow_mut();
        if active.len() >= MAX_DEPTH {
            return Err(SerdeError::msg(format!(
                "JS value is nested deeper than {MAX_DEPTH} levels"
            )));
        }
        if active.iter().any(|seen| seen.strict_equals(obj)) {
            return Err(SerdeError::msg("JS value contains a cycle".to_owned()));
        }
        active.push(obj.clone());
        Ok(ContainerGuard { budget: self })
    }
}
