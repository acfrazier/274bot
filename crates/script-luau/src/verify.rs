//! In-process four-tier verifier, guided `api.*` byte trie, and closed-loop
//! repair harness for 274bot Luau v2 scripts and L2 strategists.

mod api_trie;
mod runner;
mod scan;
mod settle;
mod world;

#[cfg(test)]
#[path = "verify/verify_tests.rs"]
mod tests;

use std::collections::BTreeSet;
use std::fmt;

use serde_json::{json, Value};

pub use api_trie::ApiTrie;
pub use runner::{verify_script, verify_source};
pub use scan::{build_summary, extract_luau_code};

/// Synthetic world condition used during Tier 3 sandbox execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VerifyWorldMode {
    /// Healthy world with inventory, bank, NPCs, locs, team, and reachable route.
    #[default]
    Nominal,
    /// Exercises nav-wedge failure handling (`route.result` reports a blocked hop
    /// and the first walk attempt fails before subsequent walks succeed).
    NavWedge,
}

/// Input to [`verify_script`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifyInput {
    pub id: String,
    pub domain: Option<String>,
    pub split: Option<String>,
    pub code: String,
    pub expected_apis: Vec<String>,
    pub expected_native_kinds: Vec<String>,
    pub world_mode: VerifyWorldMode,
}

/// First failing tier reported in [`RepairFeedback`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairTier {
    Manifest,
    Compile,
    Runtime,
    Paint,
    HallucinatedApi,
    ExpectedBehavior,
}

impl RepairTier {
    pub const fn tier_label(self) -> &'static str {
        match self {
            Self::Manifest => "tier1_manifest",
            Self::Compile => "tier2_compile",
            Self::Runtime => "tier3_runtime",
            Self::Paint => "tier3_paint",
            Self::HallucinatedApi => "tier4_hallucinated_api",
            Self::ExpectedBehavior => "tier4_expected_behavior",
        }
    }
}

/// Actionable diagnostic payload fed back to an L2 strategist on failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairFeedback {
    pub tier: RepairTier,
    pub diagnostics: Vec<String>,
    pub api_suggestions: Vec<(String, String)>,
}

impl RepairFeedback {
    pub fn format_repair_prompt(&self) -> String {
        let mut out = format!("Verification failed at {}:\n", self.tier.tier_label());
        for line in &self.diagnostics {
            out.push_str("- ");
            out.push_str(line);
            out.push('\n');
        }
        if !self.api_suggestions.is_empty() {
            out.push_str("Did you mean:\n");
            for (bad, good) in &self.api_suggestions {
                out.push_str("- replace `api.");
                out.push_str(bad);
                out.push_str("` with `api.");
                out.push_str(good);
                out.push_str("`\n");
            }
        }
        out
    }
}

/// Full four-tier verification receipt for one Luau script.
#[derive(Clone, Debug, PartialEq)]
pub struct VerifyReceipt {
    pub id: String,
    pub domain: Option<String>,
    pub split: Option<String>,
    pub line_count: usize,
    pub byte_count: usize,
    pub tier1_manifest_ok: bool,
    pub tier2_compile_ok: bool,
    pub tier3_exec_ok: bool,
    pub tier4_api_static_ok: bool,
    pub tier4_behavior_ok: bool,
    pub tier4_pass: bool,
    pub manifest_name: Option<String>,
    pub manifest_category: Option<String>,
    pub manifest_tags: Vec<String>,
    pub settings_keys: Vec<String>,
    pub manifest_error: Option<String>,
    pub compile_error: Option<String>,
    pub ticks_run: u64,
    pub stopped_cleanly: bool,
    pub stop_reason: Option<String>,
    pub paint_ops: usize,
    pub runtime_errors: Vec<String>,
    pub paint_errors: Vec<String>,
    pub used_apis: Vec<String>,
    pub hallucinated_apis: Vec<String>,
    pub emitted_native_kinds: Vec<String>,
    pub emitted_interacts: Vec<String>,
    pub expected_api_recall: f64,
    pub missing_expected_apis: Vec<String>,
    pub missing_expected_natives: Vec<String>,
    pub logs_sample: Vec<String>,
    pub wall_ms: f64,
}

