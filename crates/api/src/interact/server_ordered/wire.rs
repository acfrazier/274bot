//! Private serde wire decoders for the selected catalog facts.

use super::bank::{
    BankContract, BankerPageProof, ContractIdentity, KnifeContract, NumericLocContract,
};
use super::contracts::{
    ButtonType, ComponentType, ContractBasis, ContractComponent, ContractCondition, ContractEntry,
    ContractKey, ContractPredecessor,
};
use super::props::{ComponentProperties, ComponentPropertyValues};
use crate::selected::SourceSpan;
use serde::de::{DeserializeSeed, SeqAccess, Visitor};
use serde::Deserialize;
use std::marker::PhantomData;

pub(super) trait DecodeFact: Sized {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;
}

struct FactSeed<T>(PhantomData<T>);

impl<'de, T: DecodeFact> DeserializeSeed<'de> for FactSeed<T> {
    type Value = T;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        T::decode(deserializer)
    }
}

pub(super) fn decode_list<'de, D: serde::Deserializer<'de>, T: DecodeFact>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    struct Facts<T>(PhantomData<T>);
    impl<'de, T: DecodeFact> Visitor<'de> for Facts<T> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("selected catalog facts")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Vec<T>, A::Error> {
            let mut facts = Vec::new();
            while let Some(fact) = sequence.next_element_seed(FactSeed(PhantomData))? {
                facts.push(fact);
            }
            Ok(facts)
        }
    }
    deserializer.deserialize_seq(Facts(PhantomData))
}

#[derive(Deserialize)]
#[serde(remote = "ComponentProperties", transparent)]
struct PropertiesWire {
    inner: ComponentPropertyValues,
}

#[derive(Deserialize)]
#[serde(remote = "ContractCondition", deny_unknown_fields)]
struct ConditionWire {
    name: String,
    basis: ContractBasis,
    sources: Vec<SourceSpan>,
}

impl DecodeFact for ContractCondition {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ConditionWire::deserialize(deserializer)
    }
}

#[derive(Deserialize)]
#[serde(remote = "ContractComponent", deny_unknown_fields)]
struct ComponentWire {
    alias: String,
    id: i32,
    root_alias: String,
    root_id: i32,
    parent_id: Option<i32>,
    ancestor_ids: Vec<i32>,
    component_type: ComponentType,
    button_type: ButtonType,
    client_code: i32,
    width: i32,
    height: i32,
    #[serde(deserialize_with = "PropertiesWire::deserialize")]
    properties: ComponentProperties,
    source: Vec<SourceSpan>,
}

impl DecodeFact for ContractComponent {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ComponentWire::deserialize(deserializer)
    }
}

#[derive(Deserialize)]
#[serde(remote = "ContractPredecessor", deny_unknown_fields)]
struct PredecessorWire {
    from: String,
    to: String,
    basis: ContractBasis,
    synchronous: bool,
    sources: Vec<SourceSpan>,
}

impl DecodeFact for ContractPredecessor {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        PredecessorWire::deserialize(deserializer)
    }
}

#[derive(Deserialize)]
#[serde(remote = "ContractEntry", deny_unknown_fields)]
struct EntryWire {
    key: ContractKey,
    components: Vec<String>,
    #[serde(deserialize_with = "decode_list")]
    server_predicates: Vec<ContractCondition>,
    #[serde(deserialize_with = "decode_list")]
    predecessors: Vec<ContractPredecessor>,
    max_packet_cost: u8,
    #[serde(deserialize_with = "decode_list")]
    outcome: Vec<ContractCondition>,
    deadline_ticks: Option<u8>,
    recovery_count: u8,
    #[serde(deserialize_with = "decode_list")]
    cleanup_effects: Vec<ContractCondition>,
    sources: Vec<SourceSpan>,
}

impl DecodeFact for ContractEntry {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        EntryWire::deserialize(deserializer)
    }
}

#[derive(Deserialize)]
#[serde(remote = "BankerPageProof", deny_unknown_fields)]
struct PageWire {
    text: String,
    font_alias: String,
    font_id: i32,
    mesanim_alias: String,
    mesanim_id: i32,
    line_width: i32,
    max_lines: u16,
    line_count: u16,
    page_count: u16,
    split_lines: Vec<String>,
    page_root_alias: String,
    continue_component_alias: String,
    sources: Vec<SourceSpan>,
}

pub(super) fn decode_page<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BankerPageProof>, D::Error> {
    #[derive(Deserialize)]
    struct Page(#[serde(with = "PageWire")] BankerPageProof);
    Ok(Option::<Page>::deserialize(deserializer)?.map(|page| page.0))
}

#[derive(Deserialize)]
#[serde(remote = "ContractIdentity", deny_unknown_fields)]
struct IdentityWire {
    alias: String,
    id: i32,
}

impl DecodeFact for ContractIdentity {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        IdentityWire::deserialize(deserializer)
    }
}

#[derive(Deserialize)]
#[serde(remote = "KnifeContract", deny_unknown_fields)]
pub(super) struct KnifeWire {
    #[serde(with = "IdentityWire")]
    knife: ContractIdentity,
    #[serde(deserialize_with = "decode_list")]
    logs: Vec<ContractIdentity>,
    sources: Vec<SourceSpan>,
}

#[derive(Deserialize)]
#[serde(remote = "BankContract", deny_unknown_fields)]
pub(super) struct BankWire {
    #[serde(with = "IdentityWire")]
    mode_varp: ContractIdentity,
    item_mode: i32,
    note_mode: i32,
    #[serde(with = "IdentityWire")]
    main_component: ContractIdentity,
    #[serde(with = "IdentityWire")]
    side_component: ContractIdentity,
    withdraw_x_op: u8,
    deposit_x_op: u8,
    deposit_all_op: u8,
    sources: Vec<SourceSpan>,
}

#[derive(Deserialize)]
#[serde(remote = "NumericLocContract", deny_unknown_fields)]
struct LocWire {
    alias: String,
    id: i32,
    operation: u8,
    action: String,
    sources: Vec<SourceSpan>,
}

impl DecodeFact for NumericLocContract {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        LocWire::deserialize(deserializer)
    }
}
