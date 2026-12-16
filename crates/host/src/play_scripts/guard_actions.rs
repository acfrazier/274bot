//! Test-support observer registry for antipoison Drinks accepted by the
//! native host walk guard. Every item here is gated on `test-support` by the
//! module declaration in `play_scripts.rs`.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use api::snapshot::GameSnapshot;
use script::combat::{tables::PotionKind, GuardOp};

type GuardActionEvents = Arc<parking_lot::Mutex<Vec<GuardDrinkAction>>>;

static GUARD_ACTION_OBSERVERS: LazyLock<parking_lot::Mutex<HashMap<String, GuardActionEvents>>> =
    LazyLock::new(Default::default);

fn guard_action_observers() -> &'static parking_lot::Mutex<HashMap<String, GuardActionEvents>> {
    &GUARD_ACTION_OBSERVERS
}

/// One accepted antipoison Drink emitted by the native host walk guard.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct GuardDrinkAction {
    /// Snapshot tick for the accepted action.
    pub snapshot_tick: u32,
    /// Potion name that the guard sent.
    pub item_name: String,
}

/// Scoped reader for accepted host guard antipoison Drink actions.
pub struct GuardActionObserver {
    account: String,
    actions: GuardActionEvents,
}

impl GuardActionObserver {
    /// Read the actions captured for this observer's account.
    pub fn actions(&self) -> Vec<GuardDrinkAction> {
        self.actions.lock().clone()
    }
}

impl Drop for GuardActionObserver {
    fn drop(&mut self) {
        let mut observers = guard_action_observers().lock();
        if observers
            .get(&self.account)
            .is_some_and(|actions| Arc::ptr_eq(actions, &self.actions))
        {
            observers.remove(&self.account);
        }
    }
}

/// Observe accepted host guard antipoison Drinks for one account in tests.
pub fn register_guard_action_observer_for_test(account: &str) -> GuardActionObserver {
    let actions = Arc::new(parking_lot::Mutex::new(Vec::new()));
    guard_action_observers()
        .lock()
        .insert(account.to_owned(), Arc::clone(&actions));
    GuardActionObserver {
        account: account.to_owned(),
        actions,
    }
}

/// Record an accepted antipoison Drink from the host walk guard in tests.
pub(crate) fn notify_guard_action_for_test(account: &str, snapshot: &GameSnapshot, op: &GuardOp) {
    let GuardOp::Drink {
        name,
        kind: PotionKind::Antipoison | PotionKind::SuperAntipoison,
    } = op
    else {
        return;
    };
    let observer = guard_action_observers().lock().get(account).cloned();
    if let Some(observer) = observer {
        observer.lock().push(GuardDrinkAction {
            snapshot_tick: snapshot.tick(),
            item_name: name.to_string(),
        });
    }
}
