//! Validation of a typed bank request before it enters or leaves the codec.

use super::*;

impl BankSeatArgs {
    /// Validate the operation, native family, callback mask, and every field
    /// before the request enters or leaves the FlatBuffer codec.
    pub fn validate(&self, kind: NativeKind) -> Result<(), BankRequestError> {
        self.validate_operation_kind(kind)?;
        self.validate_scalars()?;
        self.validate_field_masks()?;
        self.validate_requirements()?;
        self.validate_select_origin()
    }

    /// The operation is set, and the native family that carries it matches.
    fn validate_operation_kind(&self, kind: NativeKind) -> Result<(), BankRequestError> {
        if self.operation == BankSeatOperation::None {
            return Err(BankRequestError::NoOperation);
        }
        let expected_kind = if self.operation == BankSeatOperation::BankNearest {
            NativeKind::BankNearest
        } else {
            NativeKind::BankPlan
        };
        if kind != expected_kind {
            return Err(BankRequestError::NativeKindMismatch {
                operation: self.operation,
                expected_kind,
            });
        }
        Ok(())
    }

    /// Text bounds, access declarations, and the snapshot and quantity ranges.
    fn validate_scalars(&self) -> Result<(), BankRequestError> {
        self.validate_text_bounds()?;
        validate_access(&self.object_access)?;
        validate_access(&self.fallback_access)?;
        if let Some(destination) = &self.destination {
            validate_access(&destination.object_access)?;
        }
        if self.object_access.as_ref().is_some_and(has_open_first)
            && matches!(
                self.operation,
                BankSeatOperation::OpenBooth
                    | BankSeatOperation::OpenNearest
                    | BankSeatOperation::Open
                    | BankSeatOperation::BankNearest
                    | BankSeatOperation::PurgePack
            )
        {
            return Err(BankRequestError::OpenFirstNotAccepted {
                operation: self.operation,
            });
        }
        if let Some(generation) = self.baseline_generation {
            if !generation.is_finite() || generation < 0.0 {
                return Err(BankRequestError::InvalidSnapshotBaseline);
            }
        }
        if let Some(quantity) = self.quantity {
            if quantity.unsigned_abs() > MAX_SAFE_INTEGER as u64 {
                return Err(BankRequestError::UnsafeQuantity);
            }
        }
        Ok(())
    }

    /// Every populated field and callback bit is one the operation allows.
    fn validate_field_masks(&self) -> Result<(), BankRequestError> {
        let allowed = allowed_fields(self.operation);
        let populated_fields = self.populated_fields();
        if populated_fields & !allowed != 0 {
            return Err(BankRequestError::UnusedFields {
                operation: self.operation,
                mask: populated_fields & !allowed,
            });
        }
        let allowed_hooks = hook_mask(self.operation);
        if self.hooks_present & !allowed_hooks != 0 {
            return Err(BankRequestError::UnknownCallbackBits {
                operation: self.operation,
                mask: self.hooks_present & !allowed_hooks,
            });
        }
        Ok(())
    }

