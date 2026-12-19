//! GameShell timing machine, ported from client-ts `src/client/GameShell.ts`
//! `run` (lines 125-227). DOM/canvas listeners are stripped; only the
//! ratio/count catch-up loop remains. `deltime` is 20 ms, not a 600 ms tick.

use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

pub struct GameShell {
    pub state: i32,
    pub deltime: i32,
    pub mindel: i32,
    pub fps: i32,
    /// Key-down flags, Java `GameShell.keyHeld` (`int[128]`); `tryMove` reads
    /// index 5 for the run flag in the walk packet.
    pub key_held: [i32; 128],
    /// Java `GameShell.mouseX`/`mouseY`; -1 while the pointer is off-canvas.
    pub mouse_x: i32,
    pub mouse_y: i32,
    pub focused: bool,
    /// Java `idleCycles`. Mouse/key entrypoints zero this; the 289 game loop
    /// emits IDLE_TIMER above 4500. Host input-class sends may zero it too.
    pub idle_cycles: u32,
    pub(crate) ground_trace: Option<super::ground_trace_289::GroundTrace>,
    pub(crate) mouse_samples:
        Option<std::sync::Arc<std::sync::Mutex<super::mouse_recorder_289::MouseSamples>>>,
    /// Java `GameShell.mouseButton`: 0 none, 1 left, 2 right.
    pub mouse_button: i32,
    /// Click latched each mainloop pass from `next_mouse_click_*`
    /// (GameShell.ts 186-190).
    pub mouse_click_button: i32,
    pub mouse_click_x: i32,
    pub mouse_click_y: i32,
    pub mouse_click_time: i64,
    next_mouse_click_time: i64,
    next_mouse_click_button: i32,
    next_mouse_click_x: i32,
    next_mouse_click_y: i32,
    /// Text/key ring, Java `GameShell.keyQueue` (`number[]`); the write index
    /// wraps with mask `0x7f`. `key_queue_read` is the TS
    /// `keyQueueReadPos`, caught up to the write pos after each mainloop
    /// pass (GameShell.ts 194) so `pollKey` sees only keys queued since.
    pub key_queue: [i32; 128],
    pub key_queue_write: usize,
    pub key_queue_read: usize,
    otim: [u64; 10],
    opos: usize,
    /// `pub(crate)` so `Client::run` can drive the catch-up loop itself.
    pub(crate) ratio: i32,
    delta: i32,
    pub(crate) count: i32,
}

impl Default for GameShell {
    fn default() -> Self {
        Self::new()
    }
}

impl GameShell {
    pub fn new() -> Self {
        GameShell {
            state: 0,
            deltime: 20,
            mindel: 1,
            fps: 0,
            key_held: [0; 128],
            mouse_x: -1,
            mouse_y: -1,
            focused: true,
            idle_cycles: 0,
            ground_trace: None,
            mouse_samples: None,
            mouse_button: 0,
            mouse_click_button: 0,
            mouse_click_x: -1,
            mouse_click_y: -1,
            mouse_click_time: 0,
            next_mouse_click_time: 0,
            next_mouse_click_button: 0,
            next_mouse_click_x: -1,
            next_mouse_click_y: -1,
            key_queue: [0; 128],
            key_queue_write: 0,
            key_queue_read: 0,
            otim: [Self::now_millis(); 10],
            opos: 0,
            ratio: 256,
            delta: 1,
            count: 0,
        }
    }

    /// Monotonic ms clock, standing in for `performance.now()`.
    fn now_millis() -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    pub fn set_framerate(&mut self, rate: i32) {
        self.deltime = 1000i32.checked_div(rate).unwrap_or(0);
    }

    /// Copy pending `next_mouse_click_*` onto `mouse_click_*` and clear the
    /// button, as `GameShell.run` does at the top of each mainloop pass
    /// (GameShell.ts 186-190).
    pub fn latch_click(&mut self) {
        self.mouse_click_button = self.next_mouse_click_button;
        self.mouse_click_x = self.next_mouse_click_x;
        self.mouse_click_y = self.next_mouse_click_y;
        self.mouse_click_time = self.next_mouse_click_time;
        self.next_mouse_click_button = 0;
    }

