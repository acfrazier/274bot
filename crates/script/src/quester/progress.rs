//! Typed Path progress compiler and journal/colour resolver.

use super::compile::CompiledPath;
use super::path::{PathDocument, PathRoleDocument, ProgressDocument};
use api::quest_facts::QuestCatalog;
use api::quest_progress::{
    quest_list_status, EvidenceStamp, JournalRead, ProgressFlag, QuestProgress,
};
use api::selected::{FactKey, Gap, Knowledge, Truth};
use api::snapshot::{QuestListStatus, SnapshotView};
use std::sync::Arc;

const MAX_NORMALIZED_JOURNAL_BYTES: usize = 64 * 1024;
const DEFAULT_COUNT_DIGITS: usize = 9;
const MAX_COUNT_DIGITS: usize = 9;

/// The compiled, immutable progress program owned by a [`CompiledPath`].
#[derive(Debug, Clone)]
pub struct CompiledProgress {
    pub binding: FactKey,
    pub role: Option<FactKey>,
    pub colour_not_started: FactKey,
    pub colour_in_progress: FactKey,
    pub colour_complete: FactKey,
    pub stage_keys: Arc<[FactKey]>,
    pub rules: Arc<[CompiledProgressRule]>,
    pub flags: Arc<[CompiledProgressFlagRule]>,
    pub monotonic: bool,
}

#[derive(Debug, Clone)]
pub struct CompiledProgressRule {
    pub stage: FactKey,
    pub all: Arc<[Arc<str>]>,
    pub any: Arc<[Arc<str>]>,
    pub not: Arc<[Arc<str>]>,
    pub varp: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct CompiledProgressFlagRule {
    pub flag: FactKey,
    pub all: Arc<[Arc<str>]>,
    pub any: Arc<[Arc<str>]>,
    pub count: Option<CountCapture>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountCapture {
    pub max_digits: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressRuleDiagnostic {
    pub index: usize,
    pub stage: FactKey,
    pub varp: Option<i32>,
}

/// A journal rule that first-win resolution never reaches: fed exactly its
/// own needles, an earlier rule (or none) matches instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowedRule {
    pub index: usize,
    pub stage: FactKey,
    /// The needles resolved: the rule's `all` plus the one `any` needle tried.
    pub needles: Vec<Arc<str>>,
    /// The stage that won instead; `None` when the rule cannot match itself.
    pub resolved: Option<FactKey>,
}
impl CompiledProgress {
    /// Return the authored rule for a resolved stage, preserving authored
    /// newest-first order.
    pub fn rule_for_stage(&self, stage: &FactKey) -> Option<&CompiledProgressRule> {
        self.rules.iter().find(|rule| &rule.stage == stage)
    }

    /// The fixture/status diagnostic attached to a stage rule. This is never
    /// consulted while resolving predicates or selecting a stage.
    pub fn rule_diagnostic(&self, stage: &FactKey) -> Option<ProgressRuleDiagnostic> {
        self.rules
            .iter()
            .enumerate()
            .find(|(_, rule)| &rule.stage == stage)
            .map(|(index, rule)| ProgressRuleDiagnostic {
                index,
                stage: rule.stage.clone(),
                varp: rule.varp,
            })
    }

    pub fn varp_hint(&self, stage: &FactKey) -> Option<i32> {
        self.rule_for_stage(stage).and_then(|rule| rule.varp)
    }

    /// Rules whose own needles resolve to another stage, or to none. Each
    /// rule is tried with its `all` needles plus each `any` needle in turn,
    /// joined by a separator no needle can contain. An earlier rule that only
    /// wins through a `not` needle present in the live journal but absent from
    /// the later rule's needles is reported too: pin that text in the later
    /// rule's `all` to prove the distinction.
    pub fn shadowed_rules(&self) -> Vec<ShadowedRule> {
        let mut shadowed = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            let alternatives: Vec<Option<&Arc<str>>> = if rule.any.is_empty() {
                vec![None]
            } else {
                rule.any.iter().map(Some).collect()
            };
            for alternative in alternatives {
                let needles: Vec<Arc<str>> = rule.all.iter().chain(alternative).cloned().collect();
                let text = needles
                    .iter()
                    .map(AsRef::as_ref)
                    .collect::<Vec<&str>>()
                    .join("\n");
                let resolved = self
                    .rules
                    .iter()
                    .find(|candidate| {
                        rule_matches(&candidate.all, &candidate.any, &candidate.not, &text)
                    })
                    .map(|candidate| candidate.stage.clone());
                if resolved.as_ref() != Some(&rule.stage) {
                    shadowed.push(ShadowedRule {
                        index,
                        stage: rule.stage.clone(),
                        needles,
                        resolved,
                    });
                }
            }
        }
        shadowed
    }
}

/// Compile and validate the authored progress program once with the Path.
pub(crate) fn compile_progress(
    document: &PathDocument,
    role: &PathRoleDocument,
    progress: &ProgressDocument,
    quests: &QuestCatalog,
) -> Result<CompiledProgress, super::compile::CompileError> {
    if role.progress_binding.0.is_empty() {
        return Err(super::compile::CompileError::code(
            "invalid-progress-binding",
        ));
    }

    // Identity catalogs know the expected binding. Keep the compiler useful
    // for synthetic/cache fixtures whose deliberately changed path id is not
    // present in the identity roster.
    if document.kind == super::path::PathKind::Miniquest {
        if role.role.is_some()
            || role.progress_binding.0.as_ref() != format!("card:{}", document.id.0)
        {
            return Err(super::compile::CompileError::code(
                "miniquest-progress-binding",
            ));
        }
    } else if let Ok(facts) = quests.quest(document.id.0.as_ref()) {
        if let Knowledge::Known(expected) = &facts.progress_binding {
            if expected != &role.progress_binding {
                return Err(super::compile::CompileError::code("progress-binding"));
            }
        }
    }

    let stage_keys: Arc<[FactKey]> = Arc::from(
        role.sequences
            .iter()
            .map(|sequence| sequence.stage.clone())
            .collect::<Vec<_>>(),
    );
    let stage_names: std::collections::HashSet<&str> = role
        .sequences
        .iter()
        .map(|sequence| sequence.stage.0.as_ref())
        .collect();
    for stage in [
        &progress.colour.not_started,
        &progress.colour.in_progress,
        &progress.colour.complete,
    ] {
        if stage.0.is_empty() || !stage_names.contains(stage.0.as_ref()) {
            return Err(super::compile::CompileError::code("unbound-progress-stage"));
        }
    }

    let mut rules = Vec::with_capacity(progress.rules.len());
    for rule in &progress.rules {
        if rule.stage.0.is_empty() || !stage_names.contains(rule.stage.0.as_ref()) {
            return Err(super::compile::CompileError::code("unbound-progress-stage"));
        }
        let all = compile_needles(&rule.all)?;
        let any = compile_needles(&rule.any)?;
        if all.is_empty() && any.is_empty() {
            return Err(super::compile::CompileError::code("invalid-progress-rule"));
        }
        rules.push(CompiledProgressRule {
            stage: rule.stage.clone(),
            all,
            any,
            not: compile_needles(&rule.not)?,
            varp: rule.varp,
        });
    }

    let mut flags = Vec::with_capacity(progress.flags.len());
    for flag in &progress.flags {
        if flag.flag.0.is_empty() {
            return Err(super::compile::CompileError::code("invalid-progress-flag"));
        }
        let all = compile_needles(&flag.all)?;
        let any = compile_needles(&flag.any)?;
        if all.is_empty() && any.is_empty() {
            return Err(super::compile::CompileError::code("invalid-progress-flag"));
        }
        flags.push(CompiledProgressFlagRule {
            flag: flag.flag.clone(),
            all,
            any,
            count: flag.count.as_deref().map(compile_count).transpose()?,
        });
    }

    Ok(CompiledProgress {
        binding: role.progress_binding.clone(),
        role: role.role.clone(),
        colour_not_started: progress.colour.not_started.clone(),
        colour_in_progress: progress.colour.in_progress.clone(),
        colour_complete: progress.colour.complete.clone(),
        stage_keys,
        rules: Arc::from(rules),
        flags: Arc::from(flags),
        monotonic: progress.monotonic,
    })
}

fn compile_needles(needles: &[String]) -> Result<Arc<[Arc<str>]>, super::compile::CompileError> {
    let mut compiled = Vec::with_capacity(needles.len());
    for needle in needles {
        if needle.is_empty()
            || needle.trim().is_empty()
            || needle.chars().any(char::is_uppercase)
            || needle.chars().any(char::is_control)
        {
            return Err(super::compile::CompileError::code(
                "invalid-progress-needle",
            ));
        }
        let normalized = normalize_text(needle);
        if normalized.is_empty() {
            return Err(super::compile::CompileError::code(
                "invalid-progress-needle",
            ));
        }
        compiled.push(Arc::<str>::from(normalized));
    }
    Ok(Arc::from(compiled))
}

fn compile_count(pattern: &str) -> Result<CountCapture, super::compile::CompileError> {
    // The count field is intentionally not a regex engine. It is only the
    // bounded decimal capture used by authored journal flags.
    let inner = pattern
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or(pattern);
    let max_digits = if inner == r"\d+" {
        DEFAULT_COUNT_DIGITS
    } else if let Some(digits) = inner
        .strip_prefix(r"\d{1,")
        .and_then(|value| value.strip_suffix('}'))
    {
        digits
            .parse::<usize>()
            .ok()
            .filter(|digits| (1..=MAX_COUNT_DIGITS).contains(digits))
            .ok_or_else(|| super::compile::CompileError::code("invalid-progress-count"))?
    } else {
        return Err(super::compile::CompileError::code("invalid-progress-count"));
    };
    Ok(CountCapture {
        max_digits: max_digits as u8,
    })
}

/// Normalize the journal representation used by the authored substring rules.
///
/// Colour tags are exactly the client form `@xxx@`; whitespace and pipes are
/// one separator and the remaining text is lowercased. The bounded output
/// keeps a malformed or unexpectedly large journal from growing a per-read
/// allocation without limit.
pub fn normalize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_NORMALIZED_JOURNAL_BYTES));
    normalize_into(text, &mut out);
    out
}

