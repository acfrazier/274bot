//! Operator `HOME` / `$RS2B0T` for `~/.274bot` paths.
//!
//! Unit tests must not `set_var("HOME")`. That is process-global: a
//! parallel test (or a panic before restore) rewrites the operator's
//! panel prefs, catalog path, JS store, settings, and loadouts.
//! [`IsolatedEnv`] pins those lookups to a unique scratch on **this
//! thread only** and restores on drop.
//!
//! Production home reads use a tiny local Windows `USERPROFILE` adapter
//! (same rules as `client::operator_home`) so this crate stays free of a
//! production `client` dependency.

use std::cell::RefCell;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

thread_local! {
    static HOME_OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static RS2B0T_OVERRIDE: RefCell<Option<Rs2b0tOverride>> = const { RefCell::new(None) };
    static THREAD_PIN: RefCell<Option<ThreadPin>> = const { RefCell::new(None) };
}

static SEQ: AtomicU64 = AtomicU64::new(0);

struct ThreadPin {
    dir: PathBuf,
    home: PathBuf,
}

impl Drop for ThreadPin {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Clone)]
enum Rs2b0tOverride {
    Cleared,
    Set(PathBuf),
}

/// Same shape as `client::operator_home` / `env::var("HOME")`. Kept local so
/// `script` does not take a production `client` dependency.
fn operator_home() -> Result<String, env::VarError> {
    operator_home_from(env::var("HOME"), || env::var("USERPROFILE"))
}

fn operator_home_from(
    home: Result<String, env::VarError>,
    userprofile: impl FnOnce() -> Result<String, env::VarError>,
) -> Result<String, env::VarError> {
    #[cfg(windows)]
    {
        match home {
            Ok(h) => Ok(h),
            Err(_) => userprofile(),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = userprofile;
        home
    }
}

/// `$HOME`, or this thread's [`IsolatedEnv`] scratch when a test pinned one.
/// On native Windows, falls back to `USERPROFILE` when `HOME` is unset.
pub fn bot_home() -> PathBuf {
    if let Some(home) = HOME_OVERRIDE.with(|c| c.borrow().clone()) {
        return home;
    }
    match operator_home() {
        Ok(h) if !h.is_empty() => PathBuf::from(h),
        _ => PathBuf::from("."),
    }
}

/// `$RS2B0T` when set and non-empty. A live [`IsolatedEnv`] starts cleared
/// so a unit test cannot inherit the operator catalog.
pub fn rs2b0t_env() -> Option<PathBuf> {
    match RS2B0T_OVERRIDE.with(|c| c.borrow().clone()) {
        Some(Rs2b0tOverride::Cleared) => return None,
        Some(Rs2b0tOverride::Set(p)) => return Some(p),
        None => {}
    }
    match std::env::var("RS2B0T") {
        Ok(v) if !v.is_empty() => Some(PathBuf::from(v)),
        _ => None,
    }
}

/// `{bot_home()}/.274bot/{name}`.
pub fn bot_file(name: &str) -> PathBuf {
    bot_home().join(".274bot").join(name)
}

/// Unique scratch `$HOME` (and optional `$RS2B0T`) for one test thread.
/// Drop restores the previous pin even on panic. Does **not** mutate the
/// process environment.
pub struct IsolatedEnv {
    pub dir: PathBuf,
    pub home: PathBuf,
    prev_home: Option<PathBuf>,
    prev_rs2b0t: Option<Rs2b0tOverride>,
}

impl IsolatedEnv {
    /// Pin this thread's `~/.274bot` away from the operator home for the
    /// rest of the thread (cargo reuses test threads). Catalog tests that
    /// need a clean empty home still call [`IsolatedEnv::enter`].
    pub fn ensure_thread() {
        THREAD_PIN.with(|pin| {
            if pin.borrow().is_some() {
                restore_thread_pin();
                return;
            }
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("274bot-test-thread-{}-{n}", std::process::id()));
            let home = dir.join("home");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&home)
                .expect("temp dir is writable; unique scratch home must be creatable");
            HOME_OVERRIDE.with(|c| {
                if c.borrow().is_none() {
                    *c.borrow_mut() = Some(home.clone());
                }
            });
            RS2B0T_OVERRIDE.with(|c| {
                if c.borrow().is_none() {
                    *c.borrow_mut() = Some(Rs2b0tOverride::Cleared);
                }
            });
            *pin.borrow_mut() = Some(ThreadPin { dir, home });
        });
    }

    pub fn enter(label: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("274bot-iso-{label}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home)
            .expect("temp dir is writable; unique scratch home must be creatable");
        let prev_home = HOME_OVERRIDE.with(|c| c.borrow().clone());
        let prev_rs2b0t = RS2B0T_OVERRIDE.with(|c| c.borrow().clone());
        HOME_OVERRIDE.with(|c| *c.borrow_mut() = Some(home.clone()));
        RS2B0T_OVERRIDE.with(|c| *c.borrow_mut() = Some(Rs2b0tOverride::Cleared));
        Self {
            dir,
            home,
            prev_home,
            prev_rs2b0t,
        }
    }

    pub fn set_rs2b0t(&self, root: &Path) {
        RS2B0T_OVERRIDE.with(|c| {
            *c.borrow_mut() = Some(Rs2b0tOverride::Set(root.to_path_buf()));
        });
    }

    pub fn clear_rs2b0t(&self) {
        RS2B0T_OVERRIDE.with(|c| {
            *c.borrow_mut() = Some(Rs2b0tOverride::Cleared);
        });
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        HOME_OVERRIDE.with(|c| (*c.borrow_mut()).clone_from(&self.prev_home));
        RS2B0T_OVERRIDE.with(|c| (*c.borrow_mut()).clone_from(&self.prev_rs2b0t));
        restore_thread_pin();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn restore_thread_pin() {
    THREAD_PIN.with(|pin| {
        let Some(home) = pin.borrow().as_ref().map(|pin| pin.home.clone()) else {
            return;
        };
        HOME_OVERRIDE.with(|c| {
            if c.borrow().is_none() {
                *c.borrow_mut() = Some(home);
            }
        });
        RS2B0T_OVERRIDE.with(|c| {
            if c.borrow().is_none() {
                *c.borrow_mut() = Some(Rs2b0tOverride::Cleared);
            }
        });
    });
}
