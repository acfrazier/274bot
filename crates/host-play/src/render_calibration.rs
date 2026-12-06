//! Explicit, provisional render inputs for hook-free timing executables.
//!
//! Read and apply these inputs before creating a Play session or render head.
//! This module never supplies production defaults or installs test controls.

use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

static CONFIGURED: OnceLock<Inputs> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    #[error("{0} is required for M3_FAIR_PROBE=1")]
    Missing(&'static str),
    #[error("{0} must contain Unicode text")]
    NonUnicode(&'static str),
    #[error("M3_FAIR_PROBE must be 0 or 1")]
    InvalidFlag,
    #[error("{0} must be a positive integer")]
    InvalidPositive(&'static str),
    #[error("T44_RENDER_BUDGET_LIMITS_JSON must contain all thirteen positive byte ceilings: {0}")]
    ByteLimits(#[from] serde_json::Error),
    #[error("render timing calibration must not compile render-test-hooks or draw-memory-profile")]
    Instrumented,
    #[error(transparent)]
    Render(#[from] host::render::RenderError),
    #[error("retained-present calibration configuration failed: {0:?}")]
    RetainedPresent(client::render::backend::ReadbackError),
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ByteLimits {
    capture: NonZeroUsize,
    nav_vertices: NonZeroUsize,
    nav_quads: NonZeroUsize,
    nav_edges: NonZeroUsize,
    nav_input: NonZeroUsize,
    head_models: NonZeroUsize,
    head_misc: NonZeroUsize,
    temp_models: NonZeroUsize,
    shared_models: NonZeroUsize,
    shared_sprites: NonZeroUsize,
    vertex: NonZeroUsize,
    context_cpu: NonZeroUsize,
    context_gpu: NonZeroUsize,
}

impl ByteLimits {
    fn limits(self) -> client::render::budget::RenderBudgetLimits {
        client::render::budget::RenderBudgetLimits::new(
            self.capture.get(),
            self.nav_vertices.get(),
            self.nav_quads.get(),
            self.nav_edges.get(),
            self.nav_input.get(),
            self.head_models.get(),
            self.head_misc.get(),
            self.temp_models.get(),
            self.shared_models.get(),
            self.shared_sprites.get(),
            self.vertex.get(),
            self.context_cpu.get(),
            self.context_gpu.get(),
        )
    }
}

/// The exact operator-supplied inputs, not qualified production constants.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Inputs {
    grant_ttl_ms: u64,
    scene_quantum_ms: u64,
    retained_present_cap: NonZeroUsize,
    byte_limits: ByteLimits,
}

/// A positive millisecond value: the operator's text for `key`, parsed and checked.
fn positive_ms(key: &'static str, text: String) -> Result<u64, CalibrationError> {
    text.parse::<u64>()
        .ok()
        .filter(|value| *value > 0)
        .ok_or(CalibrationError::InvalidPositive(key))
}

impl Inputs {
    fn parse(
        mut value: impl FnMut(&'static str) -> Result<Option<String>, CalibrationError>,
    ) -> Result<Option<Self>, CalibrationError> {
        match value("M3_FAIR_PROBE")?.as_deref() {
            None | Some("0") => return Ok(None),
            Some("1") => {}
            Some(_) => return Err(CalibrationError::InvalidFlag),
        }
        let mut required = |key| value(key)?.ok_or(CalibrationError::Missing(key));
        let grant_ttl_ms = positive_ms("M3_GRANT_TTL_MS", required("M3_GRANT_TTL_MS")?)?;
        let scene_quantum_ms =
            positive_ms("M3_SCENE_QUANTUM_MS", required("M3_SCENE_QUANTUM_MS")?)?;
        let retained_present_cap = required("T44_RETAINED_PRESENT_CAP")?
            .parse::<NonZeroUsize>()
            .map_err(|_| CalibrationError::InvalidPositive("T44_RETAINED_PRESENT_CAP"))?;
        let byte_limits = serde_json::from_str(&required("T44_RENDER_BUDGET_LIMITS_JSON")?)?;
        Ok(Some(Self {
            grant_ttl_ms,
            scene_quantum_ms,
            retained_present_cap,
            byte_limits,
        }))
    }

    pub const fn grant_ttl_ms(self) -> u64 {
        self.grant_ttl_ms
    }

    pub const fn scene_quantum_ms(self) -> u64 {
        self.scene_quantum_ms
    }
}

/// Exact inputs that the process successfully applied.
pub fn configured_inputs() -> Option<Inputs> {
    CONFIGURED.get().copied()
}

/// Static calibration state, separate from render-resource reservations.
pub const fn static_storage_bytes() -> usize {
    std::mem::size_of::<OnceLock<Inputs>>()
}

/// Configure the real fair renderer before its first use, if explicitly selected.
///
/// Disabled calibration reads no other input and changes no process state.
/// Reconfiguration or selection after process initialization is an error.
pub fn configure_from_env() -> Result<Option<Inputs>, CalibrationError> {
    let inputs = Inputs::parse(|key| match std::env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(CalibrationError::NonUnicode(key)),
    })?;
    let Some(inputs) = inputs else {
        return Ok(None);
    };
    if client::render::backend::render_test_hooks_compiled()
        || client::render::backend::draw_memory_profile_compiled()
    {
        return Err(CalibrationError::Instrumented);
    }
    host::render_head::configure_calibration_limits(inputs.byte_limits.limits())?;
    client::render::backend::configure_retained_present_budget(inputs.retained_present_cap)
        .map_err(CalibrationError::RetainedPresent)?;
    host::render_head::configure_calibration(host::render_head::CalibrationConfig {
        grant_ttl: Duration::from_millis(inputs.grant_ttl_ms),
        scene_quantum: Duration::from_millis(inputs.scene_quantum_ms),
    })?;
    CONFIGURED
        .set(inputs)
        .expect("successful render configuration is one-shot");
    Ok(Some(inputs))
}
