#[cfg(test)]
use std::sync::{Condvar, LazyLock, Mutex, Weak};
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
pub(crate) struct DispatchBarrier {
    entered: (Mutex<bool>, Condvar),
    release: (Mutex<bool>, Condvar),
    target: Mutex<Option<std::thread::ThreadId>>,
}

#[cfg(test)]
impl DispatchBarrier {
    fn wait_release(&self) {
        let (lock, signal) = &self.release;
        let (released, timeout) = signal
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |released| {
                !*released
            })
            .unwrap();
        assert!(
            *released && !timeout.timed_out(),
            "dispatch barrier was not released"
        );
    }

    fn enter(&self) {
        if *self.target.lock().unwrap() != Some(std::thread::current().id()) {
            return;
        }
        let (lock, signal) = &self.entered;
        *lock.lock().unwrap() = true;
        signal.notify_all();
        self.wait_release();
    }
}

#[cfg(test)]
static DISPATCH_BARRIERS: LazyLock<Mutex<Vec<Weak<DispatchBarrier>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
pub(super) fn wait_dispatch_barrier() {
    let barriers = {
        let mut registered = DISPATCH_BARRIERS.lock().unwrap();
        let live: Vec<_> = registered.iter().filter_map(Weak::upgrade).collect();
        registered.retain(|barrier| barrier.strong_count() != 0);
        live
    };
    for barrier in barriers {
        barrier.enter();
    }
}

#[cfg(test)]
type OrderedDispatchHook = Box<dyn FnOnce(&script::native::HostAuthority)>;

#[cfg(test)]
std::thread_local! {
    static ORDERED_DISPATCH_HOOK: std::cell::RefCell<Option<OrderedDispatchHook>> =
        const { std::cell::RefCell::new(None) };
    pub(super) static DELAY_ORDERED_DRAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(super) fn run_ordered_dispatch_hook(authority: &script::native::HostAuthority) {
    let hook = ORDERED_DISPATCH_HOOK.with(|cell| cell.borrow_mut().take());
    if let Some(hook) = hook {
        hook(authority);
    }
}
