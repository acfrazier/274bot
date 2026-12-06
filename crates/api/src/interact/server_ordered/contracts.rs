//! Selected content contract data types: errors, keys, components, conditions, entries.

use serde::Deserialize;
use thiserror::Error;

use crate::selected::SourceSpan;

use super::props::ComponentProperties;

/// A selected contract cannot authorize input when its proof is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ContractError {
    /// The selected revision or checked catalog has no reviewed proof.
    #[error("server-ordered content contract is unavailable")]
    ContractUnavailable,
    /// A required symbolic component alias is absent.
    #[error("server-ordered content contract is missing a component alias")]
    MissingAlias,
    /// Two selected aliases or components claim the same identity.
    #[error("server-ordered content contract has ambiguous component identities")]
    AmbiguousAlias,
    /// A component does not descend from its selected interface root.
    #[error("server-ordered component has the wrong root ancestry")]
    WrongRoot,
    /// The selected component no longer has the proved control properties.
    #[error("server-ordered component properties do not match the proved control")]
    ComponentChanged,
    /// The banker successor is not one proved, synchronous player page.
    #[error("banker successor does not have a selected-font single-page proof")]
    BankerPageUnproved,
    /// The catalog contains an incomplete or inconsistent content recipe.
    #[error("server-ordered content contract is incomplete or inconsistent")]
    InvalidContract,
}

/// The closed set of reviewed native recipes. This is not a packet API.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContractKey {
    /// Knife use, the selected Make button, and an optional resource operation.
    KnifeArm,
    /// Current bank row operation 5 followed by its positive count.
    BankWithdrawX,
    /// Current held row operation 5 followed by its positive count.
    BankDepositX,
    /// Current held row operation 4 in an existing bank.
    BankDepositAll,
    /// Received banker choice, its synchronous player page, and side deposit.
    BankOpenDeposit,
    /// The bank owner's terminal close, including its non-modal effects.
    BankCloseTerminal,
    /// The selected bankbooth numeric operation.
    NumericBankbooth,
    /// Appearance submission followed by the selected acceptance button.
    AcceptCharacterDesign,
}

/// A decoded interface component kind from the selected cache.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComponentType {
    /// Interface layer with children.
    Layer,
    /// The unused component kind.
    Unused,
    /// Item inventory grid.
    Inventory,
    /// Coloured rectangle.
    Rect,
    /// Text label or control.
    Text,
    /// Sprite image.
    Sprite,
    /// Animated model.
    Model,
    /// Text inventory grid.
    InventoryText,
}

/// A decoded client button kind. Pause controls never select a choice.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ButtonType {
    /// Not a button.
    None,
    /// Ordinary IF_BUTTON control.
    Button,
    /// Target-selection control.
    Target,
    /// Client close control.
    Close,
    /// Toggle control.
    Toggle,
    /// Selection control.
    Select,
    /// RESUME_PAUSEBUTTON continuation.
    Pause,
}

/// One symbolic component joined to its decoded selected-cache properties.
/// ```compile_fail
/// let _: api::interact::server_ordered::ContractComponent =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct ContractComponent {
    pub(crate) alias: String,
    pub(crate) id: i32,
    pub(crate) root_alias: String,
    pub(crate) root_id: i32,
    pub(crate) parent_id: Option<i32>,
    pub(crate) ancestor_ids: Vec<i32>,
    pub(crate) component_type: ComponentType,
    pub(crate) button_type: ButtonType,
    pub(crate) client_code: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) properties: ComponentProperties,
    pub(crate) source: Vec<SourceSpan>,
}

impl ContractComponent {
    /// Return the exact selected alias.
    pub fn alias(&self) -> &str {
        &self.alias
    }
    /// Return the selected numeric identity.
    pub fn id(&self) -> i32 {
        self.id
    }
    /// Return the exact selected root alias.
    pub fn root_alias(&self) -> &str {
        &self.root_alias
    }
    /// Return the selected root identity.
    pub fn root_id(&self) -> i32 {
        self.root_id
    }
    /// Return the immediate decoded parent.
    pub fn parent_id(&self) -> Option<i32> {
        self.parent_id
    }
    /// Borrow the decoded root ancestry.
    pub fn ancestor_ids(&self) -> &[i32] {
        &self.ancestor_ids
    }
    /// Return the decoded component kind.
    pub fn component_type(&self) -> ComponentType {
        self.component_type
    }
    /// Return the decoded button kind.
    pub fn button_type(&self) -> ButtonType {
        self.button_type
    }
    /// Return the client-side action code.
    pub fn client_code(&self) -> i32 {
        self.client_code
    }
    /// Return the selected layout width.
    pub fn width(&self) -> i32 {
        self.width
    }
    /// Return the selected layout height.
    pub fn height(&self) -> i32 {
        self.height
    }
    /// Borrow the kind-specific decoded properties.
    pub fn properties(&self) -> &ComponentProperties {
        &self.properties
    }
    /// Borrow the content and decoder citations.
    pub fn source(&self) -> &[SourceSpan] {
        &self.source
    }
}

