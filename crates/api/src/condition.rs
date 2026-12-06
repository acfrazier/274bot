//! Compact condition facts and the pure poison-state reducer.

use thiserror::Error;

/// Game ticks between two poison fires.
pub const POISON_PERIOD: u16 = 30;
// Engine A anti_poison.rs2:5,15 and poison.rs2:25-30,72-75.
const ANTIPOISON_IMMUNITY_TICKS: u16 = 4 * POISON_PERIOD;
const SUPER_ANTIPOISON_IMMUNITY_TICKS: u16 = 19 * POISON_PERIOD;

/// The observed condition of one account.
///
/// The owner publishes this value only after a complete live frame. Its size is
/// bounded so a slot can retain it without per-frame allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotCondition {
    /// Snapshot tick of the frame that produced this fact.
    pub tick: u32,
    /// Session state observed by the owner.
    pub session: SessionMark,
    /// Effective hitpoints from the unique hitpoints stat row.
    pub hp: u8,
    /// Base hitpoints from the unique hitpoints stat row.
    pub hp_max: u8,
    /// Whether the hitpoints row was available and representable.
    pub hp_known: bool,
    /// The current poison-state fact.
    pub poison: PoisonState,
    /// Aggregate held ordinary food facts.
    pub food: FoodSummary,
    /// Held cure-dose facts.
    pub cures: CureDoses,
    /// Tick since which this session has seen no change in its combat-skill
    /// XP, floored at the first complete frame; `None` until a complete frame
    /// sets it. A damaging attack always raises combat XP
    /// (`give_combat_experience`, content `combat.rs2:88-166`), so a quiet
    /// time proves that no hit this account started within it is still
    /// queued (the survival bound's own-damage precondition).
    pub quiet_since: Option<u32>,
    /// Tick of the last event after which poison this account put on an NPC
    /// can still be running: a combat XP change while a poison-capable weapon
    /// or ammunition was worn (in that frame or any complete frame since the
    /// previous change), or the first complete frame of the session when one
    /// was worn or carried (poison from an earlier session). A frame that
    /// cannot tell counts as such an event. `None`: no such event this
    /// session (see `script::combat::risk::OwnActivity`).
    pub poison_armed_at: Option<u32>,
}

impl Default for BotCondition {
    fn default() -> Self {
        Self {
            tick: 0,
            session: SessionMark::Boundary,
            hp: 0,
            hp_max: 0,
            hp_known: false,
            poison: PoisonState::default(),
            food: FoodSummary::default(),
            cures: CureDoses::default(),
            quiet_since: None,
            poison_armed_at: None,
        }
    }
}

// Keep the condition fact within its 64-byte allocation headroom.
const _: () = assert!(std::mem::size_of::<BotCondition>() <= 108);

/// Missing input that prevents a complete condition fact.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum ConditionError {
    /// The snapshot has no local player.
    #[error("local player is unavailable")]
    NoLocalPlayer,
    /// The snapshot has no unique, usable hitpoints stat row.
    #[error("hitpoints stats are unavailable")]
    StatsUnavailable,
    /// The snapshot has no observed inventory packet.
    #[error("inventory is unavailable")]
    InventoryUnavailable,
}

/// The owner-observed session state.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SessionMark {
    /// No complete live session frame is available.
    #[default]
    Boundary,
    /// The local player is alive in a complete session frame.
    Live,
    /// The local player has zero hitpoints in a complete session frame.
    Dead,
}

/// Aggregate held ordinary-food facts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FoodSummary {
    /// Total held count of ordinary food, saturated at `u8::MAX`.
    pub ordinary_count: u8,
    /// Sum of `count * heal` over ordinary food, saturated at `u16::MAX`.
    pub ordinary_heal_total: u16,
    /// Greatest nominal heal among held ordinary food.
    pub best_heal: u8,
    /// Least nominal heal among held ordinary food.
    pub smallest_heal: u8,
    /// Held count of food rows that permit a food-and-skill combo.
    pub combo_count: u8,
    /// Whether the inventory contains more than one ordinary food kind.
    pub more_kinds: bool,
}

