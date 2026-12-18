//! Positive NPC admission rows. Full closure evidence is development-only.

use serde::Deserialize;

use super::ContractError;
use crate::random::RandomEventIds;

/// One numeric operation admitted by the complete selected transform proof.
///
/// This type cannot be constructed by an external consumer.
/// ```compile_fail
/// let _: api::interact::server_ordered::NpcTransformAction =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct NpcTransformAction {
    npc_type_id: i32,
    slot: u8,
}

impl NpcTransformAction {
    /// Return the selected NPC type identity.
    pub fn npc_type_id(&self) -> i32 {
        self.npc_type_id
    }

    /// Return the proved one-based operation slot.
    pub fn slot(&self) -> u8 {
        self.slot
    }
}

/// One built-in Gatherer fishing slot admitted from its selected ordinary NPC type.
///
/// This narrow row does not establish a complete transform closure. Only the
/// built-in Gatherer knife-arm dispatcher may use it.
///
/// ```compile_fail
/// let _: api::interact::server_ordered::BuiltinGathererFishingOperation =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct BuiltinGathererFishingOperation {
    npc_type_id: i32,
    slot: u8,
}

impl BuiltinGathererFishingOperation {
    /// Return the selected NPC type identity.
    pub fn npc_type_id(&self) -> i32 {
        self.npc_type_id
    }

    /// Return the proved one-based fishing operation slot.
    pub fn slot(&self) -> u8 {
        self.slot
    }
}

#[derive(Deserialize)]
#[serde(remote = "NpcTransformAction", deny_unknown_fields)]
struct ActionWire {
    npc_type_id: i32,
    slot: u8,
}

impl super::wire::DecodeFact for NpcTransformAction {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ActionWire::deserialize(deserializer)
    }
}

#[derive(Deserialize)]
#[serde(remote = "BuiltinGathererFishingOperation", deny_unknown_fields)]
struct BuiltinFishingWire {
    npc_type_id: i32,
    slot: u8,
}

impl super::wire::DecodeFact for BuiltinGathererFishingOperation {
    fn decode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        BuiltinFishingWire::deserialize(deserializer)
    }
}

/// The runtime subset of the generated NPC proof, shared by the selected catalog.
///
/// ```compile_fail
/// let _: api::interact::server_ordered::NpcTransformEvidence =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct NpcTransformEvidence {
    schema: u16,
    operations: Vec<NpcTransformAction>,
    /// Static selected-content fishing slots for the built-in Gatherer only.
    builtin_gatherer_fishing_operations: Vec<BuiltinGathererFishingOperation>,
}

#[derive(Deserialize)]
#[serde(remote = "NpcTransformEvidence", deny_unknown_fields)]
pub(super) struct EvidenceWire {
    schema: u16,
    #[serde(deserialize_with = "super::wire::decode_list")]
    operations: Vec<NpcTransformAction>,
    #[serde(deserialize_with = "super::wire::decode_list")]
    builtin_gatherer_fishing_operations: Vec<BuiltinGathererFishingOperation>,
}

impl NpcTransformEvidence {
    /// Borrow only the operations with complete positive closure proofs.
    pub fn operations(&self) -> &[NpcTransformAction] {
        &self.operations
    }

    /// Borrow the selected-content fishing slots available only to the built-in Gatherer.
    pub fn builtin_gatherer_fishing_operations(&self) -> &[BuiltinGathererFishingOperation] {
        &self.builtin_gatherer_fishing_operations
    }

    pub(super) fn builtin_gatherer_fishing_operation(
        &self,
        npc_type_id: i32,
        slot: u8,
    ) -> Option<&BuiltinGathererFishingOperation> {
        self.builtin_gatherer_fishing_operations
            .binary_search_by_key(&(npc_type_id, slot), |action| {
                (action.npc_type_id, action.slot)
            })
            .ok()
            .map(|index| &self.builtin_gatherer_fishing_operations[index])
    }

    pub(super) fn operation(&self, npc_type_id: i32, slot: u8) -> Option<&NpcTransformAction> {
        self.operations
            .binary_search_by_key(&(npc_type_id, slot), |action| {
                (action.npc_type_id, action.slot)
            })
            .ok()
            .map(|index| &self.operations[index])
    }

    pub(super) fn validate(&self) -> Result<(), ContractError> {
        if self.schema != 2
            || self.operations.windows(2).any(|rows| {
                (rows[0].npc_type_id, rows[0].slot) >= (rows[1].npc_type_id, rows[1].slot)
            })
            || self
                .operations
                .iter()
                .any(|action| action.npc_type_id < 0 || !(1..=5).contains(&action.slot))
            || self
                .builtin_gatherer_fishing_operations
                .windows(2)
                .any(|rows| {
                    (rows[0].npc_type_id, rows[0].slot) >= (rows[1].npc_type_id, rows[1].slot)
                })
            || self
                .builtin_gatherer_fishing_operations
                .iter()
                .any(|action| {
                    action.npc_type_id < 0
                        || action.npc_type_id == 390
                        || RandomEventIds::DEFAULT
                            .whirlpool_npc_ids
                            .contains(&(action.npc_type_id as usize))
                        || !(1..=5).contains(&action.slot)
                })
        {
            return Err(ContractError::InvalidContract);
        }
        Ok(())
    }
}
