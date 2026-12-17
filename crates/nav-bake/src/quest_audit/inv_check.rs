use super::model::{AuditQuestDoc, AuditStep};
use super::AuditFinding;
use std::collections::HashSet;

struct InvState {
    seeded_bank: HashSet<String>,
    must_keep: HashSet<String>,
    withdrawn: HashSet<String>,
    possibly_banked: HashSet<String>,
}

impl InvState {
    fn acquire_item(&mut self, raw: &str) {
        let key = raw.to_ascii_lowercase();
        self.possibly_banked.remove(&key);
        self.withdrawn.insert(key);
    }

    fn mark_equip_deposit(&mut self) {
        for item in &self.withdrawn {
            if item != "coins" && !self.must_keep.contains(item) {
                self.possibly_banked.insert(item.clone());
            }
        }
    }

    fn check_needed(&self, raw: &str, ctx: &str, out: &mut Vec<AuditFinding>) {
        let key = raw.to_ascii_lowercase();
        if !self.seeded_bank.contains(&key) {
            return;
        }
        if !self.withdrawn.contains(&key) {
            out.push(AuditFinding::new(
                "INV-UNWITHDRAWN",
                ctx,
                format!("item `{raw}` is seeded in top-level `items` (bank) but used without any prior `acquire` step"),
            ));
        } else if self.possibly_banked.contains(&key) {
            out.push(AuditFinding::new(
                "INV-MUSTKEEP",
                ctx,
                format!("item `{raw}` was acquired before an `equip` step, used after it, and is not listed in `must_keep` (equip may bank it)"),
            ));
        }
    }
}

pub fn check_quest_inv(doc: &AuditQuestDoc, out: &mut Vec<AuditFinding>) {
    let mut state = InvState {
        seeded_bank: doc
            .items
            .iter()
            .map(|r| r.item.to_ascii_lowercase())
            .collect(),
        must_keep: doc
            .must_keep
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect(),
        withdrawn: HashSet::from(["coins".to_owned()]),
        possibly_banked: HashSet::new(),
    };

    for (si, seq) in doc.sequences.iter().enumerate() {
        for (ti, step) in seq.steps.iter().enumerate() {
            let ctx = format!("seq[{si}](s={}).step[{ti}]", seq.stage);
            apply_step(&mut state, step, &ctx, out);
        }
    }
}

fn apply_step(state: &mut InvState, step: &AuditStep, ctx: &str, out: &mut Vec<AuditFinding>) {
    match step {
        AuditStep::Acquire { item, .. } => state.acquire_item(item),
        AuditStep::Equip {
            food_hp,
            min_free_slots,
            locked_slots,
            ..
        } => apply_equip(state, *food_hp, *min_free_slots, locked_slots),
        AuditStep::Combat { loot: Some(l), .. } => state.acquire_item(l),
        AuditStep::Interact {
            target_kind,
            name,
            until_item,
            ..
        } => apply_interact(
            state,
            target_kind,
            name.as_deref(),
            until_item.as_deref(),
            ctx,
            out,
        ),
        AuditStep::Use {
            item,
            target_kind,
            target,
            ..
        } => apply_use(state, item, target_kind, target.as_deref(), ctx, out),
        _ => {}
    }
}

fn apply_equip(
    state: &mut InvState,
    food_hp: Option<i32>,
    min_free_slots: Option<u8>,
    locked_slots: &std::collections::BTreeMap<String, String>,
) {
    if food_hp.is_some_and(|h| h > 0) || min_free_slots.is_some() {
        state.mark_equip_deposit();
    }
    for val in locked_slots.values() {
        state.acquire_item(val);
    }
}

fn apply_interact(
    state: &mut InvState,
    target_kind: &str,
    name: Option<&str>,
    until_item: Option<&str>,
    ctx: &str,
    out: &mut Vec<AuditFinding>,
) {
    if target_kind == "item" {
        if let Some(raw) = name {
            state.check_needed(raw, ctx, out);
        }
    }
    if let Some(u) = until_item {
        state.acquire_item(u);
    }
}

fn apply_use(
    state: &mut InvState,
    item: &str,
    target_kind: &str,
    target: Option<&str>,
    ctx: &str,
    out: &mut Vec<AuditFinding>,
) {
    state.check_needed(item, ctx, out);
    if target_kind == "item" {
        if let Some(t) = target {
            state.check_needed(t, ctx, out);
        }
    }
}