    /// The shape and fields each operation must carry.
    fn validate_requirements(&self) -> Result<(), BankRequestError> {
        match self.operation {
            BankSeatOperation::None
            | BankSeatOperation::OpenBooth
            | BankSeatOperation::OpenNearest
            | BankSeatOperation::OpenNearestWorld
            | BankSeatOperation::OpenAccess
            | BankSeatOperation::Open
            | BankSeatOperation::Select
            | BankSeatOperation::DepositAll
            | BankSeatOperation::DepositKeep
            | BankSeatOperation::DepositMatch
            | BankSeatOperation::SetNoteMode
            | BankSeatOperation::Close
            | BankSeatOperation::WaitReady
            | BankSeatOperation::BankNearest
            | BankSeatOperation::PurgePack
            | BankSeatOperation::Pace => Ok(()),
            BankSeatOperation::WithdrawCoins => self.require_withdraw_coins(),
            BankSeatOperation::BackpackReady => require(
                self.expected_pack
                    .as_ref()
                    .is_none_or(|rows| rows.len() <= MAX_EXPECTED_PACK_ROWS),
                BankRequestError::TooManyExpectedRows,
            ),
            BankSeatOperation::Sort => require(
                self.category_overrides.len() <= MAX_SORT_OVERRIDES,
                BankRequestError::TooManyOverrides,
            ),
            BankSeatOperation::OpenObject | BankSeatOperation::OpenNpc => {
                self.require_open_access()
            }
            BankSeatOperation::DepositLabel => self.require_deposit_label(),
            BankSeatOperation::WithdrawLabel => self.require_withdraw_label(),
            BankSeatOperation::WithdrawDelta => self.require_withdraw_delta(),
            BankSeatOperation::WithdrawLoad => require(
                self.withdraw_load_selector.is_some(),
                BankRequestError::WithdrawLoadMissingSelector,
            ),
            BankSeatOperation::WaitSnapshotAfter => require(
                self.baseline_generation.is_some(),
                BankRequestError::WaitSnapshotAfterMissingBaseline,
            ),
        }
    }

    /// `OpenObject` needs its object access, and `OpenNpc` its NPC access.
    fn require_open_access(&self) -> Result<(), BankRequestError> {
        if self.operation == BankSeatOperation::OpenObject && self.object_access.is_none() {
            return Err(BankRequestError::OpenObjectMissingAccess);
        }
        if self.operation == BankSeatOperation::OpenNpc && self.npc_access.is_none() {
            return Err(BankRequestError::OpenNpcMissingAccess);
        }
        Ok(())
    }

    fn require_withdraw_coins(&self) -> Result<(), BankRequestError> {
        require(
            self.item_name.is_some(),
            BankRequestError::MissingField {
                operation: self.operation,
                field: "item_name",
            },
        )?;
        require(
            self.quantity.is_some(),
            BankRequestError::MissingField {
                operation: self.operation,
                field: "quantity",
            },
        )
    }

    fn require_deposit_label(&self) -> Result<(), BankRequestError> {
        require(
            self.item_name.is_some(),
            BankRequestError::DepositLabelMissingItemName,
        )?;
        require(
            self.menu_op.is_some(),
            BankRequestError::DepositLabelMissingMenuOp,
        )
    }

    fn require_withdraw_label(&self) -> Result<(), BankRequestError> {
        require(
            self.item_id.is_some() ^ self.item_name.is_some(),
            BankRequestError::WithdrawLabelNeedsOneSelector,
        )?;
        if self.item_id.is_some() {
            require(
                self.menu_op.is_some() && self.quantity.is_none(),
                BankRequestError::IdWithdrawLabelNeedsMenuOp,
            )
        } else {
            require(
                !(self.menu_op.is_some() && self.quantity.is_some()),
                BankRequestError::NameWithdrawLabelConflicts,
            )
        }
    }

    fn require_withdraw_delta(&self) -> Result<(), BankRequestError> {
        require(
            self.item_id.is_some() ^ self.item_name.is_some(),
            BankRequestError::WithdrawDeltaNeedsOneSelector,
        )?;
        let quantity = self
            .quantity
            .ok_or(BankRequestError::WithdrawDeltaMissingQuantity)?;
        require(
            (1..=i64::from(i32::MAX)).contains(&quantity),
            BankRequestError::WithdrawDeltaInvalidQuantity,
        )?;
        require(
            self.item_id.is_some() || self.lands_as_id.is_none(),
            BankRequestError::NameWithdrawDeltaHasLandsAsId,
        )
    }

