use super::*;

/// One selected-cache object row. Aliases come from generated server data;
/// no runtime normalization or alias invention is applied.
#[derive(Debug, Deserialize)]
pub struct GameItem {
    pub alias: Option<String>,
    pub id: i32,
    pub name: Option<String>,
    pub cost: i32,
    pub stackable: bool,
    pub members: bool,
    pub certificate_link: i32,
    pub certificate_template: i32,
    pub wear_position: i32,
    pub wear_position_2: i32,
    pub wear_position_3: i32,
    /// Whether the object has a male worn model (`manwear != -1`).
    pub worn_model: bool,
    /// Selected content category assigned to this item; absent when the object is uncategorized.
    #[serde(default)]
    pub category: Option<String>,
    /// The engine's decoded trade flag: `tradeable=no`, a nonzero
    /// `dummyitem`, or the note of an untradeable item clears it.
    pub tradeable: bool,
    /// A pile-size model another obj names in `countobj`: it repeats the
    /// base item's name and is not a separate item.
    pub stack_variant: bool,
    /// True when the obj carries `param=destroy_death,^true`; read by the death keep
    /// (`player/scripts/death.rs2:198,211`).
    #[serde(default)]
    pub destroy_death: bool,
}

/// One selected object referenced by a combat fact.
#[derive(Debug, Deserialize, Clone)]
pub struct NamedFact {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StatChange {
    pub stat: String,
    pub base: i32,
    pub percent: i32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StatHeal {
    pub stat: String,
    pub base: i32,
    pub percent: i32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ConsumptionFact {
    pub item: NamedFact,
    pub source_row: String,
    pub source_file: String,
    #[serde(default)]
    pub effect: String,
    /// Nullable eat-delay argument passed by the selected consume.rs2 handler.
    #[serde(default)]
    pub eat_delay_arg: Option<i32>,
    /// Nullable skill/action-delay argument passed by the selected consume.rs2 handler.
    #[serde(default)]
    pub skill_delay_arg: Option<i32>,
    /// Optional consume-message `p_delay` argument; absent source data means no delay call.
    #[serde(default)]
    pub message_delay: Option<i32>,
    #[serde(default)]
    pub stat_change: Vec<StatChange>,
    #[serde(default)]
    pub stat_heal: Vec<StatHeal>,
    #[serde(default)]
    pub heal_energy: Vec<i32>,
    pub qualification: String,
    #[serde(default)]
    pub next_stage: Option<String>,
    #[serde(default)]
    pub dose_family: Option<String>,
    #[serde(default)]
    pub dose_count: Option<u8>,
}

impl ConsumptionFact {
    /// Returns this row's fixed hitpoint heal when its canonical qualification is valid.
    pub fn fixed_hp_heal(&self) -> Option<i32> {
        let heal = self.stat_heal.as_slice();
        (self.qualification == "fixed_hp_heal"
            && heal.len() == 1
            && heal[0].stat == "hitpoints"
            && heal[0].percent == 0
            && heal[0].base > 0)
            .then(|| heal[0].base)
    }
}

pub(super) fn ascii_fold_hash(value: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}