/// Held cure-dose counts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CureDoses {
    /// Held ordinary antipoison doses, saturated at `u8::MAX`.
    pub antipoison: u8,
    /// Held super-antipoison doses, saturated at `u8::MAX`.
    pub super_antipoison: u8,
    /// Held strange fruit count, saturated at `u8::MAX`.
    pub strange_fruit: u8,
}

/// Observed poison state and positive evidence for the current session.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PoisonState {
    /// Poison state is uncertain after an unsupported hitmark.
    Unknown {
        /// Tick of the unsupported hitmark.
        since: u16,
    },
    /// No current-session poison evidence, or the observed poison has cleared.
    #[default]
    Clear,
    /// A poison line arrived before the first poison mark.
    Onset {
        /// Tick of the poison line.
        since: u16,
        /// `None` while unlatched, or the attributed pulse once latched.
        q: Option<u8>,
        /// A hit arrived after the poison line.
        hit_since_line: bool,
    },
    /// The latest poison mark's tick or the conservative timer anchor.
    Poisoned {
        /// Damage pulse per poison fire.
        per_tick: u8,
        /// Tick anchor used by poison estimates and expiry.
        last_mark: u16,
        /// A hit arrived at or after the latest poison timer anchor.
        hit_since_mark: bool,
    },
    /// A proven cure supplies a lower-bound immunity credit.
    Immune {
        /// Last tick through which the credited immunity is guaranteed.
        until_lower: u16,
    },
}

const _: () = assert!(std::mem::size_of::<PoisonState>() <= 8);

/// One explicit event applied to [`PoisonMemory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoisonEvent {
    /// No poison event was observed.
    None,
    /// A raw local-player hitmark was observed.
    Hitmark {
        /// Engine hitmark kind.
        kind: u16,
        /// Hitmark value, including zero.
        value: u8,
        /// Tick of the frame that exposed the hitmark.
        tick: u16,
    },
    /// The server reported that the player was poisoned.
    PoisonChat {
        /// Tick of the frame that consumed the line.
        tick: u16,
    },
    /// The owner completed the onset source-attribution window.
    LatchComplete {
        /// Pulse bound selected by the owner.
        q: u8,
    },
    /// A new antipoison drink line proved that its effect ran.
    ProvenDrink {
        /// Tick that owns the server effect.
        origin: u16,
    },
    /// The owner matched a drink line with a lost super-antipoison dose.
    ProvenSuperDrink {
        /// Tick that owns the server effect.
        origin: u16,
    },
    /// A count drop and matching consume line proved a strange-fruit effect.
    ProvenFruit {
        /// Tick that owns the server effect.
        origin: u16,
    },
    /// The owner observed a later game tick without a stronger poison event.
    Tick {
        /// Current session tick.
        tick: u16,
    },
    /// The owner observed a busy modal while normal timers could not run.
    TimerPaused {
        /// Tick of the observed busy frame.
        tick: u16,
    },
    /// The owner observed zero hitpoints.
    DeathObserved,
    /// The owner observed the local player after respawn.
    RespawnObserved,
}

/// Reducer state and session-only evidence.
///
/// This value performs no observation, I/O, clock reads, or host operations.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PoisonMemory {
    /// The current reduced poison state.
    pub state: PoisonState,
    /// An unsupported mark invalidated poison inference for this session.
    pub session_invalid: bool,
    /// The owner observed death and awaits a respawn observation.
    pub death_seen: bool,
}

impl PoisonMemory {
    /// Create reducer state from a poison fact.
    pub const fn from_state(state: PoisonState) -> Self {
        Self {
            state,
            session_invalid: false,
            death_seen: false,
        }
    }

