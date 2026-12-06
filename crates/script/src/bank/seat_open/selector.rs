//! Bank selection wrapper: adapts the native bank picker to the opening result.

use super::timing::current_tile;
use super::*;
use crate::native::PrereqAllow;

pub(super) struct SelectionResult {
    pub(super) bank: NamedBank,
    pub(super) tile: WorldTile,
    pub(super) selected: SelectedBank,
}

pub(super) fn no_candidate_selection() -> SelectedBank {
    SelectedBank {
        bank_index: u16::MAX,
        access_tile: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        kind: PickKind::NoCandidate,
        access: None,
        assessment: None,
    }
}
pub(super) struct SelectorCore {
    pub(super) machine: Select,
    pub(super) facts: Arc<NamedBankFacts>,
}

impl SelectorCore {
    pub(super) fn begin(
        facts: Arc<NamedBankFacts>,
        preferences: BankPreferences,
        start: Option<WorldTile>,
        allow_wilderness: Option<bool>,
        allow_air_fallback: bool,
        cx: &mut ActionContext<'_>,
    ) -> Result<Option<Self>, ActionError> {
        let Some(from) = start.or_else(|| current_tile(cx)) else {
            return Ok(None);
        };
        let options = WalkOptions {
            allow_teleports: WalkBit::Forbid,
            allow_wilderness: if allow_wilderness == Some(true) {
                WalkBit::Allow
            } else {
                WalkBit::Forbid
            },
            allow_danger_zones: WalkBit::Inherit,
            ..WalkOptions::default()
        };
        let machine = Select::begin_with_mage_wilderness(
            SelectArgs {
                facts: Arc::clone(&facts),
                from,
                preferences,
                options,
                explicit: None,
                allow_air_fallback,
                return_to: None,
            },
            allow_wilderness.is_none() && preferences.use_mage_bank,
            cx,
        )?;
        Ok(Some(Self { machine, facts }))
    }

    pub(super) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
        self.machine.prereq_allow(cx)
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<Option<SelectionResult>, ActionError>> {
        match self.machine.poll_outcome(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(result) => {
                Poll::Ready(result.and_then(|outcome| self.outcome_selection(outcome)))
            }
        }
    }

    fn outcome_selection(
        &self,
        outcome: BankPickOutcome,
    ) -> Result<Option<SelectionResult>, ActionError> {
        match outcome {
            BankPickOutcome::Selected(selected) => Ok(selected_bank(&self.facts, selected)),
            // Opening keeps its existing scene fallback and false/backoff
            // contract. Strict native selection retains the NoPath detail.
            BankPickOutcome::NoCandidate { .. } => Ok(None),
            BankPickOutcome::Refused { denial, .. } => {
                Err(crate::native_bank::bank_pick_refused(denial))
            }
            BankPickOutcome::NeedsStep { gates, .. } => Err(ActionError::NeedsStep(gates)),
        }
    }
}

pub(super) fn selected_bank(
    facts: &NamedBankFacts,
    selected: SelectedBank,
) -> Option<SelectionResult> {
    if selected.kind == PickKind::NoCandidate {
        return None;
    }
    facts
        .banks()
        .get(usize::from(selected.bank_index))
        .copied()
        .map(|bank| SelectionResult {
            bank,
            tile: selected.access_tile,
            selected,
        })
}