impl VerifyReceipt {
    pub fn receipt_json(&self) -> Value {
        json!({
            "id": self.id,
            "domain": self.domain,
            "split": self.split,
            "line_count": self.line_count,
            "byte_count": self.byte_count,
            "tier1_manifest_ok": self.tier1_manifest_ok,
            "tier2_compile_ok": self.tier2_compile_ok,
            "tier3_exec_ok": self.tier3_exec_ok,
            "tier4_api_static_ok": self.tier4_api_static_ok,
            "tier4_behavior_ok": self.tier4_behavior_ok,
            "tier4_pass": self.tier4_pass,
            "manifest_name": self.manifest_name,
            "manifest_category": self.manifest_category,
            "manifest_tags": self.manifest_tags,
            "settings_keys": self.settings_keys,
            "manifest_error": self.manifest_error,
            "compile_error": self.compile_error,
            "ticks_run": self.ticks_run,
            "stopped_cleanly": self.stopped_cleanly,
            "stop_reason": self.stop_reason,
            "paint_ops": self.paint_ops,
            "runtime_errors": self.runtime_errors,
            "paint_errors": self.paint_errors,
            "used_apis": self.used_apis,
            "hallucinated_apis": self.hallucinated_apis,
            "emitted_native_kinds": self.emitted_native_kinds,
            "emitted_interacts": self.emitted_interacts,
            "expected_api_recall": self.expected_api_recall,
            "missing_expected_apis": self.missing_expected_apis,
            "missing_expected_natives": self.missing_expected_natives,
            "logs_sample": self.logs_sample,
            "wall_ms": self.wall_ms,
        })
    }

    pub fn build_repair_feedback(&self, trie: &ApiTrie) -> Option<RepairFeedback> {
        if self.tier4_pass {
            return None;
        }
        if !self.tier1_manifest_ok {
            return Some(RepairFeedback {
                tier: RepairTier::Manifest,
                diagnostics: vec![self
                    .manifest_error
                    .clone()
                    .unwrap_or_else(|| "invalid Luau v2 manifest header".to_owned())],
                api_suggestions: Vec::new(),
            });
        }
        if !self.tier2_compile_ok {
            return Some(RepairFeedback {
                tier: RepairTier::Compile,
                diagnostics: vec![self
                    .compile_error
                    .clone()
                    .unwrap_or_else(|| "Luau compile failure".to_owned())],
                api_suggestions: Vec::new(),
            });
        }
        self.build_exec_or_api_feedback(trie)
    }

    fn build_exec_or_api_feedback(&self, trie: &ApiTrie) -> Option<RepairFeedback> {
        if !self.hallucinated_apis.is_empty() {
            let mut diagnostics = Vec::with_capacity(self.hallucinated_apis.len());
            let mut api_suggestions = Vec::new();
            for bad in &self.hallucinated_apis {
                diagnostics.push(format!("unknown API member `api.{bad}`"));
                if let Some(good) = trie.closest_api_member(bad) {
                    api_suggestions.push((bad.clone(), good.to_owned()));
                }
            }
            return Some(RepairFeedback {
                tier: RepairTier::HallucinatedApi,
                diagnostics,
                api_suggestions,
            });
        }
        if !self.runtime_errors.is_empty() {
            return Some(RepairFeedback {
                tier: RepairTier::Runtime,
                diagnostics: self.runtime_errors.clone(),
                api_suggestions: Vec::new(),
            });
        }
        if !self.paint_errors.is_empty() {
            return Some(RepairFeedback {
                tier: RepairTier::Paint,
                diagnostics: self.paint_errors.clone(),
                api_suggestions: Vec::new(),
            });
        }
        self.build_behavior_feedback()
    }

    fn build_behavior_feedback(&self) -> Option<RepairFeedback> {
        let mut diagnostics = Vec::new();
        if !self.tier4_api_static_ok {
            diagnostics.push("script must call at least one valid `api.*` member".to_owned());
        }
        for api in &self.missing_expected_apis {
            diagnostics.push(format!("missing expected API call `api.{api}`"));
        }
        for kind in &self.missing_expected_natives {
            diagnostics.push(format!("did not emit expected native action `{kind}`"));
        }
        if diagnostics.is_empty() {
            diagnostics.push("script did not stop or settle cleanly in sandbox".to_owned());
        }
        Some(RepairFeedback {
            tier: RepairTier::ExpectedBehavior,
            diagnostics,
            api_suggestions: Vec::new(),
        })
    }
}

