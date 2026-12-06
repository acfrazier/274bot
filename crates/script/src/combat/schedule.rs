//! Server input, next-food, interaction and swing clocks are independent.
use super::tables::FoodFact;

/// Maximum age for an admitted Eat awaiting a visible count drop or HP rise.
/// Shared by the combat machine and the walk guard.
pub(crate) const EAT_OBSERVATION_WINDOW_TICKS: u8 = 6;

/// `consume.rs2:109` passes this delay to the shared `player_consume_item`
/// next-food guard for Strange fruit.
const STRANGE_FRUIT_EAT_DELAY_ARG: u8 = 2;
/// `consume.rs2:109,129-131` adds three ticks to the existing action clock.
const STRANGE_FRUIT_SKILL_DELAY_ARG: u16 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OpKind {
    Eat,
    Drink,
    Prayer,
    Wear,
    Retaliate,
    Attack,
    Style,
    Cast = 7,
    Pickup = 8,
}
impl OpKind {
    pub const fn index(self) -> usize {
        self as usize
    }
}
#[derive(Clone, Copy)]
pub enum InputEffect<'a> {
    Standard,
    PrayerOn,
    ElementalShield,
    RangedAttack,
    Food(&'a FoodFact),
    CureFruit,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Interaction {
    Installed,
    Cleared,
    #[default]
    Unknown,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct Cycle {
    pub deadline: u16,
    pub known: bool,
}
/// All short windows are less than half the u16 range. Unlike comparing
/// raw tick numbers, this remains correct across the low-16-bit wrap.
pub fn reached(tick: u16, deadline: u16) -> bool {
    tick.wrapping_sub(deadline) < 0x8000
}
pub fn elapsed(tick: u16, since: u16) -> u16 {
    tick.wrapping_sub(since)
}
#[derive(Debug, Clone, Copy, Default)]
pub struct Schedule {
    earliest: [u16; 9],
    pub unsettled: [u8; 9],
    ready_mask: u16,
    pending_mask: u16,
    pub cycle: Cycle,
    pub input_lock: u16,
    lock_valid: bool,
    pub interaction: Interaction,
    pub restore_due: u16,
    pub restore_owed: bool,
    pub last_clear: u16,
    pub clear_valid: bool,
    pub last_attack: u16,
    pub attack_valid: bool,
    pub last_swing: u16,
    pub swing_valid: bool,
}
impl Schedule {
    pub fn ready(&self, kind: OpKind, tick: u16) -> bool {
        let bit = 1 << kind.index();
        self.ready_mask & bit == 0 || reached(tick, self.earliest[kind.index()])
    }
    /// A null source argument bypasses the engine's existing next-food guard.
    pub fn food_ready(&self, food: &FoodFact, tick: u16) -> bool {
        food.eat_delay_arg.is_none() || self.ready(OpKind::Eat, tick)
    }
    pub fn pending(&self, kind: OpKind) -> bool {
        self.pending_mask & (1 << kind.index()) != 0
    }
    pub fn settle(&mut self, kind: OpKind) {
        self.pending_mask &= !(1 << kind.index());
        self.unsettled[kind.index()] = 0;
    }
    pub fn timeout(&mut self, kind: OpKind) {
        self.pending_mask &= !(1 << kind.index());
        self.unsettled[kind.index()] = self.unsettled[kind.index()].saturating_add(1);
    }
    pub fn locked(&self, tick: u16) -> bool {
        self.lock_valid && !reached(tick, self.input_lock)
    }
    pub fn unlock_observed(&mut self, tick: u16) {
        if self.lock_valid && reached(tick, self.input_lock) {
            self.lock_valid = false;
        }
    }
    /// An attack the server refused never began a cycle, so it does not pace
    /// the next one: `kind` is settled and ready at once.
    pub fn refused(&mut self, kind: OpKind) {
        self.settle(kind);
        self.ready_mask &= !(1 << kind.index());
    }
    /// Apply only after successful host admission, never after a refused emit.
    pub fn admitted(
        &mut self,
        kind: OpKind,
        tick: u16,
        rate: u8,
        fight: bool,
        effect: InputEffect<'_>,
    ) {
        let index = kind.index();
        let delay = admission_delay(kind, rate, effect);
        if kind != OpKind::Prayer || matches!(effect, InputEffect::PrayerOn) {
            if let Some(delay) = delay {
                self.earliest[index] = tick.wrapping_add(delay);
                self.ready_mask |= 1 << index;
            }
        }
        self.pending_mask |= 1 << index;
        match kind {
            OpKind::Eat => self.admit_eat(tick, effect, fight),
            OpKind::Drink => self.admit_drink(tick, effect, fight),
            OpKind::Wear => self.admit_wear(tick, effect, fight),
            OpKind::Prayer | OpKind::Retaliate | OpKind::Style | OpKind::Pickup => {
                self.clear(tick, 1, fight)
            }
            OpKind::Attack => self.admit_attack(tick),
            OpKind::Cast => self.admit_cast(tick),
        }
    }
    fn admit_eat(&mut self, tick: u16, effect: InputEffect<'_>, fight: bool) {
        let InputEffect::Food(food) = effect else {
            unreachable!("food admission requires its immutable timing fact")
        };
        if self.cycle.known {
            if let Some(arg) = food.skill_delay_arg {
                self.cycle.deadline = self.cycle.deadline.wrapping_add(arg as u16);
            }
        }
        let wait = if let Some(arg) = food.message_delay {
            let delay = arg.wrapping_add(2) as u16;
            self.input_lock = tick.wrapping_add(delay);
            self.lock_valid = true;
            delay
        } else {
            1
        };
        self.clear(tick, wait, fight);
    }
    fn admit_drink(&mut self, tick: u16, effect: InputEffect<'_>, fight: bool) {
        if matches!(effect, InputEffect::CureFruit) {
            // consume.rs2:122-127 rejects while %eat_delay >= map_clock,
            // then sets it to map_clock + the content delay. The first
            // next-food click accepted after T is therefore at T+3.
            let eat = OpKind::Eat.index();
            self.earliest[eat] =
                tick.wrapping_add(STRANGE_FRUIT_EAT_DELAY_ARG.wrapping_add(1) as u16);
            self.ready_mask |= 1 << eat;
            if self.cycle.known {
                self.cycle.deadline = self
                    .cycle
                    .deadline
                    .wrapping_add(STRANGE_FRUIT_SKILL_DELAY_ARG);
            }
        }
        self.input_lock = tick.wrapping_add(3);
        self.lock_valid = true;
        self.clear(tick, 3, fight);
    }
    fn admit_wear(&mut self, tick: u16, effect: InputEffect<'_>, fight: bool) {
        let elemental_shield = matches!(effect, InputEffect::ElementalShield);
        if elemental_shield {
            self.input_lock = tick.wrapping_add(2);
            self.lock_valid = true;
        }
        self.clear(tick, if elemental_shield { 2 } else { 1 }, fight);
    }
    fn admit_attack(&mut self, tick: u16) {
        self.last_attack = tick;
        self.attack_valid = true;
        self.restore_owed = false;
        self.interaction = Interaction::Unknown;
    }
    fn admit_cast(&mut self, tick: u16) {
        self.last_attack = tick;
        self.attack_valid = true;
        self.restore_owed = false;
        self.cycle = Cycle {
            deadline: tick.wrapping_add(5),
            known: true,
        };
        self.interaction = Interaction::Unknown;
    }
    pub fn clear(&mut self, tick: u16, wait: u16, fight: bool) {
        self.interaction = Interaction::Cleared;
        self.last_clear = tick;
        self.clear_valid = true;
        self.restore_owed = fight;
        self.restore_due = tick.wrapping_add(wait);
    }
    pub fn observe_swing(&mut self, tick: u16, rate: u8) {
        // A late observation of the swing cancelled by this tick's clearing
        // op cannot erase the food extension or reinstall the interaction.
        if self.clear_valid && (!reached(tick, self.last_clear) || tick == self.last_clear) {
            return;
        }
        self.cycle = Cycle {
            deadline: tick.wrapping_add(u16::from(rate)),
            known: true,
        };
        self.last_swing = tick;
        self.swing_valid = true;
        self.interaction = Interaction::Installed;
        self.settle(OpKind::Attack);
    }
    pub fn restore_ready(&self, tick: u16) -> bool {
        // An observed auto-retaliation swing may reinstall the interaction,
        // but only our admitted Attack discharges a Fight clearing run.
        self.restore_owed && reached(tick, self.restore_due)
    }
    pub fn stale_ready(&self, tick: u16, rate: u8) -> bool {
        if !self.ready(OpKind::Attack, tick)
            || (self.cycle.known && !reached(tick, self.cycle.deadline))
        {
            return false;
        }
        if self.interaction == Interaction::Cleared {
            return false;
        }
        let since = if self.swing_valid
            && (!self.attack_valid || reached(self.last_swing, self.last_attack))
        {
            self.last_swing
        } else {
            self.last_attack
        };
        !self.attack_valid || elapsed(tick, since) > u16::from(rate)
    }
    pub fn terminal(&mut self) {
        self.restore_owed = false;
    }
}

/// The admitted delay that paces the next `kind` op, or `None` when it does not pace.
fn admission_delay(kind: OpKind, rate: u8, effect: InputEffect<'_>) -> Option<u16> {
    match kind {
        OpKind::Eat => match effect {
            InputEffect::Food(food) => food.eat_delay_arg.map(|arg| arg.wrapping_add(1) as u16),
            _ => unreachable!("food admission requires its immutable timing fact"),
        },
        OpKind::Drink | OpKind::Prayer => Some(3),
        OpKind::Wear | OpKind::Retaliate | OpKind::Style | OpKind::Pickup => Some(2),
        OpKind::Attack => {
            Some(u16::from(rate.max(1)) + u16::from(!matches!(effect, InputEffect::RangedAttack)))
        }
        OpKind::Cast => Some(5),
    }
}
