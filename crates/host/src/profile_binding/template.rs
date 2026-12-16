//! Runtime template preparation in bounded steps: the cache fill, the profile
//! bind, then the template load, one bounded unit per step.

use super::assemble::bind_with_cache;
use super::fallback::WorldFallback;
use super::*;
use api::host_log;
use api::hostlog::{Category, Level};

/// Longest wait for the network or the preparation lock inside one
/// [`TemplatePreparation::step`]. It stays below WorkAdmission's ordinary
/// slice, so a cache-fill step returns before the slice ends.
pub const TEMPLATE_STEP_WAIT: std::time::Duration = std::time::Duration::from_millis(8);
const _: () =
    assert!(TEMPLATE_STEP_WAIT.as_nanos() < script::work_admission::WORK_SLICE.as_nanos());

/// Log a cache-fill name lookup step that ended after its deadline, the
/// one exception to the step deadline ([`client_adapter::unpack::SlowLookup`]).
fn log_slow_lookup(lookup: &client_adapter::unpack::SlowLookup<'_>) {
    host_log!(
        stderr;
        Category::Lifecycle,
        Level::Warn,
        "cache preparation: name lookup of the {} {} took {:?}, {:?} past the step deadline \
         (the system resolver cannot be interrupted)",
        lookup.role,
        lookup.host,
        lookup.took,
        lookup.past_deadline
    );
}

/// A runtime template preparation in bounded steps
/// ([`ProfileSelection::begin_template_preparation`]). The cache fill is a
/// [`client_adapter::unpack::RuntimeCacheFill`]; each step reports
/// `PreparingCache n/total` once the entry count is known. When the cache is
/// ready, one step binds the profile and the next loads the template. A
/// connection failure to the asset host or the game host moves on to the
/// next world as a whole ([`WorldFallback`]), as
/// [`ProfileSelection::bind_runtime_with_progress`] does. A name lookup
/// step that ends after its deadline is logged through `host_log!`.
/// Dropping the value cancels the fill and releases everything it holds.
pub struct TemplatePreparation {
    pub(super) selected: ProfileSelection,
    pub(super) fallback: WorldFallback,
    pub(super) last_total: Option<u32>,
    pub(super) stage: TemplateStage,
}

pub(super) enum TemplateStage {
    Start,
    Fill {
        /// Boxed: the fill is far larger than the other stages.
        fill: Box<client_adapter::unpack::RuntimeCacheFill>,
    },
    Bind {
        prepared: Arc<client_adapter::unpack::PreparedRuntimeCache>,
    },
    Load(Arc<ServerProfile>),
    Done,
}

/// Outcome of one [`TemplatePreparation::step`].
pub enum TemplateStep {
    /// More steps follow; `completed`/`total` count cache entries written.
    Continue {
        completed: u32,
        total: Option<u32>,
    },
    Complete(Result<Arc<crate::SharedClientTemplate>, String>),
}

impl TemplatePreparation {
    /// Do the next bounded unit outside the preparation worker.
    /// Network and lock waits end at `until`.
    pub fn step(
        &mut self,
        until: std::time::Instant,
        observer: &ProfileProgressObserver,
    ) -> TemplateStep {
        self.step_inner(until, observer, None)
    }

    /// Do the next unit using the enclosing WorkAdmission preparation.
    /// Quest facts use this capability without submitting or joining work.
    pub fn step_on_worker(
        &mut self,
        until: std::time::Instant,
        observer: &ProfileProgressObserver,
        worker: &mut api::selected::FamilyPreparation,
    ) -> TemplateStep {
        self.step_inner(until, observer, Some(worker))
    }

    fn step_inner(
        &mut self,
        until: std::time::Instant,
        observer: &ProfileProgressObserver,
        worker: Option<&mut api::selected::FamilyPreparation>,
    ) -> TemplateStep {
        match std::mem::replace(&mut self.stage, TemplateStage::Done) {
            TemplateStage::Start => self.begin_fill(observer),
            TemplateStage::Fill { fill } => self.advance_fill(fill, until, observer),
            TemplateStage::Bind { prepared } => self.bind_prepared(prepared, observer),
            TemplateStage::Load(profile) => TemplateStep::Complete(match worker {
                Some(worker) => {
                    crate::SharedClientTemplate::load_on_worker(profile, observer, worker)
                }
                None => crate::SharedClientTemplate::load_with_progress(profile, observer),
            }),
            TemplateStage::Done => {
                TemplateStep::Complete(Err("profile preparation already finished".into()))
            }
        }
    }

    /// The first unit: report step 0 and start the cache fill.
    fn begin_fill(&mut self, observer: &ProfileProgressObserver) -> TemplateStep {
        observer.report(ProfileProgress::steps(
            ProfileProgressStage::PreparingCache,
            0,
            1,
        ));
        let mut fill = Box::new(client_adapter::unpack::RuntimeCacheFill::begin(
            &runtime_cache_request(&self.selected),
        ));
        fill.observe_slow_lookups(log_slow_lookup);
        self.stage = TemplateStage::Fill { fill };
        TemplateStep::Continue {
            completed: 0,
            total: None,
        }
    }

    /// One bounded fill step; a failed connection moves the fill to the next world.
    fn advance_fill(
        &mut self,
        mut fill: Box<client_adapter::unpack::RuntimeCacheFill>,
        until: std::time::Instant,
        observer: &ProfileProgressObserver,
    ) -> TemplateStep {
        match fill.step(Some(until)) {
            Ok(client_adapter::unpack::RuntimeCacheStep::Continue { written, total }) => {
                if let Some(total) = total {
                    self.last_total = Some(total);
                    observer.report(ProfileProgress::steps(
                        ProfileProgressStage::PreparingCache,
                        u64::from(written),
                        u64::from(total),
                    ));
                }
                self.stage = TemplateStage::Fill { fill };
                TemplateStep::Continue {
                    completed: written,
                    total,
                }
            }
            Ok(client_adapter::unpack::RuntimeCacheStep::Ready(prepared)) => {
                let total = u64::from(self.last_total.unwrap_or(1));
                observer.report(ProfileProgress::steps(
                    ProfileProgressStage::PreparingCache,
                    total,
                    total,
                ));
                self.stage = TemplateStage::Bind { prepared };
                self.progress()
            }
            Err(error) if self.fallback.next(&mut self.selected, &error) => {
                self.last_total = None;
                self.stage = TemplateStage::Start;
                TemplateStep::Continue {
                    completed: 0,
                    total: None,
                }
            }
            Err(error) => TemplateStep::Complete(Err(error.to_string())),
        }
    }

    /// Bind the profile over the prepared cache.
    fn bind_prepared(
        &mut self,
        prepared: Arc<client_adapter::unpack::PreparedRuntimeCache>,
        observer: &ProfileProgressObserver,
    ) -> TemplateStep {
        let bound = bind_with_cache(
            &self.selected,
            observer,
            std::env::current_exe()
                .ok()
                .map(|exe| install_resource_root(&exe))
                .as_deref(),
            true,
            Some(prepared),
        );
        match bound {
            Ok(profile) => {
                self.stage = TemplateStage::Load(profile);
                self.progress()
            }
            Err(error) => TemplateStep::Complete(Err(error)),
        }
    }

    fn progress(&self) -> TemplateStep {
        TemplateStep::Continue {
            completed: self.last_total.unwrap_or(1),
            total: Some(self.last_total.unwrap_or(1)),
        }
    }
}
