use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::scenario_luau) enum SetVarConfirmation {
    State,
    Operation,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) enum ExpectedValue {
    Integer(i32),
    String(String),
}

impl ExpectedValue {
    pub(in crate::scenario_luau) fn text(&self) -> String {
        match self {
            Self::Integer(value) => value.to_string(),
            Self::String(value) => value.clone(),
        }
    }

    pub(in crate::scenario_luau) fn json_value(&self) -> Value {
        match self {
            Self::Integer(value) => json!(value),
            Self::String(value) => json!(value),
        }
    }
}

pub(in crate::scenario_luau) enum PreparedSeed {
    Teleport {
        x: i32,
        z: i32,
        level: i32,
    },
    Give {
        alias: String,
        item_id: i32,
        count: i32,
    },
    GiveBank {
        alias: String,
        item_id: i32,
        count: i32,
    },
    ClearInventory,
    ClearBank,
    SetStat {
        skill: String,
        skill_id: i32,
        level: i32,
        xp_tenths: i32,
    },
    ResetAndAdvanceStat {
        skill: String,
        skill_id: i32,
        level: i32,
        xp_tenths: i32,
    },
    SetVar {
        variable: VariableDefinition,
        value: i32,
        confirmation: SetVarConfirmation,
    },
    EnergyFullRunOn {
        run_varp_id: i32,
        run_on_value: i32,
    },
}

impl PreparedSeed {
    pub(in crate::scenario_luau) fn domain_selection(&self) -> DecodedDomainSelection {
        match self {
            Self::Give { .. } | Self::ClearInventory => {
                DecodedDomainSelection::new().carried_inventory()
            }
            Self::SetStat { skill_id, .. } | Self::ResetAndAdvanceStat { skill_id, .. } => {
                DecodedDomainSelection::new().stat_skill(*skill_id)
            }
            Self::SetVar {
                variable,
                confirmation: SetVarConfirmation::Operation,
                ..
            } if variable.transmit => DecodedDomainSelection::new().varp(variable.base_varp),
            Self::EnergyFullRunOn { run_varp_id, .. } => {
                DecodedDomainSelection::new().varp(*run_varp_id)
            }
            Self::Teleport { .. }
            | Self::GiveBank { .. }
            | Self::ClearBank
            | Self::SetVar { .. } => DecodedDomainSelection::new(),
        }
    }
}

pub(in crate::scenario_luau) struct GetVarWait {
    pub(in crate::scenario_luau) prefix: String,
    pub(in crate::scenario_luau) expected: ExpectedValue,
    pub(in crate::scenario_luau) expected_text: String,
    pub(in crate::scenario_luau) chat_sequence: Option<i32>,
}

impl GetVarWait {
    pub(in crate::scenario_luau) fn new(
        name: &str,
        expected: ExpectedValue,
        chat_sequence: Option<i32>,
    ) -> Self {
        let prefix = format!("get {name}: ");
        let expected_text = expected.text();
        Self {
            prefix,
            expected,
            expected_text,
            chat_sequence,
        }
    }

