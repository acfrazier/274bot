//! The selected catalog: its untrusted wire form, the bound public catalog, and validation.

use super::bank::{
    BankContract, BankerPageProof, ContractIdentity, KnifeContract, NumericLocContract,
};
use super::contracts::{
    ButtonType, ComponentType, ContractBasis, ContractComponent, ContractCondition, ContractEntry,
    ContractError, ContractKey, ContractPredecessor,
};
use super::npc_transforms::{
    self, BuiltinGathererFishingOperation, NpcTransformAction, NpcTransformEvidence,
};
use super::wire;
use crate::selected::ClientRevision;
use serde::Deserialize;

/// Untrusted generated representation. Only the selected-data loader can bind it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogWire {
    schema: u16,
    #[serde(deserialize_with = "wire::decode_list")]
    components: Vec<ContractComponent>,
    #[serde(deserialize_with = "wire::decode_list")]
    entries: Vec<ContractEntry>,
    #[serde(deserialize_with = "wire::decode_page")]
    banker_page: Option<BankerPageProof>,
    #[serde(with = "wire::BankWire")]
    bank: BankContract,
    #[serde(with = "wire::KnifeWire")]
    knife: KnifeContract,
    #[serde(deserialize_with = "wire::decode_list")]
    numeric_locs: Vec<NumericLocContract>,
    #[serde(with = "npc_transforms::EvidenceWire")]
    npc_transforms: NpcTransformEvidence,
}

/// Process-shared, structurally checked facts. This type has no public constructor or decoder.
///
/// ```compile_fail
/// let _: api::interact::server_ordered::ServerOrderedCatalog =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct ServerOrderedCatalog {
    pub(crate) facts: CatalogWire,
    revision: i32,
}

impl ServerOrderedCatalog {
    pub(crate) fn bind(
        mut facts: CatalogWire,
        revision: ClientRevision,
    ) -> Result<Self, ContractError> {
        if facts.banker_page().is_err() {
            facts.banker_page = None;
            facts
                .entries
                .retain(|entry| entry.key != ContractKey::BankOpenDeposit);
        }
        facts.validate(revision)?;
        Ok(Self {
            facts,
            revision: revision.as_i32(),
        })
    }

    /// Return the caller-selected revision used to prepare this catalog.
    pub fn revision(&self) -> i32 {
        self.revision
    }

    /// Return the exact selected alias without inventing a fallback identity.
    pub fn component(&self, alias: &str) -> Result<&ContractComponent, ContractError> {
        self.facts.component(alias)
    }

    /// Borrow all decoded components without constructing a per-bot table.
    pub fn components(&self) -> &[ContractComponent] {
        self.facts.components()
    }

    /// Return a reviewed native recipe or refuse the unavailable contract.
    pub fn entry(&self, key: ContractKey) -> Result<&ContractEntry, ContractError> {
        self.facts.entry(key)
    }

    /// Borrow the complete closed recipe set.
    pub fn entries(&self) -> &[ContractEntry] {
        self.facts.entries()
    }

    /// Borrow the selected-font banker successor proof.
    pub fn banker_page(&self) -> Result<&BankerPageProof, ContractError> {
        self.facts.banker_page()
    }

    /// Borrow exact mode and operation facts for bank preflight.
    pub fn bank(&self) -> &BankContract {
        self.facts.bank()
    }

    /// Borrow selected knife and normal-log role identities.
    pub fn knife(&self) -> &KnifeContract {
        self.facts.knife()
    }

    /// Borrow the selected location numeric-operation allowlist.
    pub fn numeric_locs(&self) -> &[NumericLocContract] {
        self.facts.numeric_locs()
    }

    /// Borrow the positive NPC admission rows and built-in fishing slots.
    pub fn npc_transforms(&self) -> &NpcTransformEvidence {
        &self.facts.npc_transforms
    }

    /// Return an NPC numeric operation only when every reachable type has the same proved action.
    pub fn npc_operation(&self, npc_type_id: i32, slot: u8) -> Option<&NpcTransformAction> {
        self.facts.npc_transforms.operation(npc_type_id, slot)
    }

    /// Return a static selected-content fishing slot available only to the built-in Gatherer.
    ///
    /// Unlike `npc_operation`, this does not establish complete transform closure.
    pub fn builtin_gatherer_fishing_operation(
        &self,
        npc_type_id: i32,
        slot: u8,
    ) -> Option<&BuiltinGathererFishingOperation> {
        self.facts
            .npc_transforms
            .builtin_gatherer_fishing_operation(npc_type_id, slot)
    }
}

