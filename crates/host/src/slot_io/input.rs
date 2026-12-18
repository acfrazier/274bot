use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use super::script_mouse::MouseState;
use api::native_input::NativeInputAuthority;
use client_adapter::client_types::{GameShell, APPLET_H, APPLET_W};

pub enum InputEv {
    Move { x: i32, y: i32 },
    Down { button: i32, x: i32, y: i32 },
    Up,
    Key { down: bool, ch: i32 },
}

pub fn map_image_to_applet(
    local_x: f32,
    local_y: f32,
    image_w: f32,
    image_h: f32,
) -> Option<(i32, i32)> {
    if image_w <= 0.0 || image_h <= 0.0 {
        return None;
    }
    if local_x < 0.0 || local_y < 0.0 || local_x > image_w || local_y > image_h {
        return None;
    }
    let x = ((local_x / image_w) * APPLET_W as f32).floor() as i32;
    let y = ((local_y / image_h) * APPLET_H as f32).floor() as i32;
    let x = x.clamp(0, APPLET_W - 1);
    let y = y.clamp(0, APPLET_H - 1);
    Some((x, y))
}

/// Who owns `GameShell` click/held bits. User and Script never share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseOwner {
    None,
    User,
    Script { generation: u64, seq: u64 },
}

/// Ownership of one held key. User and script state never share a bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOwner {
    None,
    User,
    Script { ticket: u64 },
}

/// A winning human left-click's movement intent, not proof of a sent packet.
/// Classified against the displayed client state before mainloop changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ManualMoveIntent {
    Viewport,
    WorldMenu,
    Minimap,
}

impl ManualMoveIntent {
    pub(super) fn classify(client: &client_adapter::Client, owner: MouseOwner) -> Option<Self> {
        if owner != MouseOwner::User
            || !client.ingame()
            || client.input_shell().mouse_click_button != 1
        {
            return None;
        }
        let shell = client.input_shell();
        let (x, y) = (shell.mouse_click_x, shell.mouse_click_y);
        if client.minimap_state() == 0 && client_adapter::Client::minimap_hit(x, y).is_some() {
            return Some(Self::Minimap);
        }
        if client.main_modal_id() != -1 {
            return None;
        }
        if client.is_menu_open() {
            return Self::classify_menu(client, x, y);
        }
        client_adapter::Client::world_viewport_hit(x, y).then_some(Self::Viewport)
    }

    fn classify_menu(client: &client_adapter::Client, x: i32, y: i32) -> Option<Self> {
        use client_adapter::client_types::MiniMenuAction;
        if client.menu_area() != 0 {
            return None;
        }
        let row = client.menu_option_at(x, y)?;
        let mut action = client.menu_action(row as usize)?;
        if action >= MiniMenuAction::_PRIORITY {
            action -= MiniMenuAction::_PRIORITY;
        }
        if matches!(
            action,
            MiniMenuAction::CANCEL
                | MiniMenuAction::OP_LOC6
                | MiniMenuAction::OP_NPC6
                | MiniMenuAction::OP_OBJ6
        ) {
            return None;
        }
        Some(Self::WorldMenu)
    }
}

pub(super) struct UserInput {
    rx: Option<Receiver<InputEv>>,
    queued: VecDeque<InputEv>,
    keyboard_enabled: bool,
    release_pending: bool,
    key_release_pending: bool,
    /// Keys this user channel applied. The release latch must not clear
    /// `key_held` bits set with `GameShell::apply_key` outside `SlotInput`.
    pub(super) held_keys: [bool; 128],
    pub(super) script_key: Option<(u64, i32)>,
    pub(super) user_key_down: u128,
}

impl UserInput {
    /// A detach survives receiver replacement and disable/re-enable before
    /// the consumer runs. Buffered presses belong to the detached input.
    fn detach(&mut self) {
        self.release_pending = true;
        self.key_release_pending = false;
        self.queued.clear();
        if let Some(rx) = &self.rx {
            while rx.try_recv().is_ok() {}
        }
    }