    /// A `Select` origin, when given, lies inside the world bounds.
    fn validate_select_origin(&self) -> Result<(), BankRequestError> {
        if self.operation == BankSeatOperation::Select {
            if let Some(from) = self.stand {
                if !(0..4).contains(&from.level)
                    || !(0..=16_383).contains(&from.x)
                    || !(0..=16_383).contains(&from.z)
                {
                    return Err(BankRequestError::SelectOriginOutOfBounds);
                }
            }
        }
        Ok(())
    }

    fn populated_fields(&self) -> u64 {
        let mut fields = 0;
        macro_rules! some {
            ($($field:ident => $bit:ident),+ $(,)?) => {
                $(if self.$field.is_some() { fields |= $bit; })+
            };
        }
        some!(
            item_id => F_ITEM_ID,
            item_name => F_ITEM_NAME,
            withdraw_load_selector => F_WITHDRAW_LOAD_SELECTOR,
            menu_op => F_MENU_OP,
            quantity => F_QUANTITY,
            lands_as_id => F_LANDS_AS_ID,
            stand => F_STAND,
            destination => F_DESTINATION,
            object_access => F_OBJECT_ACCESS,
            npc_access => F_NPC_ACCESS,
            fallback_access => F_FALLBACK_ACCESS,
            return_to => F_RETURN_TO,
            timeout_ms => F_TIMEOUT_MS,
            baseline_generation => F_BASELINE_GENERATION,
            prefer_nearby => F_PREFER_NEARBY,
            nearby_radius => F_NEARBY_RADIUS,
            allow_wilderness => F_ALLOW_WILDERNESS,
            use_mage_bank => F_USE_MAGE_BANK,
            use_zanaris_bank => F_USE_ZANARIS_BANK,
        );
        if !self.keep_names.is_empty() {
            fields |= F_KEEP_NAMES;
        }
        if !self.obstacles.is_empty() {
            fields |= F_OBSTACLES;
        }
        if self.note_mode {
            fields |= F_NOTE_MODE;
        }
        if self.deposit_all {
            fields |= F_DEPOSIT_ALL;
        }
        // `common_junk` defaults to true on the wire and in `new`.
        if !self.common_junk {
            fields |= F_COMMON_JUNK;
        }
        if self.hooks_present != 0 {
            fields |= F_HOOKS;
        }
        if self.expected_pack.is_some() {
            fields |= F_EXPECTED_PACK;
        }
        if !self.category_overrides.is_empty() {
            fields |= F_CATEGORY_OVERRIDES;
        }
        fields
    }

    fn validate_text_bounds(&self) -> Result<(), BankRequestError> {
        let mut bytes = 0usize;
        let mut strings = 0usize;
        macro_rules! text {
            ($value:expr) => {
                if let Some(value) = $value {
                    add_text_bound(&mut bytes, &mut strings, value)?;
                }
            };
        }
        text!(self.item_name.as_deref());
        if let Some(WithdrawLoadSelector::Name(name)) = &self.withdraw_load_selector {
            add_text_bound(&mut bytes, &mut strings, name)?;
        }
        text!(self.menu_op.as_deref());
        if let Some(access) = &self.object_access {
            add_object_text(&mut bytes, &mut strings, access)?;
        }
        if let Some(access) = &self.fallback_access {
            add_object_text(&mut bytes, &mut strings, access)?;
        }
        if let Some(access) = &self.npc_access {
            add_npc_text(&mut bytes, &mut strings, access)?;
        }
        if let Some(destination) = &self.destination {
            if let Some(access) = &destination.object_access {
                add_object_text(&mut bytes, &mut strings, access)?;
            }
            if let Some(access) = &destination.npc_access {
                add_npc_text(&mut bytes, &mut strings, access)?;
            }
        }
        for name in &self.keep_names {
            add_text_bound(&mut bytes, &mut strings, name)?;
        }
        for obstacle in &self.obstacles {
            add_text_bound(&mut bytes, &mut strings, obstacle)?;
        }
        if strings > MAX_START_CHARGE / 16 {
            return Err(BankRequestError::TooManyStrings);
        }
        Ok(())
    }
}