    /// A hitmark event: record poison onset, extend it, or fail closed.
    fn apply_hitmark(&mut self, event: PoisonEvent) {
        match event {
            PoisonEvent::Hitmark {
                kind: 2,
                value,
                tick,
            } => {
                // A fire queues its damage before a drink can make poison
                // negative (poison.rs2:29-40). Player.ts:903-911 can defer that
                // queue behind a delay or modal. It cannot revoke the proven
                // immunity, but marks after its lower bound fail closed.
                if !self.session_invalid
                    && !matches!(
                        self.state,
                        PoisonState::Immune { until_lower } if !tick_after(tick, until_lower)
                    )
                {
                    self.state = PoisonState::Poisoned {
                        per_tick: value,
                        last_mark: tick,
                        hit_since_mark: false,
                    };
                }
            }
            PoisonEvent::Hitmark {
                kind: 0 | 1, tick, ..
            } if !self.session_invalid => match self.state {
                PoisonState::Poisoned {
                    per_tick,
                    last_mark,
                    ..
                } if tick_at_or_after(tick, last_mark) => {
                    self.state = PoisonState::Poisoned {
                        per_tick,
                        last_mark,
                        hit_since_mark: true,
                    };
                }
                PoisonState::Onset { since, q, .. } if tick_after(tick, since) => {
                    self.state = PoisonState::Onset {
                        since,
                        q,
                        hit_since_line: true,
                    };
                }
                _ => {}
            },
            PoisonEvent::Hitmark { kind: 0 | 1, .. } => {}
            PoisonEvent::Hitmark { tick, .. } => {
                self.state = PoisonState::Unknown { since: tick };
                self.session_invalid = true;
                self.death_seen = false;
            }
            _ => {}
        }
    }

    /// The server reported the player was poisoned: start an onset.
    fn apply_poison_chat(&mut self, event: PoisonEvent) {
        if let PoisonEvent::PoisonChat { tick } = event {
            if !self.session_invalid {
                self.state = PoisonState::Onset {
                    since: tick,
                    q: None,
                    hit_since_line: false,
                };
                self.death_seen = false;
            }
        }
    }

    /// The onset source-attribution window completed: record the pulse.
    fn apply_latch(&mut self, event: PoisonEvent) {
        if let PoisonEvent::LatchComplete { q } = event {
            if !self.session_invalid {
                if let PoisonState::Onset {
                    since,
                    q: None,
                    hit_since_line,
                } = self.state
                {
                    self.state = PoisonState::Onset {
                        since,
                        q: Some(q),
                        hit_since_line,
                    };
                }
            }
        }
    }

    /// A proven antipoison drink credits its immunity interval.
    fn apply_proven_drink(&mut self, event: PoisonEvent) {
        if let PoisonEvent::ProvenDrink { origin } = event {
            if !self.session_invalid {
                self.credit_immunity(ANTIPOISON_IMMUNITY_TICKS, origin);
            }
        }
    }

    /// A proven super-antipoison drink credits its immunity interval.
    fn apply_proven_super(&mut self, event: PoisonEvent) {
        if let PoisonEvent::ProvenSuperDrink { origin } = event {
            if !self.session_invalid {
                self.credit_immunity(SUPER_ANTIPOISON_IMMUNITY_TICKS, origin);
            }
        }
    }

    /// A proven strange fruit credits a zero lower bound.
    fn apply_proven_fruit(&mut self, event: PoisonEvent) {
        if let PoisonEvent::ProvenFruit { origin } = event {
            if !self.session_invalid {
                let existing = match self.state {
                    PoisonState::Immune { until_lower } => Some(until_lower),
                    _ => None,
                };
                self.state = PoisonState::Immune {
                    until_lower: ImmunityCredit::until_lower(0, origin, existing),
                };
                self.death_seen = false;
            }
        }
    }