    /// Keyboard focus detachment: release held user keys and drop buffered
    /// key events without draining mouse click-through or touching mouse holds.
    fn detach_keyboard(&mut self) {
        self.key_release_pending = true;
        self.queued.retain(|ev| !matches!(ev, InputEv::Key { .. }));
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                if !matches!(ev, InputEv::Key { .. }) {
                    self.queued.push_back(ev);
                }
            }
        }
    }

    fn next_ev(&mut self) -> Option<InputEv> {
        if let Some(ev) = self.queued.pop_front() {
            return Some(ev);
        }
        self.rx.as_ref()?.try_recv().ok()
    }

    fn note_key(&mut self, ch: i32, down: bool) {
        if ch > 0 && ch < 128 {
            self.held_keys[ch as usize] = down;
            if down {
                self.user_key_down |= 1_u128 << ch;
            }
        }
    }

    fn release_held_keys(&mut self, shell: &mut GameShell) {
        for (ch, held) in self.held_keys.iter_mut().enumerate().skip(1) {
            if *held {
                if !self.script_key.is_some_and(|(_, key)| key == ch as i32) {
                    shell.apply_key(false, 0, ch as i32);
                }
                *held = false;
            }
        }
    }
}

pub struct SlotInput {
    enabled: AtomicBool,
    rx_generation: AtomicU64,
    /// 50 fps frame-cadence latch: the panel's sidecar-50 pref sets this
    /// so a draw-on wall/grid member stays on the 20 ms loop and paints
    /// every tick (host-side; the old `SlotLoop::full_rate` stub moved
    /// here so the panel can reach it).
    full_rate: AtomicBool,
    render_focused: AtomicBool,
    /// Per-slot CpuPix3D (else GPU). Applied when the slot lazily builds
    /// its `Renderer` — flipping it on a live slot drops + reattaches the
    /// head (the `Client` and its socket stay up).
    prefer_cpu: AtomicBool,
    /// Serializes detach/replace with applying user input to the shell.
    pub(super) rx: Mutex<UserInput>,
    /// SlotScript publishes/revokes; consume holds this across latch.
    /// Lock order: authority, then [`Self::rx`], then [`Self::mouse`].
    pub(super) authority: Arc<NativeInputAuthority>,
    pub(super) mouse: Mutex<MouseState>,
    /// Guardian / `!up` gate set by the slot thread before consume.
    /// Default true so capture-off catalog slots still consume script mouse.
    pub(super) host_consume_allowed: AtomicBool,
    pub(crate) input_observation: crate::input_observation::InputObservation,
}

