use std::collections::BTreeMap;

use api::snapshot::ItemContainer;
use serde_json::Value;

use super::super::super::fixtures::{self, MAX_COMMAND_BYTES};
use super::state::ResolvedStateMatch;
use super::NameTable;

#[derive(Debug, Clone)]
pub(super) struct PackOperation {
    pub(super) name: String,
    pub(super) template: String,
    pub(super) compiled_template: Template,
    pub(super) params: BTreeMap<String, ParamKind>,
    pub(super) effects: Vec<String>,
    pub(super) precondition: Precondition,
    pub(super) scope: Scope,
    pub(super) confirmation: Confirmation,
}

#[derive(Debug, Clone)]
pub(super) enum ParamKind {
    Name(NameTable),
    Int { min: i32, max: i32 },
    Skill,
    Tile,
}

#[derive(Debug, Clone)]
pub(super) enum Precondition {
    None,
    FixtureIdle,
}

impl Precondition {
    pub(super) const fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FixtureIdle => "fixture-idle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    OwnAccount,
    World,
}

impl Scope {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::OwnAccount => "own-account",
            Self::World => "world",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Confirmation {
    pub(super) reply: Option<String>,
    pub(super) state: Vec<StateMatchSpec>,
}

impl Confirmation {
    pub(super) fn label(&self) -> &'static str {
        if !self.state.is_empty() {
            "established-state"
        } else if self.reply.is_some() {
            "reply-seen"
        } else {
            "unconfirmed"
        }
    }

    pub(super) fn rejects_confirmed_only(&self) -> bool {
        self.state.is_empty()
    }
}

#[derive(Debug, Clone)]
pub(super) enum StateMatchSpec {
    ItemCount {
        item: String,
        container: ItemContainer,
        count: i32,
    },
    Stat {
        skill: String,
        base: i32,
        effective: i32,
        xp: i32,
    },
    Tile {
        x: i32,
        z: i32,
        level: i32,
    },
    Var {
        name: String,
        value: i32,
    },
}

#[derive(Debug, Clone)]
pub(super) struct Template {
    pub(super) parts: Vec<TemplatePart>,
}

#[derive(Debug, Clone)]
pub(super) enum TemplatePart {
    Literal(String),
    Parameter(String),
}

impl Template {
    pub(super) fn expand(&self, values: &BTreeMap<String, String>) -> Result<String, String> {
        // R289/R377 engine/src/network/game/client/handler/ClientCheatHandler.ts:41-47 rejects lines over 80 bytes.
        let mut command = String::with_capacity(MAX_COMMAND_BYTES);
        for part in &self.parts {
            let text = match part {
                TemplatePart::Literal(text) => text.as_str(),
                TemplatePart::Parameter(name) => values
                    .get(name)
                    .map(String::as_str)
                    .ok_or_else(|| format!("seed pack template parameter {name} is unresolved"))?,
            };
            if command.len().saturating_add(text.len()) > MAX_COMMAND_BYTES {
                return Err("seed pack command exceeds the engine's 80-byte line limit".into());
            }
            command.push_str(text);
        }
        fixtures::checked_command(command)
    }
}

#[derive(Debug)]
pub(super) struct ResolvedOperation {
    pub(super) command: String,
    pub(super) resolved_arguments: Value,
    pub(super) state: Vec<ResolvedStateMatch>,
}