    /// A later tick without a stronger poison event: advance or clear.
    fn apply_tick(&mut self, event: PoisonEvent) {
        if let PoisonEvent::Tick { tick } = event {
            if !self.session_invalid {
                match self.state {
                    PoisonState::Immune { until_lower } if tick_after(tick, until_lower) => {
                        self.state = PoisonState::Clear;
                    }
                    PoisonState::Poisoned {
                        per_tick,
                        last_mark,
                        hit_since_mark: false,
                    } => {
                        // Include every remaining damage timer, then the callback
                        // that sees zero and clears it (poison.rs2:20-30,72-75).
                        let clear_after = poison_math::post_mark_fires(per_tick)
                            .saturating_add(1)
                            .saturating_mul(POISON_PERIOD);
                        let clear_at = last_mark.wrapping_add(clear_after);
                        if tick_at_or_after(tick, clear_at) {
                            self.state = PoisonState::Clear;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// A busy modal while normal timers could not run: shift the poison anchor.
    fn apply_timer_paused(&mut self, event: PoisonEvent) {
        if let PoisonEvent::TimerPaused { tick } = event {
            if !self.session_invalid {
                if let PoisonState::Poisoned {
                    per_tick,
                    hit_since_mark,
                    ..
                } = self.state
                {
                    // Player.ts:821-831,953 blocks normal timers while busy.
                    // Content's largest single p_delay is 20 ticks
                    // (minigames/game_trawler/scripts/trawler_start.rs2:43 and
                    // minigames/game_trawler/scripts/trawler_win.rs2:49); poison.rs2:72-75 sets
                    // a 30-tick period, leaving 10 ticks of residual margin.
                    // An overdue timer may fire immediately when access returns.
                    self.state = PoisonState::Poisoned {
                        per_tick,
                        last_mark: tick.wrapping_add(1),
                        hit_since_mark,
                    };
                }
            }
        }
    }

    /// Death and respawn observations of the session.
    fn apply_session(&mut self, event: PoisonEvent) {
        match event {
            PoisonEvent::DeathObserved => self.death_seen = true,
            PoisonEvent::RespawnObserved if self.death_seen && !self.session_invalid => {
                self.state = PoisonState::Clear;
                self.death_seen = false;
            }
            PoisonEvent::RespawnObserved => {}
            _ => {}
        }
    }

    fn credit_immunity(&mut self, credit: u16, origin: u16) {
        let existing = match self.state {
            PoisonState::Immune { until_lower } => Some(until_lower),
            _ => None,
        };
        self.state = PoisonState::Immune {
            until_lower: ImmunityCredit::until_lower(credit, origin, existing),
        };
        self.death_seen = false;
    }

    /// Apply one explicit event to the current poison memory.
    ///
    /// Silence leaves a known reserve intact until its conservative timer
    /// window expires. A latch completion records a pulse only while an onset
    /// remains unlatched.
    pub fn transition(mut self, event: PoisonEvent) -> Self {
        match event {
            PoisonEvent::None => {}
            PoisonEvent::Hitmark { .. } => self.apply_hitmark(event),
            PoisonEvent::PoisonChat { .. } => self.apply_poison_chat(event),
            PoisonEvent::LatchComplete { .. } => self.apply_latch(event),
            PoisonEvent::ProvenDrink { .. } => self.apply_proven_drink(event),
            PoisonEvent::ProvenSuperDrink { .. } => self.apply_proven_super(event),
            PoisonEvent::ProvenFruit { .. } => self.apply_proven_fruit(event),
            PoisonEvent::Tick { .. } => self.apply_tick(event),
            PoisonEvent::TimerPaused { .. } => self.apply_timer_paused(event),
            PoisonEvent::DeathObserved | PoisonEvent::RespawnObserved => self.apply_session(event),
        }
        self
    }
}
/// A lower-bound immunity interval earned by a proven cure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImmunityCredit;

impl ImmunityCredit {
    /// Return the later of the existing lower bound and `origin + credit`.
    pub const fn until_lower(credit: u16, origin: u16, existing: Option<u16>) -> u16 {
        let proposed = origin.wrapping_add(credit);
        match existing {
            Some(current) if tick_after(current, proposed) => current,
            _ => proposed,
        }
    }
}

/// The caller's current poison-exposure evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// No threat row can currently poison the player.
    None,
    /// Every live row is a selected poison-capable melee or ranged NPC.
    Attributable {
        /// Greatest poison pulse among all live rows.
        max_pulse: u8,
    },
    /// The caller cannot prove the source set is complete and poison-safe.
    Unknown,
}

/// Conservative poison damage and timing outlook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoisonOutlook {
    /// Maximum remaining poison damage.
    pub total: u16,
    /// Maximum number of future poison fires, saturated at `u8::MAX`.
    pub fires: u8,
    /// Next expected poison-fire tick, for display only.
    pub next_fire_at: u16,
    /// Maximum damage pulse at the next fire.
    pub per_fire_now: u8,
    /// Whether the onset source-attribution window remains open.
    pub pending: bool,
}

/// Pure, saturating worst-case poison arithmetic.
pub mod poison_math {
    use super::{tick_before, Exposure, PoisonOutlook, PoisonState, POISON_PERIOD};

    /// Return the conservative remaining poison outlook.
    pub fn remaining(
        state: PoisonState,
        exposure: Exposure,
        now: u16,
        q_unknown: u8,
    ) -> PoisonOutlook {
        let empty = PoisonOutlook {
            total: 0,
            fires: 0,
            next_fire_at: now,
            per_fire_now: 0,
            pending: false,
        };
        match state {
            PoisonState::Unknown { .. } | PoisonState::Clear | PoisonState::Immune { .. } => empty,
            PoisonState::Poisoned {
                per_tick,
                last_mark,
                hit_since_mark,
            } => {
                let widened = hit_since_mark || exposure == Exposure::Unknown;
                let marked_total = post_mark_total(per_tick);
                let unknown_total = unknown_total(q_unknown);
                let total = if widened {
                    marked_total.max(unknown_total)
                } else {
                    marked_total
                };
                let marked_fires = saturating_u8(post_mark_fires(per_tick));
                let unknown_fires = unknown_fires(q_unknown);
                let fires = if widened {
                    marked_fires.max(unknown_fires)
                } else {
                    marked_fires
                };
                let per_fire_now = if widened {
                    per_tick.max(q_unknown)
                } else {
                    per_tick
                };
                let next = last_mark.wrapping_add(POISON_PERIOD);
                PoisonOutlook {
                    total,
                    fires,
                    next_fire_at: if tick_before(now, next) { next } else { now },
                    per_fire_now,
                    pending: false,
                }
            }
            PoisonState::Onset {
                since,
                q,
                hit_since_line,
            } => {
                let widened = hit_since_line || exposure == Exposure::Unknown || q.is_none();
                let q_effective = if widened {
                    q_unknown
                } else {
                    q.unwrap_or(q_unknown)
                };
                PoisonOutlook {
                    total: unknown_total(q_effective),
                    fires: unknown_fires(q_effective),
                    next_fire_at: since.wrapping_add(POISON_PERIOD),
                    per_fire_now: q_effective,
                    pending: q.is_none(),
                }
            }
        }
    }

    fn post_mark_total(pulse: u8) -> u16 {
        let severity = u32::from(pulse) * 5;
        let damage = r0(severity.saturating_sub(1));
        saturating_u16(damage)
    }

    fn unknown_total(pulse: u8) -> u16 {
        saturating_u16(r0(u32::from(pulse) * 5))
    }

    pub(super) fn post_mark_fires(pulse: u8) -> u16 {
        let fires = u16::from(pulse) * 5;
        fires.saturating_sub(1)
    }

    fn unknown_fires(pulse: u8) -> u8 {
        saturating_u8(u16::from(pulse) * 5)
    }

    fn r0(severity: u32) -> u32 {
        let full = severity / 5;
        let remainder = severity % 5;
        5 * full * (full + 1) / 2 + remainder * (full + 1)
    }

    fn saturating_u16(value: u32) -> u16 {
        if value > u32::from(u16::MAX) {
            u16::MAX
        } else {
            value as u16
        }
    }

    fn saturating_u8(value: u16) -> u8 {
        if value > u16::from(u8::MAX) {
            u8::MAX
        } else {
            value as u8
        }
    }
}

const fn tick_after(tick: u16, boundary: u16) -> bool {
    let elapsed = tick.wrapping_sub(boundary);
    elapsed != 0 && elapsed < 0x8000
}

fn tick_at_or_after(tick: u16, boundary: u16) -> bool {
    let elapsed = tick.wrapping_sub(boundary);
    elapsed < 0x8000
}

fn tick_before(tick: u16, boundary: u16) -> bool {
    let elapsed = tick.wrapping_sub(boundary);
    elapsed >= 0x8000
}