impl CatalogWire {
    /// Return the exact selected alias without inventing a fallback identity.
    pub fn component(&self, alias: &str) -> Result<&ContractComponent, ContractError> {
        self.components
            .iter()
            .find(|component| component.alias == alias)
            .ok_or(ContractError::MissingAlias)
    }

    /// Borrow all decoded components. No per-bot table is constructed.
    pub fn components(&self) -> &[ContractComponent] {
        &self.components
    }

    /// Return a reviewed native recipe or refuse the unavailable contract.
    pub fn entry(&self, key: ContractKey) -> Result<&ContractEntry, ContractError> {
        if key == ContractKey::BankOpenDeposit {
            self.banker_page()?;
        }
        self.entries
            .iter()
            .find(|entry| entry.key == key)
            .ok_or(ContractError::ContractUnavailable)
    }

    /// Borrow the complete closed recipe set.
    pub fn entries(&self) -> &[ContractEntry] {
        &self.entries
    }

    /// Borrow the selected-font banker successor proof.
    pub fn banker_page(&self) -> Result<&BankerPageProof, ContractError> {
        let proof = self
            .banker_page
            .as_ref()
            .ok_or(ContractError::BankerPageUnproved)?;
        if proof.page_count != 1
            || proof.line_count == 0
            || proof.line_count > proof.max_lines
            || usize::from(proof.line_count) != proof.split_lines.len()
            || proof.line_width <= 0
            || proof.text.is_empty()
            || proof.sources.is_empty()
        {
            return Err(ContractError::BankerPageUnproved);
        }
        let continuation = self
            .component(&proof.continue_component_alias)
            .map_err(|_| ContractError::BankerPageUnproved)?;
        if continuation.root_alias != proof.page_root_alias
            || continuation.component_type != ComponentType::Text
            || continuation.button_type != ButtonType::Pause
        {
            return Err(ContractError::BankerPageUnproved);
        }
        Ok(proof)
    }

    /// Borrow exact mode and operation facts for bank preflight.
    pub fn bank(&self) -> &BankContract {
        &self.bank
    }

    /// Borrow selected knife and normal-log role identities.
    pub fn knife(&self) -> &KnifeContract {
        &self.knife
    }

    /// Borrow the selected location numeric-operation allowlist.
    pub fn numeric_locs(&self) -> &[NumericLocContract] {
        &self.numeric_locs
    }
    pub(crate) fn validate(&self, revision: ClientRevision) -> Result<(), ContractError> {
        if self.schema != 1 || revision != ClientRevision::R289 {
            return Err(ContractError::ContractUnavailable);
        }
        self.validate_components()?;
        self.validate_entries()?;
        self.validate_required_keys()?;
        self.validate_bank()?;
        self.validate_knife()?;
        self.npc_transforms.validate()?;
        Ok(())
    }

    fn validate_components(&self) -> Result<(), ContractError> {
        for (index, component) in self.components.iter().enumerate() {
            if component.alias.is_empty() || component.id <= 0 {
                return Err(ContractError::MissingAlias);
            }
            if component_conflict(&self.components[..index], component) {
                return Err(ContractError::AmbiguousAlias);
            }
            let root = self.component(&component.root_alias)?;
            if !root_matches(root, component) {
                return Err(ContractError::WrongRoot);
            }
            // Content: player_kit.if:733-738 and bank_main.if:744-749.
            // Accept submits IDK_SAVEDESIGN before IF_BUTTON; the bank inventory
            // carries the selected client's bank content code.
            if component.client_code != expected_client_code(component.alias.as_str())
                || !component.properties.matches(component.component_type)
            {
                return Err(ContractError::ComponentChanged);
            }
        }
        self.validate_control_components()
    }

    fn validate_control_components(&self) -> Result<(), ContractError> {
        for (alias, kind, button) in [
            (
                "skill_multi3:make1_a",
                ComponentType::Text,
                ButtonType::Button,
            ),
            ("player_kit:accept", ComponentType::Rect, ButtonType::Button),
            ("multi2:com_1", ComponentType::Text, ButtonType::Button),
            ("bank_main:inv", ComponentType::Inventory, ButtonType::None),
            ("bank_side:inv", ComponentType::Inventory, ButtonType::None),
        ] {
            let component = self.component(alias)?;
            if component.component_type != kind || component.button_type != button {
                return Err(ContractError::ComponentChanged);
            }
        }
        Ok(())
    }

