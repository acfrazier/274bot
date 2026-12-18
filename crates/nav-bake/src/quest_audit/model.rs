use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
pub struct AuditQuestDoc {
    pub id: String,
    pub display: String,
    pub varp: String,
    #[serde(default)]
    pub complete: i32,
    #[serde(default)]
    pub complete_bit: Option<u8>,
    #[serde(default)]
    pub members: bool,
    #[serde(default)]
    pub allow_wilderness: bool,
    #[serde(default)]
    pub min_qp: i32,
    #[serde(default)]
    pub prereqs: Vec<String>,
    #[serde(default)]
    pub skills: Vec<AuditSkillReq>,
    #[serde(default)]
    pub extra_coins: i64,
    #[serde(default)]
    pub must_keep: Vec<String>,
    #[serde(default)]
    pub items: Vec<AuditItemReq>,
    #[serde(default)]
    pub gear: Option<AuditGearSpec>,
    #[serde(default)]
    pub food_hp: Option<i32>,
    #[serde(default)]
    pub reserved_slots: Option<usize>,
    #[serde(default)]
    pub macros: BTreeMap<String, Vec<AuditStep>>,
    #[serde(default)]
    pub sequences: Vec<AuditSequence>,
}

#[derive(Debug, Deserialize)]
pub struct AuditSkillReq {
    pub skill: String,
    pub level: i32,
}

#[derive(Debug, Default, Deserialize)]
pub struct AuditGearSpec {
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub locked_slots: BTreeMap<String, String>,
    #[serde(default)]
    pub forbid_slots: Vec<String>,
}

impl AuditQuestDoc {
    pub fn is_complete(&self, varp_val: i32) -> bool {
        if let Some(bit) = self.complete_bit {
            return bit < 31 && (varp_val & (1i32 << bit)) != 0;
        }
        self.complete > 0 && varp_val >= self.complete
    }

    pub fn expand_macros(&mut self) -> Result<(), String> {
        if self.macros.is_empty() {
            return Ok(());
        }
        let macros = &self.macros;
        for (si, seq) in self.sequences.iter_mut().enumerate() {
            let ctx = format!("{}.seq[{si}]", self.id);
            seq.steps = expand_audit_steps(&seq.steps, macros, 0, &ctx)?;
        }
        Ok(())
    }
}

fn expand_audit_steps(
    steps: &[AuditStep],
    macros: &BTreeMap<String, Vec<AuditStep>>,
    depth: usize,
    ctx: &str,
) -> Result<Vec<AuditStep>, String> {
    if depth > 8 {
        return Err(format!("{ctx}: macro expansion exceeded max depth 8"));
    }
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        match step {
            AuditStep::Call { name, skip_if } => {
                let body = macros
                    .get(name)
                    .ok_or_else(|| format!("{ctx}: unknown macro `{name}`"))?;
                let expanded = expand_audit_steps(body, macros, depth + 1, ctx)?;
                if let Some(cond) = skip_if {
                    out.push(AuditStep::Repeat {
                        until: None,
                        max_iters: 1,
                        steps: expanded,
                        skip_if: Some(cond.clone()),
                    });
                } else {
                    out.extend(expanded);
                }
            }
            AuditStep::Repeat {
                until,
                max_iters,
                steps: inner,
                skip_if,
            } => {
                let expanded = expand_audit_steps(inner, macros, depth + 1, ctx)?;
                out.push(AuditStep::Repeat {
                    until: until.clone(),
                    max_iters: *max_iters,
                    steps: expanded,
                    skip_if: skip_if.clone(),
                });
            }
            other => out.push(other.clone()),
        }
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
pub struct AuditItemReq {
    pub item: String,
    #[serde(default = "one_i32")]
    pub qty: i32,
}

const fn one_i32() -> i32 {
    1
}

#[derive(Debug, Deserialize)]
pub struct AuditSequence {
    pub stage: i32,
    #[serde(default)]
    pub stage_max: Option<i32>,
    #[serde(default)]
    pub steps: Vec<AuditStep>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuditStep {
    Acquire {
        item: String,
        #[serde(default = "one_i32")]
        qty: i32,
        #[serde(default)]
        method: Option<String>,
        #[serde(default)]
        allow_wilderness: Option<bool>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Equip {
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        locked_slots: BTreeMap<String, String>,
        #[serde(default)]
        forbid_slots: Vec<String>,
        #[serde(default)]
        food_hp: Option<i32>,
        #[serde(default)]
        reserved_slots: Option<u8>,
        #[serde(default)]
        min_free_slots: Option<u8>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Walk {
        tile: [i32; 3],
        #[serde(default)]
        radius: i32,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Talk {
        #[serde(default)]
        npc: Option<String>,
        #[serde(default)]
        npc_id: Option<i32>,
        #[serde(default)]
        action: Option<String>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default)]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        continue_only: bool,
        #[serde(default)]
        until_dialog: Option<String>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Interact {
        target_kind: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        id: Option<i32>,
        action: String,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default)]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        until_item: Option<String>,
        #[serde(default = "one_i32")]
        until_qty: i32,
        #[serde(default)]
        until_in_area: Option<[i32; 5]>,
        #[serde(default)]
        until_not_in_area: Option<[i32; 5]>,
        #[serde(default)]
        allow_wilderness: Option<bool>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Use {
        item: String,
        target_kind: String,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        target_id: Option<i32>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default)]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        repeat: Option<u32>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Combat {
        #[serde(default)]
        npc: Option<String>,
        #[serde(default)]
        npc_id: Option<i32>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default)]
        radius: i32,
        #[serde(default)]
        loot: Option<String>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Widget {
        #[serde(default)]
        target_kind: Option<String>,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        target_id: Option<i32>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default)]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        until_chat: Option<String>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Custom {
        handler: String,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Wait {
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Repeat {
        #[serde(default)]
        until: Option<serde_json::Value>,
        #[serde(default = "default_repeat_max")]
        max_iters: u16,
        #[serde(default)]
        steps: Vec<AuditStep>,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
    Call {
        name: String,
        #[serde(default)]
        skip_if: Option<serde_json::Value>,
    },
}

const fn default_repeat_max() -> u16 {
    20
}

impl AuditStep {
    pub fn tile_and_radius(&self) -> Option<([i32; 3], i32)> {
        match self {
            Self::Walk { tile, radius, .. } => Some((*tile, *radius)),
            Self::Talk { tile, radius, .. }
            | Self::Interact { tile, radius, .. }
            | Self::Use { tile, radius, .. }
            | Self::Combat { tile, radius, .. }
            | Self::Widget { tile, radius, .. } => tile.map(|t| (t, *radius)),
            Self::Acquire { .. }
            | Self::Equip { .. }
            | Self::Custom { .. }
            | Self::Wait { .. }
            | Self::Repeat { .. }
            | Self::Call { .. } => None,
        }
    }

    pub fn skip_if(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Acquire { skip_if, .. }
            | Self::Equip { skip_if, .. }
            | Self::Walk { skip_if, .. }
            | Self::Talk { skip_if, .. }
            | Self::Interact { skip_if, .. }
            | Self::Use { skip_if, .. }
            | Self::Combat { skip_if, .. }
            | Self::Widget { skip_if, .. }
            | Self::Custom { skip_if, .. }
            | Self::Wait { skip_if, .. }
            | Self::Repeat { skip_if, .. }
            | Self::Call { skip_if, .. } => skip_if.as_ref(),
        }
    }
}