impl SlotInput {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            enabled: AtomicBool::new(false),
            rx_generation: AtomicU64::new(0),
            full_rate: AtomicBool::new(false),
            render_focused: AtomicBool::new(false),
            prefer_cpu: AtomicBool::new(false),
            rx: Mutex::new(UserInput {
                rx: None,
                queued: VecDeque::new(),
                keyboard_enabled: true,
                release_pending: false,
                key_release_pending: false,
                held_keys: [false; 128],
                script_key: None,
                user_key_down: 0,
            }),
            authority: NativeInputAuthority::new(),
            mouse: Mutex::new(MouseState::new()),
            host_consume_allowed: AtomicBool::new(true),
            input_observation: Default::default(),
        })
    }

    pub fn authority(&self) -> Arc<NativeInputAuthority> {
        Arc::clone(&self.authority)
    }

    /// Monotonic generation of the active user input receiver attachment.
    pub fn rx_generation(&self) -> u64 {
        self.rx_generation.load(Ordering::Relaxed)
    }

    fn detach_user(&self, user: &mut UserInput) {
        user.detach();
        self.rx_generation.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_host_consume_allowed(&self, on: bool) {
        self.host_consume_allowed.store(on, Ordering::Release);
    }
    pub fn set_enabled(&self, on: bool) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if !on || !self.enabled.load(Ordering::Relaxed) {
            self.detach_user(&mut user);
        }
        self.enabled.store(on, Ordering::Relaxed);
    }
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Panel/window keyboard focus is independent of mouse click-through.
    /// Losing it detaches outstanding user holds; new mouse input still
    /// works while new keys are gated. No queued synthetic ups are needed.
    /// Re-enable latches that release without discarding undrained click-through.
    pub fn set_keyboard_enabled(&self, on: bool) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if user.keyboard_enabled != on {
            user.detach_keyboard();
            user.keyboard_enabled = on;
        }
    }
    pub fn set_full_rate(&self, on: bool) {
        self.full_rate.store(on, Ordering::Relaxed);
    }
    pub fn full_rate(&self) -> bool {
        self.full_rate.load(Ordering::Relaxed)
    }
    /// The actual Game-pane focus, independent of render cadence.
    pub fn set_render_focused(&self, on: bool) {
        self.render_focused.store(on, Ordering::Relaxed);
    }
    pub fn render_focused(&self) -> bool {
        self.render_focused.load(Ordering::Relaxed)
    }
    pub fn set_prefer_cpu(&self, on: bool) {
        self.prefer_cpu.store(on, Ordering::Relaxed);
    }
    pub fn prefer_cpu(&self) -> bool {
        self.prefer_cpu.load(Ordering::Relaxed)
    }
    /// Replace the user receiver. Releases keys this channel held and does
    /// not re-press a key the operator is still holding.
    pub fn connect_rx(&self, rx: Receiver<InputEv>) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        self.detach_user(&mut user);
        user.rx = Some(rx);
    }
    pub fn disconnect_rx(&self) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        self.detach_user(&mut user);
        user.rx = None;
    }
    pub fn drain(&self, shell: &mut GameShell) {
        self.drain_user(shell);
    }

    pub(super) fn drain_user(&self, shell: &mut GameShell) {
        self.apply_user(shell, false);
    }

    fn release_user_mouse(shell: &mut GameShell, mouse: &mut MouseState) {
        if mouse.held == MouseOwner::User {
            shell.apply_mouse_up();
            mouse.held = MouseOwner::None;
        }
    }

    fn apply_pending_releases(
        shell: &mut GameShell,
        user: &mut UserInput,
        mouse: &mut MouseState,
        discard: bool,
    ) {
        if user.release_pending {
            user.release_held_keys(shell);
            Self::release_user_mouse(shell, mouse);
            if mouse.pending == MouseOwner::User {
                shell.clear_unlatched_click();
                mouse.pending = MouseOwner::None;
            }
            user.release_pending = false;
            user.key_release_pending = false;
        } else if user.key_release_pending {
            user.release_held_keys(shell);
            user.key_release_pending = false;
        }
        if discard && mouse.pending == MouseOwner::User {
            shell.clear_unlatched_click();
            mouse.pending = MouseOwner::None;
        }
    }

    fn apply_user(&self, shell: &mut GameShell, discard: bool) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        Self::apply_pending_releases(shell, &mut user, &mut mouse, discard);
        let enabled = !discard && self.enabled.load(Ordering::Relaxed);
        while let Some(ev) = user.next_ev() {
            if enabled && mouse.pending == MouseOwner::User && matches!(ev, InputEv::Down { .. }) {
                user.queued.push_front(ev);
                break;
            }
            self.apply_input_ev(shell, &mut user, &mut mouse, enabled, ev);
        }
    }

    fn apply_input_ev(
        &self,
        shell: &mut GameShell,
        user: &mut UserInput,
        mouse: &mut MouseState,
        enabled: bool,
        ev: InputEv,
    ) {
        match ev {
            InputEv::Move { x, y } if enabled => shell.apply_mouse_move(x, y),
            InputEv::Down { button, x, y } if enabled => {
                self.foreign_local_input();
                shell.apply_mouse_down(button, x, y);
                mouse.held = MouseOwner::User;
                mouse.pending = MouseOwner::User;
            }
            InputEv::Up => Self::release_user_mouse(shell, mouse),
            InputEv::Key { down, ch } if !down || (enabled && user.keyboard_enabled) => {
                if down {
                    self.foreign_local_input();
                }
                if down
                    || user.held_keys.get(ch as usize).copied().unwrap_or(false)
                    || !user.script_key.is_some_and(|(_, key)| key == ch)
                {
                    shell.apply_key(down, 0, ch);
                }
                user.note_key(ch, down);
            }
            InputEv::Move { .. } | InputEv::Down { .. } | InputEv::Key { .. } => {}
        }
    }

    /// Drop user input buffered during a login wait/handshake so presses
    /// cannot act on the next title. Apply releases and any pending detach
    /// through the same consumer path as ordinary frames.
    pub fn discard_user(&self, shell: &mut GameShell) {
        self.apply_user(shell, true);
    }
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
