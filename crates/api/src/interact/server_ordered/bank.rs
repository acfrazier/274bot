//! Bank, knife, and numeric-location contract facts.

use crate::selected::SourceSpan;

/// Selected-font proof for the player page after the received banker choice.
/// ```compile_fail
/// let _: api::interact::server_ordered::BankerPageProof =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct BankerPageProof {
    pub(crate) text: String,
    pub(crate) font_alias: String,
    pub(crate) font_id: i32,
    pub(crate) mesanim_alias: String,
    pub(crate) mesanim_id: i32,
    pub(crate) line_width: i32,
    pub(crate) max_lines: u16,
    pub(crate) line_count: u16,
    pub(crate) page_count: u16,
    pub(crate) split_lines: Vec<String>,
    pub(crate) page_root_alias: String,
    pub(crate) continue_component_alias: String,
    pub(crate) sources: Vec<SourceSpan>,
}

impl BankerPageProof {
    /// Borrow the exact selected content text.
    pub fn text(&self) -> &str {
        &self.text
    }
    /// Return the selected font alias.
    pub fn font_alias(&self) -> &str {
        &self.font_alias
    }
    /// Return the selected font identity.
    pub fn font_id(&self) -> i32 {
        self.font_id
    }
    /// Return the selected message-animation alias.
    pub fn mesanim_alias(&self) -> &str {
        &self.mesanim_alias
    }
    /// Return the selected message-animation identity.
    pub fn mesanim_id(&self) -> i32 {
        self.mesanim_id
    }
    /// Return the wrapping width in pixels.
    pub fn line_width(&self) -> i32 {
        self.line_width
    }
    /// Return the maximum lines per selected page.
    pub fn max_lines(&self) -> u16 {
        self.max_lines
    }
    /// Return the selected-font line count.
    pub fn line_count(&self) -> u16 {
        self.line_count
    }
    /// Return the proved page count.
    pub fn page_count(&self) -> u16 {
        self.page_count
    }
    /// Borrow the selected-font wrapped lines.
    pub fn split_lines(&self) -> &[String] {
        &self.split_lines
    }
    /// Return the exact selected player-page root.
    pub fn page_root_alias(&self) -> &str {
        &self.page_root_alias
    }
    /// Return the exact selected continuation alias.
    pub fn continue_component_alias(&self) -> &str {
        &self.continue_component_alias
    }
    /// Borrow the source citations.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
}

/// The form explicitly expected by a bank withdrawal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankWithdrawMode {
    /// Withdraw the item itself.
    Item,
    /// Withdraw its certificate when content permits it.
    Note,
}

/// Bank mode and operation facts from selected content.
/// ```compile_fail
/// let _: api::interact::server_ordered::BankContract =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct BankContract {
    pub(crate) mode_varp: ContractIdentity,
    pub(crate) item_mode: i32,
    pub(crate) note_mode: i32,
    pub(crate) main_component: ContractIdentity,
    pub(crate) side_component: ContractIdentity,
    pub(crate) withdraw_x_op: u8,
    pub(crate) deposit_x_op: u8,
    pub(crate) deposit_all_op: u8,
    pub(crate) sources: Vec<SourceSpan>,
}

impl BankContract {
    /// Borrow the selected bank mode varp identity.
    pub fn mode_varp(&self) -> &ContractIdentity {
        &self.mode_varp
    }
    /// Return the selected item-mode value.
    pub fn item_mode(&self) -> i32 {
        self.item_mode
    }
    /// Return the selected note-mode value.
    pub fn note_mode(&self) -> i32 {
        self.note_mode
    }
    /// Borrow the main bank inventory identity.
    pub fn main_component(&self) -> &ContractIdentity {
        &self.main_component
    }
    /// Borrow the side bank inventory identity.
    pub fn side_component(&self) -> &ContractIdentity {
        &self.side_component
    }
    /// Return the bank-row count operation.
    pub fn withdraw_x_op(&self) -> u8 {
        self.withdraw_x_op
    }
    /// Return the held-row count operation.
    pub fn deposit_x_op(&self) -> u8 {
        self.deposit_x_op
    }
    /// Return the held-row deposit-all operation.
    pub fn deposit_all_op(&self) -> u8 {
        self.deposit_all_op
    }
    /// Borrow the mode and operation citations.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
    /// Decode a posted mode without an optimistic default for absent or unknown values.
    pub fn observed_mode(&self, observed: Option<i32>) -> Option<BankWithdrawMode> {
        match observed {
            Some(value) if value == self.item_mode => Some(BankWithdrawMode::Item),
            Some(value) if value == self.note_mode => Some(BankWithdrawMode::Note),
            _ => None,
        }
    }
}

/// A selected content alias joined to its numeric identity.
/// ```compile_fail
/// let _: api::interact::server_ordered::ContractIdentity =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct ContractIdentity {
    pub(crate) alias: String,
    pub(crate) id: i32,
}

impl ContractIdentity {
    /// Return the exact selected alias.
    pub fn alias(&self) -> &str {
        &self.alias
    }
    /// Return the selected numeric identity.
    pub fn id(&self) -> i32 {
        self.id
    }
}

/// Read-only selected knife and normal-log identities for the KnifeArm request.
#[derive(Debug)]
pub struct KnifeContract {
    pub(crate) knife: ContractIdentity,
    pub(crate) logs: Vec<ContractIdentity>,
    pub(crate) sources: Vec<SourceSpan>,
}

impl KnifeContract {
    /// Borrow the exact selected knife identity.
    pub fn knife(&self) -> &ContractIdentity {
        &self.knife
    }

    /// Borrow the selected normal-log identities accepted by this recipe.
    pub fn logs(&self) -> &[ContractIdentity] {
        &self.logs
    }

    /// Borrow the selected item-role source citations.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
}

/// A numeric location operation admitted by selected content.
/// ```compile_fail
/// let _: api::interact::server_ordered::NumericLocContract =
///     serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct NumericLocContract {
    pub(crate) alias: String,
    pub(crate) id: i32,
    pub(crate) operation: u8,
    pub(crate) action: String,
    pub(crate) sources: Vec<SourceSpan>,
}

impl NumericLocContract {
    /// Return the exact selected location alias.
    pub fn alias(&self) -> &str {
        &self.alias
    }
    /// Return the selected numeric location identity.
    pub fn id(&self) -> i32 {
        self.id
    }
    /// Return the proved one-based operation.
    pub fn operation(&self) -> u8 {
        self.operation
    }
    /// Return the intended content action.
    pub fn action(&self) -> &str {
        &self.action
    }
    /// Borrow the operation citations.
    pub fn sources(&self) -> &[SourceSpan] {
        &self.sources
    }
}