/// The authority of a recipe declaration.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub enum ContractBasis {
    /// The generator checks the selected source before publishing the declaration.
    #[serde(rename = "checked")]
    Checked,
    /// Reviewed host policy. Any engine assumption in it remains unproved.
    #[serde(rename = "host-policy")]
    HostPolicy,
}

/// One named recipe condition with its explicit authority.
/// ```compile_fail
/// let _: api::interact::server_ordered::ContractCondition =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct ContractCondition {
    pub(crate) name: String,
    pub(crate) basis: ContractBasis,
    pub(crate) sources: Vec<SourceSpan>,
}

impl ContractCondition {
    /// Borrow the condition name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Return the authority. Only `Checked` declares a checked source fact.
    pub fn basis(&self) -> ContractBasis {
        self.basis
    }
    /// Borrow the selected-source citations for the checked condition.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
}

/// A dependency between phases of one native content request.
///
/// Only checked edges can declare a synchronous server path. Other edges specify host send order only.
/// ```compile_fail
/// let _: api::interact::server_ordered::ContractPredecessor =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct ContractPredecessor {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) basis: ContractBasis,
    pub(crate) synchronous: bool,
    pub(crate) sources: Vec<SourceSpan>,
}

impl ContractPredecessor {
    /// Return the named predecessor phase.
    pub fn from(&self) -> &str {
        &self.from
    }
    /// Return the exact dependent phase.
    pub fn to(&self) -> &str {
        &self.to
    }
    /// Return whether selected-source checks prove a synchronous server path.
    /// This never describes host send order.
    pub fn synchronous(&self) -> bool {
        self.synchronous
    }
    /// Return whether this is a checked server edge or unproved host send order.
    pub fn basis(&self) -> ContractBasis {
        self.basis
    }
    /// Borrow the checked server-path citations. Host-order edges have none.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
}

/// One generated native recipe and its reviewed outcome policy.
///
/// These facts can only be borrowed from a verified catalog.
/// ```compile_fail
/// let _: api::interact::server_ordered::ContractEntry =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct ContractEntry {
    pub(crate) key: ContractKey,
    pub(crate) components: Vec<String>,
    pub(crate) server_predicates: Vec<ContractCondition>,
    pub(crate) predecessors: Vec<ContractPredecessor>,
    pub(crate) max_packet_cost: u8,
    pub(crate) outcome: Vec<ContractCondition>,
    pub(crate) deadline_ticks: Option<u8>,
    pub(crate) recovery_count: u8,
    pub(crate) cleanup_effects: Vec<ContractCondition>,
    pub(crate) sources: Vec<SourceSpan>,
}

impl ContractEntry {
    /// Return the closed native recipe identity.
    pub fn key(&self) -> ContractKey {
        self.key
    }
    /// Borrow the exact symbolic component aliases.
    pub fn components(&self) -> &[String] {
        &self.components
    }
    /// Borrow the required predicates and their authority.
    /// Host-policy predicates are unproved assumptions, not selected engine facts.
    pub fn server_predicates(&self) -> &[ContractCondition] {
        &self.server_predicates
    }
    /// Borrow the predecessor relations and their authority.
    pub fn predecessors(&self) -> &[ContractPredecessor] {
        &self.predecessors
    }
    /// Return the full reviewed maximum packet cost.
    pub fn max_packet_cost(&self) -> u8 {
        self.max_packet_cost
    }
    /// Borrow the positive outcome signals.
    pub fn outcome(&self) -> &[ContractCondition] {
        &self.outcome
    }
    /// Return the observation allowance in received ticks.
    pub fn deadline_ticks(&self) -> Option<u8> {
        self.deadline_ticks
    }
    /// Return the maximum named recovery attempts.
    pub fn recovery_count(&self) -> u8 {
        self.recovery_count
    }
    /// Borrow the named cleanup requirements and their authority.
    pub fn cleanup_effects(&self) -> &[ContractCondition] {
        &self.cleanup_effects
    }
    /// Borrow the selected source citations.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
}