    /// Drop an unlatched click without promoting it through [`Self::latch_click`].
    /// Leaves `mouse_click_*` and the held button alone.
    pub fn clear_unlatched_click(&mut self) {
        self.next_mouse_click_button = 0;
    }

    /// Java `mouseDown`: set position/button and latch a click. Java buttons:
    /// 1 left, 2 right.
    pub fn apply_mouse_down(&mut self, button: i32, x: i32, y: i32) {
        if let Some(trace) = &mut self.ground_trace {
            trace.record_down(button, x, y);
        }
        self.idle_cycles = 0;
        // J274 GameShell.java:294-360 latches clicks separately from mouse motion.
        self.mouse_button = button;
        self.next_mouse_click_button = button;
        self.next_mouse_click_x = x;
        self.next_mouse_click_y = y;
        self.next_mouse_click_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
    }

    /// Java `mouseUp`: release the button.
    pub fn apply_mouse_up(&mut self) {
        self.idle_cycles = 0;
        self.mouse_button = 0;
    }

    /// Primary Applet_Sub1:536-550. Blur releases held keys, not queued text.
    pub fn apply_focus(&mut self, focused: bool) {
        self.focused = focused;
        if !focused {
            self.key_held.fill(0);
        }
    }

    /// Java `mouseMove`/`pointerEnter`: update the position only.
    pub fn apply_mouse_move(&mut self, x: i32, y: i32) {
        self.idle_cycles = 0;
        self.mouse_x = x;
        self.mouse_y = y;
        self.publish_mouse();
    }

    fn publish_mouse(&mut self) {
        let shared = self.mouse_samples.get_or_insert_with(Default::default);
        shared.lock().expect("mouse samples lock poisoned").position = (self.mouse_x, self.mouse_y);
    }

    /// One recorder observation. Window drivers normally use the scoped timer.
    pub fn sample_mouse(&mut self) {
        self.publish_mouse();
        if let Some(shared) = &self.mouse_samples {
            shared.lock().expect("mouse samples lock poisoned").sample();
        }
    }

    pub(crate) fn start_mouse_recorder(&mut self) -> Option<super::mouse_recorder_289::Recorder> {
        self.publish_mouse();
        self.mouse_samples
            .as_ref()
            .map(|shared| super::mouse_recorder_289::Recorder::start(shared.clone()))
    }

    /// Key down/up: set `key_held[ch]` = 1/0 for `ch` in 0..128, and on
    /// key-down enqueue `ch` into the `key_queue` ring when `ch > 4` (arrows
    /// are held-only), matching Java `GameShell.keyPressed`/`keyReleased`.
    pub fn apply_key(&mut self, down: bool, _java_code: i32, ch: i32) {
        self.idle_cycles = 0;
        if ch > 0 && ch < 128 {
            self.key_held[ch as usize] = if down { 1 } else { 0 };
        }
        if down && ch > 4 {
            self.key_queue[self.key_queue_write] = ch;
            self.key_queue_write = (self.key_queue_write + 1) & 0x7f;
        }
    }

    /// TS `GameShell.pollKey` (535): pop the next queued key, or -1 when the
    /// ring is drained. `run` catches the read pos up to the write pos after
    /// each mainloop pass, so a pass consumes only the keys queued since.
    pub fn poll_key(&mut self) -> i32 {
        if self.key_queue_write == self.key_queue_read {
            return -1;
        }
        let key = self.key_queue[self.key_queue_read];
        self.key_queue_read = (self.key_queue_read + 1) & 0x7f;
        key
    }

    /// Overridable mainloop hook; `Client` supplies the real body via `run`.
    pub fn mainloop(&mut self) {}

    /// Overridable mainredraw hook; `Client` supplies the real body via `run`.
    pub fn mainredraw(&mut self) {}

    /// Run one mainloop pass with the given hook.
    pub fn mainloop_count<F: FnMut(&mut Self)>(&mut self, mut hook: F) {
        hook(self);
    }

    /// One mainloop iteration plus ratio bookkeeping from `GameShell.run`.
    /// Test hook: never sleeps or redraws.
    pub fn pump_one<F: FnMut(&mut Self)>(&mut self, hook: F) {
        self.frame_bookkeeping();
        self.mainloop_count(hook);
        self.count += self.ratio;
    }