    fn validate_entries(&self) -> Result<(), ContractError> {
        for (index, entry) in self.entries.iter().enumerate() {
            if entry_conflict(&self.entries[..index], entry) || !entry_well_formed(entry) {
                return Err(ContractError::InvalidContract);
            }
            for condition in entry
                .server_predicates
                .iter()
                .chain(&entry.outcome)
                .chain(&entry.cleanup_effects)
            {
                if !condition_valid(condition) {
                    return Err(ContractError::InvalidContract);
                }
            }
            for edge in &entry.predecessors {
                if !edge_valid(edge) {
                    return Err(ContractError::InvalidContract);
                }
            }
            for alias in &entry.components {
                self.component(alias)?;
            }
        }
        Ok(())
    }

    fn validate_required_keys(&self) -> Result<(), ContractError> {
        for key in [
            ContractKey::KnifeArm,
            ContractKey::BankWithdrawX,
            ContractKey::BankDepositX,
            ContractKey::BankDepositAll,
            ContractKey::BankCloseTerminal,
            ContractKey::NumericBankbooth,
            ContractKey::AcceptCharacterDesign,
        ] {
            self.entry(key)?;
        }
        if self.banker_page().is_ok() {
            self.entry(ContractKey::BankOpenDeposit)?;
        }
        for identity in [&self.bank.main_component, &self.bank.side_component] {
            if self.component(&identity.alias)?.id != identity.id {
                return Err(ContractError::InvalidContract);
            }
        }
        Ok(())
    }

    fn validate_bank(&self) -> Result<(), ContractError> {
        if self.bank.mode_varp.id < 0
            || self.bank.mode_varp.alias.is_empty()
            || self.bank.item_mode == self.bank.note_mode
            || self.bank.withdraw_x_op != 5
            || self.bank.deposit_x_op != 5
            || self.bank.deposit_all_op != 4
            || self.bank.sources.is_empty()
            || self.numeric_locs.is_empty()
            || self.numeric_locs.iter().any(|loc| !numeric_loc_valid(loc))
        {
            return Err(ContractError::InvalidContract);
        }
        Ok(())
    }

    fn validate_knife(&self) -> Result<(), ContractError> {
        let knife = &self.knife.knife;
        if knife.alias.is_empty()
            || knife.id < 0
            || self.knife.sources.is_empty()
            || self.knife.logs.is_empty()
            || self.knife.logs.iter().enumerate().any(|(index, identity)| {
                !knife_log_valid(&self.knife.logs[..index], identity, knife)
            })
        {
            return Err(ContractError::InvalidContract);
        }
        Ok(())
    }
}

fn component_conflict(prior: &[ContractComponent], component: &ContractComponent) -> bool {
    prior
        .iter()
        .any(|other| other.alias == component.alias || other.id == component.id)
}

fn root_matches(root: &ContractComponent, component: &ContractComponent) -> bool {
    root.id == component.root_id
        && root.id == root.root_id
        && root.component_type == ComponentType::Layer
        && (component.id == root.id
            || (component.parent_id.is_some() && component.ancestor_ids.contains(&root.id)))
}

fn expected_client_code(alias: &str) -> i32 {
    match alias {
        "player_kit:accept" => 326,
        "bank_main:inv" => 206,
        _ => 0,
    }
}

fn entry_conflict(prior: &[ContractEntry], entry: &ContractEntry) -> bool {
    prior.iter().any(|other| other.key == entry.key)
}

fn entry_well_formed(entry: &ContractEntry) -> bool {
    (1..=5).contains(&entry.max_packet_cost)
        && !entry.outcome.is_empty()
        && !entry.server_predicates.is_empty()
        && !entry.sources.is_empty()
}

fn condition_valid(condition: &ContractCondition) -> bool {
    !condition.name.is_empty()
        && !(condition.basis == ContractBasis::HostPolicy && !condition.sources.is_empty())
        && !(condition.basis == ContractBasis::Checked && condition.sources.is_empty())
}

fn edge_valid(edge: &ContractPredecessor) -> bool {
    !edge.from.is_empty()
        && !edge.to.is_empty()
        && !(edge.basis == ContractBasis::HostPolicy
            && (edge.synchronous || !edge.sources.is_empty()))
        && !(edge.basis == ContractBasis::Checked && edge.sources.is_empty())
}

fn numeric_loc_valid(loc: &NumericLocContract) -> bool {
    loc.id >= 0 && loc.operation == 2 && loc.action == "open_bank" && !loc.sources.is_empty()
}

fn knife_log_valid(
    prior: &[ContractIdentity],
    identity: &ContractIdentity,
    knife: &ContractIdentity,
) -> bool {
    !identity.alias.is_empty()
        && identity.id >= 0
        && identity.alias != knife.alias
        && identity.id != knife.id
        && prior
            .iter()
            .all(|other| other.alias != identity.alias && other.id != identity.id)
}
