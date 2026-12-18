//! Accessors and setters of the core bank seat fields.

use super::*;

impl BankSeatArgs {
    pub fn open_access(bank: api::named_banks::NamedBank) -> Self {
        let destination = BankSeatDestination::from(bank);
        Self {
            npc_access: destination.npc_access,
            object_access: destination.object_access,
            ..Self::new(BankSeatOperation::OpenAccess)
        }
    }

    pub fn withdraw_chunk(name: String, chunk: crate::bank::ops::Chunk) -> Self {
        use crate::bank::ops::{fixed_chunk, Chunk};
        match chunk {
            Chunk::Op(label) => Self::withdraw_label(name, label.into()),
            Chunk::X(n) => match bank_withdraw_count_number(n) {
                Some(count) => Self::withdraw_delta(name, count),
                None => Self::withdraw_label(name, fixed_chunk(n).into()),
            },
        }
    }

    pub fn withdraw_label(name: String, label: String) -> Self {
        Self {
            item_name: Some(name),
            menu_op: Some(label),
            ..Self::new(BankSeatOperation::WithdrawLabel)
        }
    }

    pub fn withdraw_delta(name: String, count: i64) -> Self {
        Self {
            item_name: Some(name),
            quantity: Some(count),
            ..Self::new(BankSeatOperation::WithdrawDelta)
        }
    }

    /// Create one operation with its wire defaults.
    pub fn new(operation: BankSeatOperation) -> Self {
        Self {
            operation,
            item_id: None,
            item_name: None,
            withdraw_load_selector: None,
            menu_op: None,
            quantity: None,
            lands_as_id: None,
            stand: None,
            destination: None,
            object_access: None,
            npc_access: None,
            fallback_access: None,
            return_to: None,
            keep_names: Vec::new(),
            timeout_ms: None,
            baseline_generation: None,
            prefer_nearby: None,
            nearby_radius: None,
            obstacles: Vec::new(),
            allow_wilderness: None,
            use_mage_bank: None,
            use_zanaris_bank: None,
            note_mode: false,
            deposit_all: false,
            common_junk: true,
            expected_pack: None,
            category_overrides: Vec::new(),
            hooks_present: 0,
        }
    }
    /// Return the operation represented by this request.
    pub fn operation(&self) -> BankSeatOperation {
        self.operation
    }

    /// Return the optional item ID.
    pub fn item_id(&self) -> Option<i32> {
        self.item_id
    }

    /// Set the optional item ID.
    pub fn set_item_id(&mut self, item_id: Option<i32>) {
        self.item_id = item_id;
    }

    /// Return the optional item name.
    pub fn item_name(&self) -> Option<&str> {
        self.item_name.as_deref()
    }

    /// Set the optional item name.
    pub fn set_item_name(&mut self, item_name: Option<String>) {
        self.item_name = item_name;
    }

    /// Return the optional `withdrawLoad` selector.
    pub fn withdraw_load_selector(&self) -> Option<&WithdrawLoadSelector> {
        self.withdraw_load_selector.as_ref()
    }

    /// Set the optional `withdrawLoad` selector.
    pub fn set_withdraw_load_selector(&mut self, selector: Option<WithdrawLoadSelector>) {
        self.withdraw_load_selector = selector;
    }

    /// Return the optional menu operation.
    pub fn menu_op(&self) -> Option<&str> {
        self.menu_op.as_deref()
    }

    /// Set the optional menu operation.
    pub fn set_menu_op(&mut self, menu_op: Option<String>) {
        self.menu_op = menu_op;
    }

    /// Return the optional withdrawal quantity.
    pub fn quantity(&self) -> Option<i64> {
        self.quantity
    }

    /// Set the optional withdrawal quantity.
    pub fn set_quantity(&mut self, quantity: Option<i64>) {
        self.quantity = quantity;
    }

    /// Return the optional ID that receives a withdrawal.
    pub fn lands_as_id(&self) -> Option<i32> {
        self.lands_as_id
    }

    /// Set the optional ID that receives a withdrawal.
    pub fn set_lands_as_id(&mut self, lands_as_id: Option<i32>) {
        self.lands_as_id = lands_as_id;
    }

    /// Return the optional origin tile.
    pub fn stand(&self) -> Option<WorldTile> {
        self.stand
    }

    /// Set the optional origin tile.
    pub fn set_stand(&mut self, stand: Option<WorldTile>) {
        self.stand = stand;
    }

    /// Return the optional destination.
    pub fn destination(&self) -> Option<&BankSeatDestination> {
        self.destination.as_ref()
    }

    /// Set the optional destination.
    pub fn set_destination(&mut self, destination: Option<BankSeatDestination>) {
        self.destination = destination;
    }

    /// Return the optional object access.
    pub fn object_access(&self) -> Option<&BankSeatObjectAccess> {
        self.object_access.as_ref()
    }

    /// Set the optional object access.
    pub fn set_object_access(&mut self, object_access: Option<BankSeatObjectAccess>) {
        self.object_access = object_access;
    }

    /// Return the optional NPC access.
    pub fn npc_access(&self) -> Option<&BankSeatNpcAccess> {
        self.npc_access.as_ref()
    }

    /// Set the optional NPC access.
    pub fn set_npc_access(&mut self, npc_access: Option<BankSeatNpcAccess>) {
        self.npc_access = npc_access;
    }

    /// Return the optional fallback object access.
    pub fn fallback_access(&self) -> Option<&BankSeatObjectAccess> {
        self.fallback_access.as_ref()
    }

    /// Set the optional fallback object access.
    pub fn set_fallback_access(&mut self, fallback_access: Option<BankSeatObjectAccess>) {
        self.fallback_access = fallback_access;
    }

    /// Return the optional return tile.
    pub fn return_to(&self) -> Option<WorldTile> {
        self.return_to
    }

    /// Set the optional return tile.
    pub fn set_return_to(&mut self, return_to: Option<WorldTile>) {
        self.return_to = return_to;
    }
}
