//! A script's paint frame held across UI frames and the borrowed views the
//! front ends draw: the frame, its button and chrome-band views, and the
//! activation a host control yields.

use script::paint::{PaintChromeBand, ScriptPaint, ScriptPaintButton};

use super::super::{PaintAction, PaintInput, ScriptRunState};
use super::canvas::CanvasOps;
use super::controls::{ControlRole, PaintControl};
#[cfg(any(test, feature = "test-support"))]
use super::run::RunToken;
use super::run::{ControlActivation, PaintRun};
#[cfg(any(test, feature = "test-support"))]
use crate::selection::ProfileIdentity;

/// A script's paint frame held across UI frames (shared with the slot's
/// status row; never deep-copied), with the run it was read with when it
/// advertises host controls.
#[derive(Debug)]
pub struct PaintFrame {
    paint: std::sync::Arc<ScriptPaint>,
    run: Option<PaintRun>,
}

impl PaintFrame {
    pub(crate) fn new(paint: std::sync::Arc<ScriptPaint>, run: Option<PaintRun>) -> Self {
        Self { paint, run }
    }

    /// A paint frame over `paint` (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_script(paint: ScriptPaint) -> Self {
        Self::new(std::sync::Arc::new(paint), None)
    }

    /// A paint frame over `paint` read with a run of `profile` in `state`
    /// (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn with_run(paint: ScriptPaint, profile: &str, state: ScriptRunState) -> Self {
        Self::new(
            std::sync::Arc::new(paint),
            Some(PaintRun {
                profile: ProfileIdentity::synthetic(profile),
                run: Some(RunToken::new(1, 1)),
                state,
            }),
        )
    }

    /// The frame as a borrowed view.
    pub fn view(&self) -> PaintView<'_> {
        PaintView {
            paint: &self.paint,
            run: self.run,
        }
    }

    /// Another handle on the same frame.
    pub fn share(&self) -> Self {
        Self {
            paint: std::sync::Arc::clone(&self.paint),
            run: self.run,
        }
    }
}

/// A script's paint frame.
#[derive(Debug, Clone, Copy)]
pub struct PaintView<'a> {
    paint: &'a ScriptPaint,
    run: Option<PaintRun>,
}

impl<'a> PaintView<'a> {
    pub(crate) fn new(paint: &'a ScriptPaint) -> Self {
        Self { paint, run: None }
    }

    /// The panel title.
    pub fn title(&self) -> Option<&'a str> {
        self.paint.title.as_deref()
    }

    /// The accent colour text.
    pub fn accent(&self) -> Option<&'a str> {
        self.paint.accent.as_deref()
    }

    /// The text lines.
    pub fn lines(&self) -> &'a [String] {
        &self.paint.lines
    }

    /// The buttons, in order. A host control's label and enablement follow
    /// the run state read with the frame.
    pub fn buttons(&self) -> impl ExactSizeIterator<Item = PaintButtonView<'a>> + 'a {
        let state = self.run.map(|run| run.state);
        self.paint
            .buttons
            .iter()
            .map(move |button| PaintButtonView::new(button, state))
    }

    /// What activating button `index` does: a script click for an ordinary
    /// button, or a host control bound to this frame's profile, run,
    /// generation and shown action. `None` for a missing button or a host
    /// control that does not apply to the run read with the frame.
    pub fn activate(&self, index: usize) -> Option<PaintInput> {
        let button = self.paint.buttons.get(index)?;
        let Some(role) = ControlRole::of(&button.id) else {
            return Some(PaintInput::click(button.id.clone(), self.paint.generation));
        };
        let run = self.run?;
        let control = role.control(run.state);
        if !control.applies(run.state) {
            return None;
        }
        Some(PaintInput(PaintAction::Control(ControlActivation {
            control,
            profile: run.profile,
            run: run.run?,
            generation: self.paint.generation,
        })))
    }

    /// The canvas operations.
    pub fn canvas(&self) -> CanvasOps<'a> {
        CanvasOps(&self.paint.canvas)
    }

    /// The frame generation (a click names the generation it answers).
    pub fn generation(&self) -> u64 {
        self.paint.generation
    }

    /// The chrome strip band.
    pub fn strip(&self) -> Option<ChromeBandView<'a>> {
        self.paint.strip.as_ref().map(ChromeBandView)
    }

    /// The chrome rail band.
    pub fn rail(&self) -> Option<ChromeBandView<'a>> {
        self.paint.rail.as_ref().map(ChromeBandView)
    }

    /// The footer text.
    pub fn footer(&self) -> Option<&'a str> {
        self.paint.footer.as_deref()
    }

    /// The tab bands, in order.
    pub fn tabs(&self) -> impl ExactSizeIterator<Item = ChromeBandView<'a>> + 'a {
        self.paint.tabs.iter().map(ChromeBandView)
    }
}

/// One paint button.
#[derive(Debug, Clone, Copy)]
pub struct PaintButtonView<'a> {
    button: &'a ScriptPaintButton,
    control: Option<PaintControl>,
    enabled: bool,
}

impl<'a> PaintButtonView<'a> {
    fn new(button: &'a ScriptPaintButton, state: Option<ScriptRunState>) -> Self {
        let Some(role) = ControlRole::of(&button.id) else {
            return Self {
                button,
                control: None,
                enabled: true,
            };
        };
        let state = state.unwrap_or(ScriptRunState::Idle);
        let control = role.control(state);
        Self {
            button,
            control: Some(control),
            enabled: control.applies(state),
        }
    }

    /// The advertised id (a widget key; activation goes through
    /// [`PaintView::activate`]).
    pub fn id(&self) -> &'a str {
        &self.button.id
    }

    /// The label: the script's own, or a host control's current action.
    pub fn label(&self) -> &'a str {
        match self.control {
            Some(control) => control.label(),
            None => &self.button.label,
        }
    }

    /// The host control this button is, if any.
    pub fn control(&self) -> Option<PaintControl> {
        self.control
    }

    /// Whether activating the button does anything now (a script button
    /// always forwards its click).
    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

/// One chrome band (strip, rail or tab): a named choice list.
#[derive(Debug, Clone, Copy)]
pub struct ChromeBandView<'a>(&'a PaintChromeBand);

impl<'a> ChromeBandView<'a> {
    /// The store key a selection sends back.
    pub fn id(&self) -> &'a str {
        &self.0.id
    }

    /// The choices.
    pub fn names(&self) -> &'a [String] {
        &self.0.names
    }

    /// The selected choice.
    pub fn selected(&self) -> &'a str {
        &self.0.selected
    }

    /// The status text.
    pub fn status(&self) -> Option<&'a str> {
        self.0.status.as_deref()
    }

    /// The brand text.
    pub fn brand(&self) -> Option<&'a str> {
        self.0.brand.as_deref()
    }
}