struct NormalizedJournal {
    text: String,
    lines: Vec<std::ops::Range<usize>>,
}

pub fn normalize_journal(lines: &[Arc<str>]) -> String {
    normalize_journal_parts(lines).text
}

fn normalize_journal_parts(lines: &[Arc<str>]) -> NormalizedJournal {
    let mut journal = NormalizedJournal {
        text: String::new(),
        lines: Vec::with_capacity(lines.len()),
    };
    for line in lines {
        for fragment in line.split('|') {
            let before = journal.text.len();
            if before != 0 {
                push_bounded(&mut journal.text, ' ');
            }
            if journal.text.len() >= MAX_NORMALIZED_JOURNAL_BYTES {
                return journal;
            }
            let start = journal.text.len();
            normalize_into(fragment, &mut journal.text);
            let end = journal.text.len();
            if start == end || &journal.text[start..end] == "close window" {
                journal.text.truncate(before);
                continue;
            }
            journal.lines.push(start..end);
            if journal.text.len() >= MAX_NORMALIZED_JOURNAL_BYTES {
                return journal;
            }
        }
    }
    journal
}

fn normalize_into(text: &str, out: &mut String) {
    let mut chars = text.chars();
    let mut pending_space = false;
    while let Some(ch) = chars.next() {
        if ch == '@' {
            let mut probe = chars.clone();
            if probe.next().is_some()
                && probe.next().is_some()
                && probe.next().is_some()
                && probe.next() == Some('@')
            {
                for _ in 0..4 {
                    chars.next();
                }
                continue;
            }
        }
        if ch == '|' || ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if !out.ends_with(' ') {
                push_bounded(out, ' ');
            }
            if out.len() >= MAX_NORMALIZED_JOURNAL_BYTES {
                return;
            }
            pending_space = false;
        }
        for lower in ch.to_lowercase() {
            if out.len() >= MAX_NORMALIZED_JOURNAL_BYTES {
                return;
            }
            out.push(lower);
        }
    }
}

