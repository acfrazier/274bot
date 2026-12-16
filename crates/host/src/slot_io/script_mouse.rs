use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::input::{KeyOwner, ManualMoveIntent, MouseOwner, SlotInput};
use api::native_input::NativeInputPermit;
use client_adapter::client_types::{GameShell, APPLET_H, APPLET_W};

pub(super) struct ScriptMouseEv {
    pub(super) generation: u64,
    pub(super) seq: u64,
    pub(super) down: bool,
    pub(super) button: i32,
    pub(super) x: i32,
    pub(super) y: i32,
}

#[derive(Clone, Copy)]
pub(super) struct ScriptMouseGesture {
    pub(super) generation: u64,
    pub(super) seq: u64,
}

pub(super) struct MouseState {
    pub(super) q: VecDeque<ScriptMouseEv>,
    pub(super) gestures: VecDeque<ScriptMouseGesture>,
    pub(super) next_seq: u64,
    pub(super) held: MouseOwner,
    pub(super) pending: MouseOwner,
    pub(super) overflow: bool,
    pub(super) manual_move_intent: Option<ManualMoveIntent>,
}

impl MouseState {
    pub(super) fn new() -> Self {
        Self {
            q: VecDeque::new(),
            gestures: VecDeque::new(),
            next_seq: 0,
            held: MouseOwner::None,
            pending: MouseOwner::None,
            overflow: false,
            manual_move_intent: None,
        }
    }
}

/// Total pending script-mouse events per slot (not per isolate batch).
const SCRIPT_MOUSE_QUEUE_CAP: usize = 32;

fn release_script_mouse(shell: &mut GameShell, mouse: &mut MouseState) {
    if matches!(mouse.held, MouseOwner::Script { .. }) {
        shell.apply_mouse_up();
        mouse.held = MouseOwner::None;
    }
    if matches!(mouse.pending, MouseOwner::Script { .. }) {
        shell.clear_unlatched_click();
        mouse.pending = MouseOwner::None;
    }
}

