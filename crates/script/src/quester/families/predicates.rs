//! Predicate compilation: the combinators, and the dispatch from a document to a registered fact.

use crate::quester::compile::{CompileContext, CompileError, PredicateContext, PredicatePlan};
use crate::quester::path::PredicateDocument;
use api::selected::Truth;
use std::sync::Arc;

pub fn compile_predicate(
    document: &PredicateDocument,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    match document {
        PredicateDocument::All(items) => Ok(Arc::new(AllPlan {
            items: compile_each(items, cx)?,
        })),
        PredicateDocument::Any(items) => Ok(Arc::new(AnyPlan {
            items: compile_each(items, cx)?,
        })),
        PredicateDocument::Not(inner) => Ok(Arc::new(NotPlan {
            inner: compile_predicate(inner, cx)?,
        })),
        PredicateDocument::Fact {
            kind,
            version,
            args,
        } => {
            let handler = crate::quester::compile::predicate_handlers()
                .find(|handler| handler.kind == kind && handler.version == *version)
                .ok_or_else(|| CompileError::code("unknown-predicate"))?;
            (handler.compile)(args, cx)
        }
    }
}

pub(super) fn compile_each(
    items: &[PredicateDocument],
    cx: &CompileContext<'_>,
) -> Result<Vec<Arc<dyn PredicatePlan>>, CompileError> {
    items
        .iter()
        .map(|item| compile_predicate(item, cx))
        .collect()
}

pub(super) struct AllPlan {
    pub(super) items: Vec<Arc<dyn PredicatePlan>>,
}

impl PredicatePlan for AllPlan {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        Truth::all(self.items.iter().map(|item| item.evaluate(cx)))
    }

    fn requires_bank(&self) -> bool {
        self.items.iter().any(|item| item.requires_bank())
    }
}

pub(super) struct AnyPlan {
    pub(super) items: Vec<Arc<dyn PredicatePlan>>,
}

impl PredicatePlan for AnyPlan {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        Truth::any(self.items.iter().map(|item| item.evaluate(cx)))
    }

    fn requires_bank(&self) -> bool {
        self.items.iter().any(|item| item.requires_bank())
    }
}

pub(super) struct NotPlan {
    pub(super) inner: Arc<dyn PredicatePlan>,
}

impl PredicatePlan for NotPlan {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        !self.inner.evaluate(cx)
    }

    fn requires_bank(&self) -> bool {
        self.inner.requires_bank()
    }
}