fn push_bounded(out: &mut String, ch: char) {
    if out.len() < MAX_NORMALIZED_JOURNAL_BYTES {
        out.push(ch);
    }
}

pub fn colour_stage(
    path: &CompiledPath,
    quests: &QuestCatalog,
    snapshot: SnapshotView<'_>,
) -> Option<FactKey> {
    match quest_colour(path, quests, snapshot)? {
        QuestListStatus::NotStarted => Some(path.colour_not_started.clone()),
        QuestListStatus::Complete => Some(path.colour_complete.clone()),
        QuestListStatus::InProgress => Some(path.colour_in_progress.clone()),
        QuestListStatus::Unknown => None,
    }
}

pub fn quest_colour(
    path: &CompiledPath,
    quests: &QuestCatalog,
    snapshot: SnapshotView<'_>,
) -> Option<QuestListStatus> {
    // A draft Path can retain the selected quest's binding under its own ID.
    let quest = path.progress.binding.0.strip_prefix("journal:")?;
    quest_list_status(quests, quest, snapshot).map(|status| status.value)
}

pub fn resolve_colour(
    path: &CompiledPath,
    colour: QuestListStatus,
    evidence: EvidenceStamp,
) -> QuestProgress {
    let (stage, complete) = match colour {
        QuestListStatus::NotStarted => (
            Knowledge::Known(path.colour_not_started.clone()),
            Truth::False,
        ),
        QuestListStatus::InProgress => (
            Knowledge::Known(path.colour_in_progress.clone()),
            Truth::False,
        ),
        QuestListStatus::Complete => (Knowledge::Known(path.colour_complete.clone()), Truth::True),
        QuestListStatus::Unknown => (unknown("quest-colour"), Truth::Unknown),
    };
    let rule = stage.clone();
    QuestProgress {
        quest: path.id.clone(),
        stage,
        complete,
        signals: Arc::from(Vec::<api::selected::SignalRange>::new()),
        flags: Arc::from(Vec::<ProgressFlag>::new()),
        evidence,
        binding: path.progress.binding.clone(),
        role: path.progress.role.clone(),
        rule,
    }
}
/// A numeric journal key proves a lower bound only when generated content
/// evidence matches its positive rule needles. The selected content supplies
/// the upper bound. Colour and fixture/status varp hints do not prove a stage.
pub(super) fn record_stage_bound(
    path: &CompiledPath,
    quests: &QuestCatalog,
    progress: &mut QuestProgress,
) {
    let (Knowledge::Known(stage), Knowledge::Known(rule)) = (&progress.stage, &progress.rule)
    else {
        return;
    };
    if progress.quest != path.id
        || progress.binding != path.progress.binding
        || progress.role != path.role
        || stage != rule
        || path.kind != super::path::PathKind::Quest
    {
        return;
    }
    let mut stage_rules = path
        .progress
        .rules
        .iter()
        .filter(|candidate| &candidate.stage == stage);
    let Some(matched_rule) = stage_rules.next() else {
        return;
    };
    if stage_rules.any(|candidate| {
        !same_compiled_needles(&candidate.all, &matched_rule.all)
            || !same_compiled_needles(&candidate.any, &matched_rule.any)
    }) {
        return;
    }
    let Ok(facts) = quests.quest(path.id.0.as_ref()) else {
        return;
    };
    if !matches!(&facts.progress_binding, Knowledge::Known(binding) if binding == &progress.binding)
    {
        return;
    }
    let Some((quest, value)) = stage.0.rsplit_once(':') else {
        return;
    };
    let Some(domain) = facts.stage_domain else {
        return;
    };
    let (Some(minimum), Some(maximum), Ok(value)) = (domain.min, domain.max, value.parse::<i32>())
    else {
        return;
    };
    if quest != path.id.0.as_ref()
        || value < minimum
        || value > maximum
        || progress
            .signals
            .iter()
            .any(|signal| signal.signal == facts.varp)
        || !facts.journal_stage_keys.iter().any(|proof| {
            proof.stage == stage.0.as_ref()
                && proof.minimum >= value
                && (minimum..=maximum).contains(&proof.minimum)
                && same_needles(&proof.all, &matched_rule.all)
                && same_needles(&proof.any, &matched_rule.any)
        })
    {
        return;
    }
    let bound = api::selected::SignalRange {
        signal: facts.varp.clone(),
        values: api::selected::InclusiveRange {
            min: Some(value),
            max: Some(maximum),
        },
    };
    progress.signals = if progress.signals.is_empty() {
        Arc::from([bound])
    } else {
        Arc::from(
            progress
                .signals
                .iter()
                .cloned()
                .chain(std::iter::once(bound))
                .collect::<Vec<_>>(),
        )
    };
}

fn same_compiled_needles(left: &[Arc<str>], right: &[Arc<str>]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(left, right)| left == right)
}

fn same_needles(proved: &[String], current: &[Arc<str>]) -> bool {
    proved.len() == current.len()
        && proved
            .iter()
            .zip(current)
            .all(|(proved, current)| proved == current.as_ref())
}