    /// Production loop: ratio/count catch-up from `GameShell.run` (125-227),
    /// sleeping `delta` ms between frames. `mainloop`/`mainredraw` are the
    /// `Client` overrides of the no-op hooks.
    pub fn run<F, G>(&mut self, mut mainloop: F, mut mainredraw: G)
    where
        F: FnMut(&mut Self),
        G: FnMut(&mut Self),
    {
        while self.state >= 0 {
            if self.state > 0 {
                self.state -= 1;
                if self.state == 0 {
                    self.shutdown();
                    return;
                }
            }

            let delta = self.begin_frame();
            if delta > 0 {
                thread::sleep(Duration::from_millis(delta as u64));
            }

            while self.count < 256 {
                mainloop(self);
                self.count += self.ratio;
            }
            self.count &= 0xff;
            self.end_frame();

            mainredraw(self);
        }

        if self.state == -1 {
            self.shutdown();
        }
    }

    /// Frame bookkeeping plus the sleep delta for the current frame. Drivers
    /// that run the machine themselves (`Client::run`) call this once per
    /// frame before sleeping; `run` uses it internally.
    pub fn begin_frame(&mut self) -> i32 {
        self.frame_bookkeeping();
        self.delta
    }

    /// FPS bookkeeping from `GameShell.run` (after the mainloop pass).
    pub fn end_frame(&mut self) {
        if self.deltime > 0 {
            self.fps = (self.ratio * 1000) / (self.deltime * 256);
        }
    }

    /// Java `shutdown()`: mark the machine stopped (`state = -2`).
    pub fn stop(&mut self) {
        self.shutdown();
    }

    /// Ratio/delta/otim bookkeeping from Java `GameShell.run` (164-188).
    fn frame_bookkeeping(&mut self) {
        self.frame_bookkeeping_at(Self::now_millis());
    }

    #[inline]
    fn frame_bookkeeping_at(&mut self, now: u64) {
        let last_ratio = self.ratio;
        let last_delta = self.delta;
        self.ratio = 300;
        self.delta = 1;

        let otime = self.otim[self.opos];
        let elapsed = now as i64 - otime as i64;
        if otime == 0 {
            self.ratio = last_ratio;
            self.delta = last_delta;
        } else if now > otime {
            self.ratio = ((self.deltime * 2560) as i64 / elapsed) as i32;
        }

        if self.ratio < 25 {
            self.ratio = 25;
        } else if self.ratio > 256 {
            self.ratio = 256;
            self.delta = (self.deltime as i64 - elapsed / 10) as i32;
        }
        // GameShell.java:178-180 caps the delta at deltime before the shift.
        if self.delta > self.deltime {
            self.delta = self.deltime;
        }

        self.otim[self.opos] = now;
        self.opos = (self.opos + 1) % 10;

        if self.delta > 1 {
            for slot in self.otim.iter_mut() {
                if *slot != 0 {
                    *slot += self.delta as u64;
                }
            }
        }

        if self.delta < self.mindel {
            self.delta = self.mindel;
        }
    }

    fn shutdown(&mut self) {
        self.state = -2;
    }
}

#[cfg(test)]
mod tests {
    use super::GameShell;

    #[test]
    fn frame_bookkeeping_uses_java_delta_formula_for_future_frame_time() {
        let mut shell = GameShell::new();
        shell.deltime = 20;
        shell.otim = [0; 10];
        shell.opos = 0;
        shell.otim[0] = 10_100;

        shell.frame_bookkeeping_at(10_000);

        assert_eq!(shell.ratio, 256);
        // GameShell.java:176 gives 20 - (10000 - 10100) / 10 = 30; :178-180 caps it at deltime.
        assert_eq!(shell.delta, 20);
        // The cap applies before the shift, so the stored slot moves by 20, not 30.
        assert_eq!(shell.otim[0], 10_000 + 20);
    }

    #[test]
    fn frame_bookkeeping_uses_full_frame_interval_for_ratio() {
        let mut shell = GameShell::new();
        shell.deltime = 20;
        shell.otim = [0; 10];
        shell.opos = 0;
        shell.otim[0] = 1;

        shell.frame_bookkeeping_at(4_294_967_298);

        assert_eq!(shell.ratio, 25);
    }
}
