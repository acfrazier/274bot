//! Shared, allocation-free autocast arm progression for native combat and the isolate family.

use crate::interact::InteractReq;
use api::game_data::AutocastControls;

pub(crate) const TAB_WAIT_MS: u64 = 2_000;
pub const STEP_MS: u64 = 3_000;
const COMBAT_TAB: i32 = 0;

/// The posted facts an autocast arm decides from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArmObservation {
    pub(crate) ingame: bool,
    pub(crate) active_side_tab: i32,
    pub(crate) combat_tab_root: i32,
    pub(crate) magic_varp_value: i32,
}

impl ArmObservation {
    pub const fn new(
        ingame: bool,
        active_side_tab: i32,
        combat_tab_root: i32,
        magic_varp_value: i32,
    ) -> Self {
        Self {
            ingame,
            active_side_tab,
            combat_tab_root,
            magic_varp_value,
        }
    }

    pub const fn ingame(&self) -> bool {
        self.ingame
    }

    /// The posted combat-tab root for this observation.
    pub const fn combat_tab_root(&self) -> i32 {
        self.combat_tab_root
    }

    /// The posted autocast varp value for this observation.
    pub const fn magic_varp_value(&self) -> i32 {
        self.magic_varp_value
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmFailure {
    Aborted,
    StaffMissing,
    TabTimeout,
    ChooserTimeout,
    SelectTimeout,
    ToggleTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    PendingTab,
    WaitTab,
    PendingChoose,
    WaitPanel,
    PendingSelect,
    WaitSelected,
    PendingToggle,
    WaitArmed,
    Done(Result<(), ArmFailure>),
}

/// One autocast arm. `poll` stages an emission; `emitted` commits its phase
/// transition only after the caller admits that interaction.
#[derive(Debug, Clone, Copy)]
pub struct Arm {
    spell_com: i32,
    phase: Phase,
}

#[derive(Debug, PartialEq)]
pub enum ArmStep {
    Emit(InteractReq, u64),
    Wait,
    Done(Result<(), ArmFailure>),
}

impl Arm {
    pub fn new(spell_com: i32) -> Self {
        Self {
            spell_com,
            phase: Phase::Start,
        }
    }

    pub fn poll(
        &mut self,
        obs: ArmObservation,
        controls: &AutocastControls,
        timeout: bool,
    ) -> ArmStep {
        if let Phase::Done(result) = self.phase {
            return ArmStep::Done(result);
        }
        if !obs.ingame {
            return self.finish(Err(ArmFailure::Aborted));
        }

        match self.phase {
            Phase::Start => {
                if obs.combat_tab_root != controls.staff_tab_root {
                    return self.finish(Err(ArmFailure::StaffMissing));
                }
                if obs.active_side_tab != COMBAT_TAB {
                    self.emit(
                        Phase::PendingTab,
                        InteractReq::SideTab { tab: COMBAT_TAB },
                        TAB_WAIT_MS,
                    )
                } else {
                    self.choose(controls.choose_com)
                }
            }
            Phase::PendingTab => {
                ArmStep::Emit(InteractReq::SideTab { tab: COMBAT_TAB }, TAB_WAIT_MS)
            }
            Phase::WaitTab if obs.active_side_tab == COMBAT_TAB => self.choose(controls.choose_com),
            Phase::WaitTab if timeout => self.finish(Err(ArmFailure::TabTimeout)),
            Phase::WaitTab => ArmStep::Wait,
            Phase::PendingChoose => ArmStep::Emit(
                InteractReq::IfButton {
                    component_id: controls.choose_com,
                },
                STEP_MS,
            ),
            Phase::WaitPanel if obs.combat_tab_root == controls.spell_panel_root => self.emit(
                Phase::PendingSelect,
                InteractReq::IfButton {
                    component_id: self.spell_com,
                },
                STEP_MS,
            ),
            Phase::WaitPanel if timeout => self.finish(Err(ArmFailure::ChooserTimeout)),
            Phase::WaitPanel => ArmStep::Wait,
            Phase::PendingSelect => ArmStep::Emit(
                InteractReq::IfButton {
                    component_id: self.spell_com,
                },
                STEP_MS,
            ),
            Phase::WaitSelected if obs.magic_varp_value == controls.selected_value => self.emit(
                Phase::PendingToggle,
                InteractReq::IfButton {
                    component_id: controls.toggle_com,
                },
                STEP_MS,
            ),
            Phase::WaitSelected if timeout => self.finish(Err(ArmFailure::SelectTimeout)),
            Phase::WaitSelected => ArmStep::Wait,
            Phase::PendingToggle => ArmStep::Emit(
                InteractReq::IfButton {
                    component_id: controls.toggle_com,
                },
                STEP_MS,
            ),
            Phase::WaitArmed if obs.magic_varp_value == controls.armed_value => self.finish(Ok(())),
            Phase::WaitArmed if timeout => self.finish(Err(ArmFailure::ToggleTimeout)),
            Phase::WaitArmed => ArmStep::Wait,
            Phase::Done(_) => unreachable!("terminal phase returned above"),
        }
    }

    /// Commit the transition associated with the most recent `Emit`, after
    /// the caller admits it. Calling this in any other phase is a no-op.
    pub fn emitted(&mut self) {
        self.phase = match self.phase {
            Phase::PendingTab => Phase::WaitTab,
            Phase::PendingChoose => Phase::WaitPanel,
            Phase::PendingSelect => Phase::WaitSelected,
            Phase::PendingToggle => Phase::WaitArmed,
            phase => phase,
        };
    }

    fn choose(&mut self, component_id: i32) -> ArmStep {
        self.emit(
            Phase::PendingChoose,
            InteractReq::IfButton { component_id },
            STEP_MS,
        )
    }

    fn emit(&mut self, pending: Phase, request: InteractReq, wait_ms: u64) -> ArmStep {
        self.phase = pending;
        ArmStep::Emit(request, wait_ms)
    }

    fn finish(&mut self, result: Result<(), ArmFailure>) -> ArmStep {
        self.phase = Phase::Done(result);
        ArmStep::Done(result)
    }
}