pub fn resolve_journal(
    path: &CompiledPath,
    read: &JournalRead,
    previous: Option<&QuestProgress>,
) -> QuestProgress {
    if read.quest != path.id {
        return unknown_journal_progress(path, read);
    }
    let journal = normalize_journal_parts(&read.lines);
    let evidence = read.closed;
    let hit = path.progress.rules.iter().enumerate().find(|(_, rule)| {
        rule_matches(
            rule.all.as_ref(),
            rule.any.as_ref(),
            rule.not.as_ref(),
            &journal.text,
        )
    });

    let mut stage = hit
        .map(|(_, rule)| Knowledge::Known(rule.stage.clone()))
        .unwrap_or_else(|| unknown("journal-no-match"));
    let mut complete = hit
        .map(|(_, rule)| {
            if rule.stage == path.progress.colour_complete {
                Truth::True
            } else {
                Truth::False
            }
        })
        .unwrap_or(Truth::Unknown);
    let rule = hit
        .map(|(_, matched)| Knowledge::Known(matched.stage.clone()))
        .unwrap_or_else(|| unknown("journal-no-match"));

    if path.progress.monotonic {
        if let (Some((current_index, _)), Some(previous)) = (hit, previous) {
            if previous.quest == path.id
                && previous.evidence.run == evidence.run
                && matches!(&previous.stage, Knowledge::Known(_))
            {
                if let Some(previous_index) =
                    path.progress
                        .rules
                        .iter()
                        .position(|candidate| match &previous.stage {
                            Knowledge::Known(stage) => &candidate.stage == stage,
                            _ => false,
                        })
                {
                    if current_index > previous_index {
                        stage = previous.stage.clone();
                        complete = previous.complete;
                        // `rule` remains the rule matched by this journal read.
                        // A carried stage must not receive a new numeric bound.
                    }
                }
            }
        }
    }

    QuestProgress {
        quest: path.id.clone(),
        stage,
        complete,
        signals: if super::pair::PairQuest::from_path(path.id.0.as_ref())
            == Some(super::pair::PairQuest::Arrav)
        {
            super::gang::resolve_normalized(&path.id, &journal.text).signals
        } else {
            Arc::from([])
        },
        flags: resolve_flags(&path.progress.flags, &journal),
        evidence,
        binding: path.progress.binding.clone(),
        role: path.progress.role.clone(),
        rule,
    }
}

fn unknown_journal_progress(path: &CompiledPath, read: &JournalRead) -> QuestProgress {
    QuestProgress {
        quest: path.id.clone(),
        stage: unknown("journal-quest-mismatch"),
        complete: Truth::Unknown,
        signals: Arc::from(Vec::<api::selected::SignalRange>::new()),
        flags: Arc::from(Vec::<ProgressFlag>::new()),
        evidence: read.closed,
        binding: path.progress.binding.clone(),
        role: path.progress.role.clone(),
        rule: unknown("journal-quest-mismatch"),
    }
}

fn resolve_flags(
    rules: &[CompiledProgressFlagRule],
    journal: &NormalizedJournal,
) -> Arc<[ProgressFlag]> {
    let mut flags = Vec::with_capacity(rules.len());
    for rule in rules {
        if flags
            .iter()
            .any(|flag: &ProgressFlag| flag.flag == rule.flag)
        {
            continue;
        }
        let matched = rules.iter().find(|candidate| {
            candidate.flag == rule.flag
                && rule_matches(
                    candidate.all.as_ref(),
                    candidate.any.as_ref(),
                    &[],
                    &journal.text,
                )
        });
        let (truth, count) = match matched {
            None => (Truth::False, None),
            Some(rule) => match rule.count {
                None => (Truth::True, None),
                Some(capture) => match capture_number(rule, journal, capture) {
                    Some(value) => (Truth::True, Some(value)),
                    None => (Truth::Unknown, None),
                },
            },
        };
        flags.push(ProgressFlag {
            flag: rule.flag.clone(),
            truth,
            count,
        });
    }
    Arc::from(flags)
}

fn capture_number(
    rule: &CompiledProgressFlagRule,
    journal: &NormalizedJournal,
    capture: CountCapture,
) -> Option<u32> {
    let mut best_width = None;
    for start in 0..journal.lines.len() {
        for end in start..journal.lines.len() {
            let window = &journal.text[journal.lines[start].start..journal.lines[end].end];
            if !rule_matches(&rule.all, &rule.any, &[], window) {
                continue;
            }
            let width = end - start;
            if best_width.is_none_or(|best| width < best) {
                best_width = Some(width);
            }
        }
    }
    let width = best_width?;
    let mut seen_lines = vec![false; journal.lines.len()];
    let mut count = None;
    // A flag's capture belongs to the smallest matching span of journal
    // lines, so a number on another line cannot become its count. If more
    // than one matching span contributes a number, ambiguity stays unknown.
    for start in 0..journal.lines.len() {
        for end in start..journal.lines.len() {
            if end - start != width {
                continue;
            }
            let window = &journal.text[journal.lines[start].start..journal.lines[end].end];
            if !rule_matches(&rule.all, &rule.any, &[], window) {
                continue;
            }
            for (line_index, range) in journal.lines[start..=end].iter().enumerate() {
                let line_index = start + line_index;
                if seen_lines[line_index] {
                    continue;
                }
                seen_lines[line_index] = true;
                let line = &journal.text[range.clone()];
                let bytes = line.as_bytes();
                let mut index = 0;
                while index < bytes.len() {
                    if !bytes[index].is_ascii_digit() {
                        index += 1;
                        continue;
                    }
                    let begin = index;
                    while index < bytes.len() && bytes[index].is_ascii_digit() {
                        index += 1;
                    }
                    let digits = &line[begin..index];
                    if digits.len() > capture.max_digits as usize || count.is_some() {
                        return None;
                    }
                    count = Some(digits.parse::<u32>().ok()?);
                }
            }
        }
    }
    count
}

fn rule_matches(all: &[Arc<str>], any: &[Arc<str>], not: &[Arc<str>], text: &str) -> bool {
    all.iter().all(|needle| text.contains(needle.as_ref()))
        && (any.is_empty() || any.iter().any(|needle| text.contains(needle.as_ref())))
        && not.iter().all(|needle| !text.contains(needle.as_ref()))
}