/// Request handed to a [`StrategistBackend`] on each generation or repair turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrategistRequest {
    pub id: String,
    pub task_prompt: String,
    pub attempt_index: usize,
    pub previous_code: Option<String>,
    pub repair_feedback: Option<RepairFeedback>,
    pub world_mode: VerifyWorldMode,
}

/// Failure returned by a [`StrategistBackend`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrategistError {
    BackendUnavailable(String),
    GenerationFailed(String),
}

impl fmt::Display for StrategistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendUnavailable(msg) => write!(f, "strategist unavailable: {msg}"),
            Self::GenerationFailed(msg) => write!(f, "strategist generation failed: {msg}"),
        }
    }
}

impl std::error::Error for StrategistError {}

/// Pluggable L2 strategist interface (pure-Rust local model, GGUF, or remote).
pub trait StrategistBackend {
    fn generate_script(
        &mut self,
        request: &StrategistRequest,
        api_trie: &ApiTrie,
    ) -> Result<String, StrategistError>;
}

/// Configuration for [`run_verified_repair_loop`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairLoopConfig {
    pub id: String,
    pub max_attempts: usize,
    pub expected_apis: Vec<String>,
    pub expected_native_kinds: Vec<String>,
    pub world_mode: VerifyWorldMode,
}

/// One generation + verification pass inside [`run_verified_repair_loop`].
#[derive(Clone, Debug, PartialEq)]
pub struct RepairAttempt {
    pub attempt_index: usize,
    pub code: String,
    pub receipt: VerifyReceipt,
    pub feedback: Option<RepairFeedback>,
}

/// Final result of [`run_verified_repair_loop`].
#[derive(Clone, Debug, PartialEq)]
pub struct RepairLoopOutcome {
    pub passed: bool,
    pub final_code: String,
    pub final_receipt: VerifyReceipt,
    pub attempts: Vec<RepairAttempt>,
}

/// Drives `backend` through bounded generate -> verify -> repair cycles.
pub fn run_verified_repair_loop<B: StrategistBackend>(
    backend: &mut B,
    task_prompt: &str,
    config: &RepairLoopConfig,
) -> Result<RepairLoopOutcome, StrategistError> {
    let trie = ApiTrie::build_live_trie();
    let max_attempts = config.max_attempts.max(1);
    let mut attempts = Vec::with_capacity(max_attempts);
    let mut previous_code = None;
    let mut previous_feedback = None;

    for attempt_index in 0..max_attempts {
        let req = StrategistRequest {
            id: config.id.clone(),
            task_prompt: task_prompt.to_owned(),
            attempt_index,
            previous_code: previous_code.clone(),
            repair_feedback: previous_feedback.clone(),
            world_mode: config.world_mode,
        };
        let raw = backend.generate_script(&req, &trie)?;
        let code = extract_luau_code(&raw);
        let input = VerifyInput {
            id: config.id.clone(),
            code: code.clone(),
            expected_apis: config.expected_apis.clone(),
            expected_native_kinds: config.expected_native_kinds.clone(),
            world_mode: config.world_mode,
            ..VerifyInput::default()
        };
        let receipt = verify_script(&input);
        let feedback = receipt.build_repair_feedback(&trie);
        let passed = receipt.tier4_pass;
        attempts.push(RepairAttempt {
            attempt_index,
            code: code.clone(),
            receipt: receipt.clone(),
            feedback: feedback.clone(),
        });
        if passed || attempt_index + 1 == max_attempts {
            return Ok(RepairLoopOutcome {
                passed,
                final_code: code,
                final_receipt: receipt,
                attempts,
            });
        }
        previous_code = Some(code);
        previous_feedback = feedback;
    }

    unreachable!("max_attempts is clamped to >= 1")
}

pub(crate) fn collect_valid_api_sets() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut members = BTreeSet::new();
    let mut namespaces = BTreeSet::new();
    for member in crate::api_members() {
        members.insert(member.path.to_owned());
        if let Some((ns, _)) = member.path.split_once('.') {
            namespaces.insert(ns.to_owned());
        }
    }
    (members, namespaces)
}