impl SlotInput {
    /// Map frozen/script client coordinates onto applet pixels.
    /// Refuses non-finite, negative, outside, and non-left buttons.
    /// DOM 0/1 → Java button 1. Does not truncate before the bounds check.
    pub fn map_script_mouse(x: f64, y: f64, button: i32) -> Option<(i32, i32, i32)> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if button != 0 && button != 1 {
            return None;
        }
        if x < 0.0 || y < 0.0 || x > f64::from(APPLET_W) || y > f64::from(APPLET_H) {
            return None;
        }
        let ax = x.floor() as i32;
        let ay = y.floor() as i32;
        if !(0..APPLET_W).contains(&ax) || !(0..APPLET_H).contains(&ay) {
            return None;
        }
        Some((ax, ay, 1))
    }

    pub fn enqueue_script_mouse(&self, down: bool, x: f64, y: f64, button: i32) {
        let identity = self.authority.lock().identity();
        self.enqueue_script_mouse_at(identity, down, x, y, button);
    }

    /// Enqueue a mouse event that already carries its production identity.
    /// Does not restamp the live permit onto stale work.
    pub fn enqueue_script_mouse_at(&self, identity: u64, down: bool, x: f64, y: f64, button: i32) {
        let permit = self.authority.lock();
        let Some((ax, ay, java_btn)) = Self::map_script_mouse(x, y, button) else {
            return;
        };
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        let pair = if down {
            Self::enqueue_down_gesture(&permit, identity, &mut mouse)
        } else {
            Self::take_script_gesture(&permit, identity, &mut mouse)
        };
        let Some(pair) = pair else {
            return;
        };
        if mouse.q.len() >= SCRIPT_MOUSE_QUEUE_CAP {
            mouse.overflow = true;
            mouse.q.clear();
            mouse.gestures.clear();
            return;
        }
        mouse.q.push_back(ScriptMouseEv {
            generation: pair.generation,
            seq: pair.seq,
            down,
            button: java_btn,
            x: ax,
            y: ay,
        });
    }

    fn enqueue_down_gesture(
        permit: &NativeInputPermit,
        identity: u64,
        mouse: &mut MouseState,
    ) -> Option<ScriptMouseGesture> {
        if !permit.eligible() || identity != permit.identity() {
            return None;
        }
        if mouse.gestures.len() >= SCRIPT_MOUSE_QUEUE_CAP {
            mouse.overflow = true;
            mouse.q.clear();
            mouse.gestures.clear();
            return None;
        }
        let pair = ScriptMouseGesture {
            generation: identity,
            seq: mouse.next_seq,
        };
        mouse.next_seq = mouse.next_seq.wrapping_add(1);
        mouse.gestures.push_back(pair);
        Some(pair)
    }

    fn take_script_gesture(
        permit: &NativeInputPermit,
        identity: u64,
        mouse: &mut MouseState,
    ) -> Option<ScriptMouseGesture> {
        let pos = mouse
            .gestures
            .iter()
            .position(|pair| pair.generation == identity)?;
        let pair = mouse.gestures.remove(pos).expect("mouse gesture position");
        if !permit.eligible() || identity != permit.identity() {
            return None;
        }
        Some(pair)
    }

    /// User drain, script consume, latch. Holds the authority mutex across
    /// apply + latch and returns the winning click owner, not the held owner.
    pub fn consume_native_frame(&self, shell: &mut GameShell) -> MouseOwner {
        let mut permit = self.authority.lock();
        self.drain_user(shell);
        self.consume_script_key(shell, &mut permit, Instant::now());
        self.consume_script_mouse(shell, &permit);
        shell.latch_click();
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        let owner = mouse.pending;
        mouse.pending = MouseOwner::None;
        mouse.manual_move_intent = None;
        owner
    }

    pub(crate) fn classify_manual_move_intent(
        &self,
        client: &client_adapter::Client,
        owner: MouseOwner,
    ) {
        if let Some(intent) = ManualMoveIntent::classify(client, owner) {
            self.mouse
                .lock()
                .expect("user mouse state lock is never poisoned")
                .manual_move_intent = Some(intent);
        }
    }

    /// Take the pre-mainloop click fact once, before frontend and script follow.
    /// A subsequent native frame replaces an untaken fact rather than replaying it.
    pub fn take_manual_move_intent(&self) -> Option<ManualMoveIntent> {
        self.mouse
            .lock()
            .expect("user mouse state lock is never poisoned")
            .manual_move_intent
            .take()
    }

    pub(super) fn consume_script_key(
        &self,
        shell: &mut GameShell,
        permit: &mut NativeInputPermit,
        now: Instant,
    ) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if permit.pending_key().is_some_and(|(_, key)| {
            let ch = key.shell_char();
            user.held_keys[ch as usize] || user.user_key_down & (1_u128 << ch) != 0
        }) {
            permit.cancel_keys();
        }
        user.user_key_down = 0;
        let next = permit.consume_key(now, self.host_consume_allowed.load(Ordering::Acquire));
        let next = next.map(|(ticket, key)| (ticket, key.shell_char()));
        if user.script_key != next {
            if let Some((_, ch)) = user.script_key.take() {
                if !user.held_keys[ch as usize] {
                    shell.apply_key(false, 0, ch);
                }
            }
            if let Some((_, ch)) = next {
                self.foreign_local_input();
                shell.apply_key(true, 0, ch);
            }
            user.script_key = next;
        }
    }

    fn consume_script_mouse(&self, shell: &mut GameShell, permit: &NativeInputPermit) {
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        let host_ok = self.host_consume_allowed.load(Ordering::Acquire);
        let script_ok = permit.eligible() && host_ok;

        if mouse.overflow {
            release_script_mouse(shell, &mut mouse);
            mouse.q.clear();
            mouse.overflow = false;
            if !script_ok {
                return;
            }
        }

        if !script_ok {
            release_script_mouse(shell, &mut mouse);
            mouse.q.clear();
            return;
        }

        let live = permit.identity();
        if let MouseOwner::Script { generation, .. } = mouse.held {
            if generation != live {
                release_script_mouse(shell, &mut mouse);
            }
        }
        mouse.q.retain(|ev| ev.generation == live);

        let pending: Vec<ScriptMouseEv> = mouse.q.drain(..).collect();
        for ev in pending {
            self.replay_script_event(shell, &mut mouse, ev);
        }
    }

    fn replay_script_event(
        &self,
        shell: &mut GameShell,
        mouse: &mut MouseState,
        ev: ScriptMouseEv,
    ) {
        if ev.down {
            if mouse.pending != MouseOwner::None || matches!(mouse.held, MouseOwner::User) {
                return;
            }
            self.foreign_local_input();
            shell.apply_mouse_down(ev.button, ev.x, ev.y);
            let owner = MouseOwner::Script {
                generation: ev.generation,
                seq: ev.seq,
            };
            mouse.held = owner;
            mouse.pending = owner;
        } else if matches!(
            mouse.held,
            MouseOwner::Script { generation, seq }
                if generation == ev.generation && seq == ev.seq
        ) {
            shell.apply_mouse_up();
            mouse.held = MouseOwner::None;
        }
    }

    /// Current physical-input owner, without allocating an observer.
    pub fn key_owner(&self, ch: i32) -> KeyOwner {
        let user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if user.held_keys.get(ch as usize).copied().unwrap_or(false) {
            KeyOwner::User
        } else if let Some((ticket, _)) = user.script_key.filter(|(_, key)| *key == ch) {
            KeyOwner::Script { ticket }
        } else {
            KeyOwner::None
        }
    }

    /// Session teardown releases keys through the same ownership rules.
    pub fn cancel_native_keys(&self, shell: &mut GameShell) {
        let mut permit = self.authority.lock();
        permit.cancel_keys();
        self.consume_script_key(shell, &mut permit, Instant::now());
    }

    pub(crate) fn key_input_active(&self) -> bool {
        self.authority.lock().pending_key().is_some()
            || self
                .rx
                .lock()
                .expect("user input queue lock is never poisoned")
                .script_key
                .is_some()
    }
}
