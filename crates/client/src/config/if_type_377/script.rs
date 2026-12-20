use std::ops::Range;

/// Revision-377 `Client.executeClientScript` instruction IDs.
///
/// These IDs are source-derived from revision-377 `client/Client.java:11184-11297`.
/// Client-Java 289 `client/Client.java:10286-10399` also uses IDs 0-20,
/// but an unrecognized 377 word is never assigned 289 semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ScriptOpcode377 {
    Terminate = 0,
    SkillLevel = 1,
    SkillBaseLevel = 2,
    SkillExperience = 3,
    ComponentInventoryCount = 4,
    Varp = 5,
    ExperienceForNextLevel = 6,
    VarpPercent = 7,
    CombatLevel = 8,
    TotalSkillLevel = 9,
    ComponentInventoryContains = 10,
    RunEnergy = 11,
    RunWeight = 12,
    VarpBit = 13,
    Varbit = 14,
    Subtract = 15,
    Divide = 16,
    Multiply = 17,
    PlayerTileX = 18,
    PlayerTileZ = 19,
    Literal = 20,
}

const OPCODES: [ScriptOpcode377; 21] = [
    ScriptOpcode377::Terminate,
    ScriptOpcode377::SkillLevel,
    ScriptOpcode377::SkillBaseLevel,
    ScriptOpcode377::SkillExperience,
    ScriptOpcode377::ComponentInventoryCount,
    ScriptOpcode377::Varp,
    ScriptOpcode377::ExperienceForNextLevel,
    ScriptOpcode377::VarpPercent,
    ScriptOpcode377::CombatLevel,
    ScriptOpcode377::TotalSkillLevel,
    ScriptOpcode377::ComponentInventoryContains,
    ScriptOpcode377::RunEnergy,
    ScriptOpcode377::RunWeight,
    ScriptOpcode377::VarpBit,
    ScriptOpcode377::Varbit,
    ScriptOpcode377::Subtract,
    ScriptOpcode377::Divide,
    ScriptOpcode377::Multiply,
    ScriptOpcode377::PlayerTileX,
    ScriptOpcode377::PlayerTileZ,
    ScriptOpcode377::Literal,
];

impl ScriptOpcode377 {
    /// Return only opcodes present in the 377 Java evaluator.
    pub fn from_id(id: i32) -> Option<Self> {
        usize::try_from(id)
            .ok()
            .and_then(|index| OPCODES.get(index).copied())
    }

    fn operand_words(self) -> usize {
        match self {
            Self::SkillLevel
            | Self::SkillBaseLevel
            | Self::SkillExperience
            | Self::Varp
            | Self::ExperienceForNextLevel
            | Self::VarpPercent
            | Self::Varbit => 1,
            Self::ComponentInventoryCount | Self::ComponentInventoryContains | Self::VarpBit => 2,
            Self::Literal => 1,
            Self::Terminate
            | Self::CombatLevel
            | Self::TotalSkillLevel
            | Self::RunEnergy
            | Self::RunWeight
            | Self::Subtract
            | Self::Divide
            | Self::Multiply
            | Self::PlayerTileX
            | Self::PlayerTileZ => 0,
        }
    }
}

/// A source-word span for one parsed script instruction.
#[derive(Debug, PartialEq, Eq)]
pub struct ScriptInstruction377 {
    pub opcode: ScriptOpcode377,
    pub word_index: usize,
    pub operands: Range<usize>,
}

/// A malformed or unknown script word. The original script words remain
/// untouched in `IfType377::scripts`; this parser does not evaluate them.
#[derive(Debug, PartialEq, Eq)]
pub enum ScriptParseError377 {
    UnknownOpcode {
        word_index: usize,
        opcode: i32,
    },
    TruncatedOperands {
        word_index: usize,
        opcode: ScriptOpcode377,
        required: usize,
        available: usize,
    },
}

pub(super) fn walk_script_words(
    words: &[i32],
    mut visit: impl FnMut(ScriptOpcode377, usize, Range<usize>),
) -> Result<(), ScriptParseError377> {
    let mut cursor = 0;
    while cursor < words.len() {
        let word_index = cursor;
        let raw_opcode = words[cursor];
        let opcode =
            ScriptOpcode377::from_id(raw_opcode).ok_or(ScriptParseError377::UnknownOpcode {
                word_index,
                opcode: raw_opcode,
            })?;
        cursor += 1;
        if opcode == ScriptOpcode377::Terminate {
            visit(opcode, word_index, cursor..cursor);
            return Ok(());
        }
        let operand_count = opcode.operand_words();
        let available = words.len() - cursor;
        if available < operand_count {
            return Err(ScriptParseError377::TruncatedOperands {
                word_index,
                opcode,
                required: operand_count,
                available,
            });
        }
        let operands = cursor..cursor + operand_count;
        visit(opcode, word_index, operands.clone());
        cursor = operands.end;
    }
    Ok(())
}

/// Parse instruction boundaries from the 377 Java opcode table. Parsing stops
/// at Java's opcode-0 terminator. Unknown opcodes and short operands are errors.
pub fn parse_script_377(words: &[i32]) -> Result<Vec<ScriptInstruction377>, ScriptParseError377> {
    let mut instructions = Vec::new();
    walk_script_words(words, |opcode, word_index, operands| {
        instructions.push(ScriptInstruction377 {
            opcode,
            word_index,
            operands,
        });
    })?;
    Ok(instructions)
}