fn unknown<T>(code: &'static str) -> Knowledge<T> {
    Knowledge::Unknown(Gap {
        code: Arc::from(code),
        sources: Arc::from([]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::selected::{ClientRevision, RunKey};

    fn stamp(tick: u64) -> EvidenceStamp {
        EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick,
            sequence: tick,
        }
    }

    fn needles(values: &[&str]) -> Arc<[Arc<str>]> {
        Arc::from(
            values
                .iter()
                .map(|value| Arc::<str>::from(*value))
                .collect::<Vec<_>>(),
        )
    }

    fn rule(stage: &str, all: &[&str], any: &[&str], not: &[&str]) -> CompiledProgressRule {
        CompiledProgressRule {
            stage: FactKey::new(stage),
            all: needles(all),
            any: needles(any),
            not: needles(not),
            varp: None,
        }
    }

    fn path(
        rules: Vec<CompiledProgressRule>,
        flags: Vec<CompiledProgressFlagRule>,
        monotonic: bool,
    ) -> CompiledPath {
        CompiledPath {
            id: FactKey::new("synthetic"),
            role: None,
            kind: crate::quester::path::PathKind::Quest,
            partner: None,
            prereq: Default::default(),
            modal_close: crate::interact::ModalCloseCapability::none(),
            progress_reader: None,
            display_name: Arc::from("Synthetic"),
            tested_stats: None,
            digest: [0; 32],
            eligibility: crate::quester::compile::CompiledEligibility {
                members: false,
                requirements: Arc::from(Vec::new()),
                items: Arc::from(Vec::new()),
            },
            provisioning: crate::quester::compile::CompiledProvisioning {
                path: FactKey::new("synthetic"),
                owns_inventory: true,
                bank: None,
                bank_required: false,
                items: Arc::from(Vec::new()),
                stages: Arc::from(Vec::new()),
                tools: Arc::from(Vec::new()),
                gather_tool_needs: Arc::from(Vec::new()),
                keep_ids: Arc::from(Vec::new()),
                coin_float: 0,
                coin: None,
                loadout_carry: Default::default(),
                managed_items: Arc::from([]),
                carried_items: Arc::from([]),
                food_reserves: None,
                base_spillover_keep: Arc::from(Vec::new()),
                recipes: Default::default(),
                survival: None,
            },
            colour_not_started: FactKey::new("synthetic:0"),
            colour_in_progress: FactKey::new("synthetic:1"),
            colour_complete: FactKey::new("synthetic:2"),
            progress: CompiledProgress {
                binding: FactKey::new("journal:synthetic"),
                role: None,
                colour_not_started: FactKey::new("synthetic:0"),
                colour_in_progress: FactKey::new("synthetic:1"),
                colour_complete: FactKey::new("synthetic:2"),
                stage_keys: Arc::from(vec![
                    FactKey::new("synthetic:0"),
                    FactKey::new("synthetic:1"),
                    FactKey::new("synthetic:2"),
                ]),
                rules: Arc::from(rules),
                flags: Arc::from(flags),
                monotonic,
            },
            prelude: Vec::new(),
            sequences: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn read(path: &CompiledPath, tick: u64, text: &str) -> JournalRead {
        JournalRead {
            quest: path.id.clone(),
            root: 0,
            lines: Arc::from(vec![Arc::<str>::from(text)]),
            colour: None,
            acquired: stamp(tick),
            closed: stamp(tick),
        }
    }
    fn read_lines(path: &CompiledPath, tick: u64, lines: &[&str]) -> JournalRead {
        JournalRead {
            quest: path.id.clone(),
            root: 0,
            lines: Arc::from(
                lines
                    .iter()
                    .map(|line| Arc::<str>::from(*line))
                    .collect::<Vec<_>>(),
            ),
            colour: None,
            acquired: stamp(tick),
            closed: stamp(tick),
        }
    }

    #[test]
    fn observed_numeric_stage_proves_only_its_conservative_own_quest_window() {
        use api::quest_progress::EvidenceProvider;
        use api::selected::{InclusiveRange, QuestGate, StageWindow};
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let mut path = path(
            vec![rule(
                "grail:3",
                &["merlin suggested two things to help find the grail"],
                &[],
                &[],
            )],
            Vec::new(),
            false,
        );
        path.id = FactKey::new("grail");
        path.progress.binding = FactKey::new("journal:grail");
        Arc::make_mut(&mut path.progress.rules)[0].varp = Some(999);
        let read = read(
            &path,
            10,
            "Merlin suggested two things to help find the Grail",
        );
        let mut progress = resolve_journal(&path, &read, None);
        let retained = allocation_counter::measure(|| {
            record_stage_bound(&path, &quests, &mut progress);
        });
        assert_eq!(retained.count_total, 1);
        assert_eq!(retained.bytes_total, 48);
        assert_eq!(retained.bytes_current, 32);
        assert_eq!(progress.signals.len(), 1);
        assert_eq!(
            progress.signals[0].values,
            InclusiveRange {
                min: Some(3),
                max: Some(10)
            }
        );
        let gate = |quest: &str, signal: &str, min, max| {
            QuestGate::Window(StageWindow {
                quest: FactKey::new(quest),
                signal: FactKey::new(signal),
                values: InclusiveRange {
                    min: Some(min),
                    max,
                },
            })
        };
        let floor = stamp(10);
        assert_eq!(
            progress.test_gate(&gate("grail", "grail", 1, Some(10)), stamp(9)),
            Truth::True
        );
        assert_eq!(
            progress.test_gate(&gate("grail", "grail", 1, Some(10)), floor),
            Truth::True
        );
        assert_eq!(
            progress.test_gate(&gate("grail", "grail", 1, Some(10)), stamp(11)),
            Truth::Unknown
        );
        assert_eq!(
            progress.test_gate(&gate("grail", "grail", 3, Some(4)), floor),
            Truth::Unknown
        );
        assert_eq!(
            progress.test_gate(&gate("grail", "grail", 1, Some(2)), floor),
            Truth::False
        );
        assert_eq!(
            progress.test_gate(&gate("ikov", "grail", 1, None), floor),
            Truth::Unknown
        );
        assert_eq!(
            progress.test_gate(&gate("grail", "ikov", 1, None), floor),
            Truth::Unknown
        );
        assert_eq!(
            progress.test_gate(
                &gate("grail", "grail", 1, None),
                EvidenceStamp {
                    run: floor.run.next_session().unwrap(),
                    ..floor
                }
            ),
            Truth::Unknown
        );
        assert_eq!(
            progress
                .observe_gate(&gate("grail", "grail", 1, None), floor)
                .unwrap()
                .observed,
            Some(read.closed)
        );
        let colour = resolve_colour(&path, QuestListStatus::InProgress, floor);
        assert!(colour.signals.is_empty());
        assert_eq!(
            colour.test_gate(&gate("grail", "grail", 1, None), floor),
            Truth::Unknown
        );
    }

    #[test]
    fn unproved_or_mismatched_numeric_key_does_not_add_a_bound() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let priest_facts = quests.quest("priestperil").unwrap();
        assert!(!priest_facts
            .journal_stage_keys
            .iter()
            .any(|proof| proof.stage == "priestperil:60"));
        let mut below_minimum = path(
            vec![rule("priestperil:60", &["quest complete!"], &[], &[])],
            Vec::new(),
            false,
        );
        below_minimum.id = FactKey::new("priestperil");
        below_minimum.progress.binding = FactKey::new("journal:priestperil");
        let mut progress = resolve_journal(
            &below_minimum,
            &read(&below_minimum, 10, "Quest complete!"),
            None,
        );
        record_stage_bound(&below_minimum, &quests, &mut progress);
        assert!(progress.signals.is_empty());
        let ikov_facts = quests.quest("ikov").unwrap();
        assert!(ikov_facts
            .journal_stage_keys
            .iter()
            .any(|proof| proof.stage == "ikov:40"));
        let mut changed_rule = path(
            vec![rule("ikov:40", &["different journal page"], &[], &[])],
            Vec::new(),
            false,
        );
        changed_rule.id = FactKey::new("ikov");
        changed_rule.progress.binding = FactKey::new("journal:ikov");
        let mut progress = resolve_journal(
            &changed_rule,
            &read(&changed_rule, 10, "Different journal page"),
            None,
        );
        record_stage_bound(&changed_rule, &quests, &mut progress);
        assert!(progress.signals.is_empty());
    }

    #[test]
    fn duplicate_stage_rules_with_different_needles_do_not_reuse_first_key_proof() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let mut path = path(
            vec![
                rule(
                    "grail:3",
                    &["merlin suggested two things to help find the grail"],
                    &[],
                    &[],
                ),
                rule("grail:3", &["different journal page"], &[], &[]),
            ],
            Vec::new(),
            false,
        );
        path.id = FactKey::new("grail");
        path.progress.binding = FactKey::new("journal:grail");
        let mut progress = resolve_journal(&path, &read(&path, 10, "Different journal page"), None);
        assert!(matches!(
            &progress.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "grail:3"
        ));
        assert!(matches!(
            &progress.rule,
            Knowledge::Known(stage) if stage.0.as_ref() == "grail:3"
        ));
        record_stage_bound(&path, &quests, &mut progress);
        assert!(progress.signals.is_empty());
    }

    #[test]
    fn monotonic_older_rule_does_not_restamp_carried_numeric_bound() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let mut path = path(
            vec![
                rule(
                    "ikov:40",
                    &["i killed it using arrows made of ice"],
                    &[],
                    &[],
                ),
                rule(
                    "ikov:10",
                    &["lucien has asked me to retrieve the staff of armadyl"],
                    &[],
                    &[],
                ),
            ],
            Vec::new(),
            true,
        );
        path.id = FactKey::new("ikov");
        path.progress.binding = FactKey::new("journal:ikov");
        let mut previous = resolve_journal(
            &path,
            &read(&path, 10, "I killed it using arrows made of ice"),
            None,
        );
        record_stage_bound(&path, &quests, &mut previous);
        assert_eq!(previous.signals.len(), 1);
        assert!(matches!(
            &previous.rule,
            Knowledge::Known(stage) if stage.0.as_ref() == "ikov:40"
        ));
        let read = read(
            &path,
            11,
            "Lucien has asked me to retrieve the Staff of Armadyl",
        );
        let mut carried = resolve_journal(&path, &read, Some(&previous));
        assert!(matches!(
            &carried.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "ikov:40"
        ));
        assert!(matches!(
            &carried.rule,
            Knowledge::Known(stage) if stage.0.as_ref() == "ikov:10"
        ));
        assert_eq!(carried.evidence, read.closed);
        record_stage_bound(&path, &quests, &mut carried);
        assert!(carried.signals.is_empty());
    }

    #[test]
    fn ikov_numeric_journal_bound_works_without_colour_authority() {
        use api::quest_progress::EvidenceProvider;
        use api::selected::{InclusiveRange, QuestGate, StageWindow};
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        assert!(!quests.quest("ikov").unwrap().colour_authoritative);
        let mut path = path(
            vec![rule(
                "ikov:40",
                &["i killed it using arrows made of ice"],
                &[],
                &[],
            )],
            Vec::new(),
            false,
        );
        path.id = FactKey::new("ikov");
        path.progress.binding = FactKey::new("journal:ikov");
        let mut progress = resolve_journal(
            &path,
            &read(&path, 10, "I killed it using arrows made of ice"),
            None,
        );
        record_stage_bound(&path, &quests, &mut progress);
        let gate = |minimum| {
            QuestGate::Window(StageWindow {
                quest: FactKey::new("ikov"),
                signal: FactKey::new("ikov"),
                values: InclusiveRange {
                    min: Some(minimum),
                    max: Some(90),
                },
            })
        };
        assert_eq!(progress.test_gate(&gate(40), stamp(10)), Truth::True);
        assert_eq!(progress.test_gate(&gate(50), stamp(10)), Truth::Unknown);
        assert_eq!(progress.test_gate(&gate(40), stamp(20)), Truth::Unknown);
    }
    #[test]
    fn normalization_joins_wrapped_lines_and_ignores_window_chrome() {
        assert_eq!(
            normalize_text("@red@HELLO|\n World\tagain"),
            "hello world again"
        );
        let lines: Arc<[Arc<str>]> = Arc::from(vec![
            Arc::<str>::from("Close Window"),
            Arc::<str>::from("@red@Speak to"),
            Arc::<str>::from("Aubury"),
        ]);
        assert_eq!(normalize_journal(&lines), "speak to aubury");
        let wrapped_path = path(
            vec![rule("synthetic:1", &["speak to aubury"], &[], &[])],
            Vec::new(),
            false,
        );
        let progress = resolve_journal(
            &wrapped_path,
            &read_lines(&wrapped_path, 1, &["Close Window", "Speak to", "Aubury"]),
            None,
        );
        assert!(matches!(
            &progress.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:1"
        ));
        let chrome_path = path(
            vec![rule("synthetic:1", &["window"], &[], &[])],
            Vec::new(),
            false,
        );
        let chrome = resolve_journal(
            &chrome_path,
            &read_lines(&chrome_path, 1, &["Close Window", "Speak to", "Aubury"]),
            None,
        );
        assert!(matches!(&chrome.stage, Knowledge::Unknown(_)));
    }

    #[test]
    fn any_rule_and_flag_needles_resolve() {
        let path = path(
            vec![rule(
                "synthetic:1",
                &[],
                &["research package", "aubury"],
                &[],
            )],
            vec![CompiledProgressFlagRule {
                flag: FactKey::new("crystals"),
                all: needles(&[]),
                any: needles(&["crystals", "gems"]),
                count: Some(CountCapture { max_digits: 9 }),
            }],
            false,
        );
        let progress = resolve_journal(
            &path,
            &read_lines(
                &path,
                1,
                &["Close Window", "I spoke to", "Aubury", "3 crystals"],
            ),
            None,
        );
        assert!(matches!(
            &progress.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:1"
        ));
        assert_eq!(progress.flags[0].truth, Truth::True);
        assert_eq!(progress.flags[0].count, Some(3));
    }

    #[test]
    fn count_capture_ignores_numbers_on_other_journal_lines() {
        let path = path(
            vec![rule("synthetic:1", &["journal"], &[], &[])],
            vec![CompiledProgressFlagRule {
                flag: FactKey::new("crystals"),
                all: needles(&[]),
                any: needles(&["crystals placed"]),
                count: Some(CountCapture { max_digits: 9 }),
            }],
            false,
        );
        let progress = resolve_journal(
            &path,
            &read_lines(
                &path,
                1,
                &["Close Window", "journal 99", "3 crystals", "placed"],
            ),
            None,
        );
        assert_eq!(progress.flags[0].truth, Truth::True);
        assert_eq!(progress.flags[0].count, Some(3));
    }

    #[test]
    fn normalization_and_no_match_are_explicit() {
        assert_eq!(normalize_text("@red@HELLO|World"), "hello world");
        let path = path(
            vec![rule("synthetic:1", &["hello world"], &[], &[])],
            Vec::new(),
            false,
        );
        let matched = resolve_journal(&path, &read(&path, 1, "@red@HELLO|World"), None);
        assert!(matches!(
            &matched.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:1"
        ));
        let missing = resolve_journal(&path, &read(&path, 2, "unrelated"), None);
        assert!(matches!(&missing.stage, Knowledge::Unknown(_)));
        assert!(matches!(&missing.rule, Knowledge::Unknown(_)));
    }

    #[test]
    fn negation_and_authored_first_win_are_preserved() {
        let path = path(
            vec![
                rule("synthetic:2", &["hello"], &[], &["blocked"]),
                rule("synthetic:1", &["hello"], &[], &[]),
            ],
            Vec::new(),
            false,
        );
        let first = resolve_journal(&path, &read(&path, 1, "hello"), None);
        assert!(matches!(
            &first.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:2"
        ));
        let negated = resolve_journal(&path, &read(&path, 2, "hello blocked"), None);
        assert!(matches!(
            &negated.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:1"
        ));
    }

    #[test]
    fn shadowed_rules_report_unreachable_and_unmatchable_rules() {
        // The Plague City 24/25 shape: an earlier rule's needle is a substring
        // of a later rule's text, so the later rule never wins.
        let shadowed = path(
            vec![
                rule("synthetic:2", &["bravek"], &[], &[]),
                rule("synthetic:1", &["bravek might give me clearance"], &[], &[]),
            ],
            Vec::new(),
            false,
        );
        assert_eq!(
            shadowed.progress.shadowed_rules(),
            vec![ShadowedRule {
                index: 1,
                stage: FactKey::new("synthetic:1"),
                needles: vec![Arc::from("bravek might give me clearance")],
                resolved: Some(FactKey::new("synthetic:2")),
            }]
        );

        // Distinct needles, `not` exclusions and every `any` alternative resolve
        // to their own rule; a rule whose `not` needle sits inside its own
        // `all` can never match and is reported with no winner.
        let unmatchable = path(
            vec![
                rule("synthetic:2", &["hello"], &[], &["blocked"]),
                rule("synthetic:1", &["hello blocked"], &["left", "right"], &[]),
                rule("synthetic:0", &["never clear"], &[], &["clear"]),
            ],
            Vec::new(),
            false,
        );
        assert_eq!(
            unmatchable.progress.shadowed_rules(),
            vec![ShadowedRule {
                index: 2,
                stage: FactKey::new("synthetic:0"),
                needles: vec![Arc::from("never clear")],
                resolved: None,
            }]
        );

        // Needles are joined so no earlier rule can match across two of them.
        let joined = path(
            vec![
                rule("synthetic:2", &["hello world"], &[], &[]),
                rule("synthetic:1", &["hello", "world"], &[], &[]),
            ],
            Vec::new(),
            false,
        );
        assert!(joined.progress.shadowed_rules().is_empty());
    }

    #[test]
    fn flags_and_bounded_counts_are_retained() {
        let path = path(
            vec![rule("synthetic:1", &["journal"], &[], &[])],
            vec![
                CompiledProgressFlagRule {
                    flag: FactKey::new("feather"),
                    all: needles(&[]),
                    any: needles(&["feather"]),
                    count: None,
                },
                CompiledProgressFlagRule {
                    flag: FactKey::new("crystals"),
                    all: needles(&[]),
                    any: needles(&["crystals"]),
                    count: Some(CountCapture { max_digits: 9 }),
                },
            ],
            false,
        );
        let progress = resolve_journal(
            &path,
            &read(&path, 1, "journal 99|have feather|3 crystals placed"),
            None,
        );
        assert_eq!(progress.flags.len(), 2);
        assert_eq!(progress.flags[0].truth, Truth::True);
        assert_eq!(progress.flags[0].count, None);
        assert_eq!(progress.flags[1].truth, Truth::True);
        assert_eq!(progress.flags[1].count, Some(3));
        assert!(progress.signals.is_empty());
        for body in [
            "journal|3 of 7 crystals placed",
            "journal|1234567890 crystals placed",
            "journal|crystals placed",
        ] {
            let progress = resolve_journal(&path, &read(&path, 2, body), None);
            assert_eq!(progress.flags[1].truth, Truth::Unknown);
            assert_eq!(progress.flags[1].count, None);
        }
    }

    #[test]
    fn monotonic_uses_authored_order_not_stage_key_order() {
        let path = path(
            vec![
                rule("synthetic:10", &["new"], &[], &[]),
                rule("synthetic:2", &["old"], &[], &[]),
            ],
            Vec::new(),
            true,
        );
        let old = resolve_journal(&path, &read(&path, 1, "old"), None);
        let forward = resolve_journal(&path, &read(&path, 2, "new"), Some(&old));
        assert!(matches!(
            &forward.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:10"
        ));
        let backward = resolve_journal(&path, &read(&path, 3, "old"), Some(&forward));
        assert!(matches!(
            &backward.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:10"
        ));
    }

    #[test]
    fn colour_resolution_bypasses_rules_and_has_empty_signals() {
        let path = path(Vec::new(), Vec::new(), true);
        let progress = resolve_colour(&path, QuestListStatus::Complete, stamp(1));
        assert!(matches!(
            &progress.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "synthetic:2"
        ));
        assert_eq!(progress.complete, Truth::True);
        assert!(progress.flags.is_empty());
        assert!(progress.signals.is_empty());
    }

    #[test]
    fn released_romeo_juliet_complete_journal_resolves_complete_before_stage_fifty() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let bytes = crate::quester::registry::bundled_path("romeojuliet").unwrap();
        let document = serde_json::from_slice(bytes).unwrap();
        let path =
            crate::quester::compile::compile_uncached_for_test(&document, &selected, &quests)
                .unwrap();
        let completed = resolve_journal(
            &path,
            &read_lines(
                &path,
                1,
                &[
                    "I went to the Apothecary regarding making this cadava potion, and he told me to bring him some cadava berries.",
                    "I was rewarded for all of my help regardless.",
                ],
            ),
            None,
        );
        assert!(matches!(
            &completed.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "romeojuliet:100"
        ));
        assert_eq!(completed.complete, Truth::True);
    }

    #[test]
    fn released_sheep_complete_journal_resolves_complete_not_collect_more() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let bytes = crate::quester::registry::bundled_path("sheep").unwrap();
        let document = serde_json::from_slice(bytes).unwrap();
        let path =
            crate::quester::compile::compile_uncached_for_test(&document, &selected, &quests)
                .unwrap();
        let in_progress = resolve_journal(
            &path,
            &read_lines(
                &path,
                1,
                &[
                    "I asked Farmer Fred, near Lumbridge, for a quest. Fred",
                    "said he'd pay me for shearing his sheep for him!",
                    "I need to collect 20 more balls of wool.",
                ],
            ),
            None,
        );
        assert!(matches!(
            &in_progress.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "sheep:1"
        ));
        assert_eq!(in_progress.complete, Truth::False);
        let completed = resolve_journal(
            &path,
            &read_lines(
                &path,
                2,
                &[
                    "I asked Farmer Fred, near Lumbridge, for a quest. Fred",
                    "said he'd pay me for shearing his sheep for him!",
                    "I brought Farmer Fred 20 balls of wool, and he paid me for",
                    "it!",
                    "QUEST COMPLETE!",
                ],
            ),
            Some(&in_progress),
        );
        assert!(matches!(
            &completed.stage,
            Knowledge::Known(stage) if stage.0.as_ref() == "sheep:2"
        ));
        assert_eq!(completed.complete, Truth::True);
    }

    #[test]
    fn quest_colour_matches_shared_snapshot_lookup_and_stage_colours() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let quests = QuestCatalog::from_identity(selected.quest_identity()).unwrap();
        let facts = quests
            .iter()
            .next()
            .expect("selected quest catalog has rows");
        let mut path = path(Vec::new(), Vec::new(), false);
        path.id = FactKey::new("draft-colour-proof");
        let Knowledge::Known(binding) = &facts.progress_binding else {
            panic!("selected quest has no journal binding");
        };
        path.progress.binding = binding.clone();
        let display = facts.display.to_string();
        let cases = [
            (
                0xF80000,
                QuestListStatus::NotStarted,
                Some(path.colour_not_started.clone()),
            ),
            (
                0xF8F800,
                QuestListStatus::InProgress,
                Some(path.colour_in_progress.clone()),
            ),
            (
                0x00F800,
                QuestListStatus::Complete,
                Some(path.colour_complete.clone()),
            ),
            (0x123456, QuestListStatus::Unknown, None),
        ];

        for (colour, status, stage) in cases {
            let mut snapshot = api::snapshot::GameSnapshot::new();
            snapshot.seed_ingame(2);
            snapshot.seed_quest_statuses(
                vec![api::snapshot::QuestStatusView {
                    component_id: 1,
                    name: display.to_ascii_uppercase(),
                    colour,
                }],
                true,
            );
            let view = SnapshotView::new(Some(&snapshot), stamp(1));

            assert_eq!(quest_colour(&path, &quests, view), Some(status));
            assert_eq!(
                quest_list_status(&quests, facts.id.0.as_ref(), view)
                    .map(|observed| observed.value),
                Some(status)
            );
            assert_eq!(colour_stage(&path, &quests, view), stage);
        }

        let mut missing = api::snapshot::GameSnapshot::new();
        missing.seed_ingame(2);
        missing.seed_quest_statuses(Vec::new(), true);
        assert_eq!(
            quest_colour(&path, &quests, SnapshotView::new(Some(&missing), stamp(1))),
            None
        );
    }
}