    pub(in crate::scenario_luau) fn observe_reply(
        &self,
        snapshot: &GameSnapshot,
    ) -> Result<Option<GetVarReply>, String> {
        let mut found = None;
        for line in snapshot.chat_lines() {
            if line.type_ != 0 || !sequence_after(line.sequence, self.chat_sequence) {
                continue;
            }
            if line.text == ACCESS_REFUSAL {
                return Err("getvar was refused by the selected engine".into());
            }
            let Some(actual) = line.text.strip_prefix(&self.prefix) else {
                continue;
            };
            if found.is_some() {
                return Err("multiple fresh getvar replies make the result ambiguous".into());
            }
            if actual != self.expected_text {
                return Err("fresh getvar reply does not equal the requested value".into());
            }
            found = Some(GetVarReply {
                line: line.text.clone(),
                sequence: line.sequence,
                value: self.expected.clone(),
            });
        }
        Ok(found)
    }
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct GetVarReply {
    pub(in crate::scenario_luau) line: String,
    pub(in crate::scenario_luau) sequence: i32,
    pub(in crate::scenario_luau) value: ExpectedValue,
}

pub struct PendingGetvar {
    pub(in crate::scenario_luau) why: Box<str>,
    pub(in crate::scenario_luau) artifact_sha256: Box<str>,
    pub(in crate::scenario_luau) baseline: ScenarioObserveWatermark,
    pub(in crate::scenario_luau) start_tick: u32,
    pub(in crate::scenario_luau) tick_budget: u32,
    pub(in crate::scenario_luau) command: String,
    pub(in crate::scenario_luau) definition: VariableDefinition,
    pub(in crate::scenario_luau) readback: GetVarWait,
    pub(in crate::scenario_luau) reply: Option<GetVarReply>,
}

impl PendingGetvar {
    pub fn poll(
        &mut self,
        snapshot: &GameSnapshot,
        watermark: ScenarioObserveWatermark,
    ) -> Result<Option<Value>, String> {
        check_watermark(&self.baseline, &watermark)?;
        if has_fresh_access_refusal(snapshot, self.readback.chat_sequence) {
            return Err("getvar was refused by the selected engine".into());
        }
        if self.reply.is_none() {
            self.reply = self.readback.observe_reply(snapshot)?;
        }
        if let Some(reply) = &self.reply {
            let protected_varbit = self.definition.protect && self.definition.start_bit.is_some();
            if !protected_varbit || protected_effects_match(&self.definition, snapshot) {
                return Ok(Some(json!({
                    "operation": "server_var",
                    "status": "confirmed",
                    "confirmation": "fresh-getvar-reply",
                    "claim": "established-state",
                    "why": self.why.as_ref(),
                    "name": self.definition.name,
                    "expected": self.readback.expected.json_value(),
                    "observed": reply.value.json_value(),
                    "reply": reply.line,
                    "chat_sequence": reply.sequence,
                    "command": self.command,
                    "artifact_sha256": self.artifact_sha256.as_ref(),
                    "protected_varbit_effects_observed": protected_varbit,
                })));
            }
        }
        let elapsed = snapshot.tick().wrapping_sub(self.start_tick);
        if elapsed >= self.tick_budget {
            return Err(
                "server_var did not satisfy its exact reply and protected-path effects within 20 observed ticks"
                    .into(),
            );
        }
        Ok(None)
    }
}

pub struct PendingSeed {
    pub(in crate::scenario_luau) operation: BuiltinSeed,
    pub(in crate::scenario_luau) why: Box<str>,
    pub(in crate::scenario_luau) artifact_sha256: Box<str>,
    pub(in crate::scenario_luau) baseline: ScenarioObserveWatermark,
    pub(in crate::scenario_luau) start_tick: u32,
    pub(in crate::scenario_luau) chat_sequence: Option<i32>,
    pub(in crate::scenario_luau) tick_budget: u32,
    pub(in crate::scenario_luau) action: PendingAction,
}

pub(in crate::scenario_luau) enum PendingAction {
    Teleport {
        x: i32,
        z: i32,
        level: i32,
        command: String,
    },
    Give {
        alias: String,
        item_id: i32,
        count: i32,
        before_count: i64,
        command: String,
        receipt: Option<InventoryObservation>,
    },
    GiveBank {
        alias: String,
        item_id: i32,
        count: i32,
        command: String,
    },
    ClearInventory {
        command: String,
        reply: Option<ChatObservation>,
        receipt: Option<InventoryObservation>,
    },
    ClearBank {
        command: String,
    },
    Stat {
        skill: String,
        skill_id: i32,
        level: i32,
        xp_wire: i32,
        command: String,
        receipt: Option<StatObservation>,
    },
    SetVar {
        variable: VariableDefinition,
        value: i32,
        confirmation: SetVarConfirmation,
        set_command: String,
        get_command: String,
        readback: GetVarWait,
        readback_reply: Option<GetVarReply>,
        receipt: Option<VarpObservation>,
    },
    EnergyFullRunOn {
        command: String,
        run_varp_id: i32,
        run_on_value: i32,
        reply: Option<ChatObservation>,
        receipt: Option<VarpObservation>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::scenario_luau) struct DomainReceipt {
    pub(in crate::scenario_luau) source_serial: u64,
    pub(in crate::scenario_luau) application_serial: u64,
    pub(in crate::scenario_luau) application_order: u32,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct InventoryObservation {
    pub(in crate::scenario_luau) receipt: DomainReceipt,
    pub(in crate::scenario_luau) component: i32,
    pub(in crate::scenario_luau) slot: Option<usize>,
    pub(in crate::scenario_luau) item_id: Option<i32>,
    pub(in crate::scenario_luau) count: Option<i32>,
    pub(in crate::scenario_luau) form: &'static str,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct StatObservation {
    pub(in crate::scenario_luau) receipt: DomainReceipt,
    pub(in crate::scenario_luau) skill_id: i32,
    pub(in crate::scenario_luau) current_level: i32,
    pub(in crate::scenario_luau) wire_xp: i32,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct VarpObservation {
    pub(in crate::scenario_luau) receipt: DomainReceipt,
    pub(in crate::scenario_luau) id: i32,
    pub(in crate::scenario_luau) value: i32,
}

#[derive(Debug, Clone)]
pub(in crate::scenario_luau) struct ChatObservation {
    pub(in crate::scenario_luau) line: String,
    pub(in crate::scenario_luau) sequence: i32,
}
