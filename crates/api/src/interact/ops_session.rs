use super::dispatch::refuse;
use super::identity::tile_scene_gate;
use super::ops_core::Interactions;
use super::rows::shop_row_by_name;
use super::wire::{OpTarget, SendReason, SendResult, ShopNameError, ShopRow, WireCommand};
use crate::snapshot::{ItemContainer, WorldTile};

impl<'a> Interactions<'a> {
    /// Dismiss the current modal (or an enter-amount prompt): `CLOSE_BUTTON`
    /// is the client's path off an enter-amount dialog, and `apply_p_countdialog`
    /// sets only `dialog_input_open` with no modal root, so the engine accepts
    /// `CLOSE_MODAL` there (`closeModal` clears the suspended script's
    /// `protect` before checking modal state, `Player.ts:760-766`).
    pub fn close_modal<'t>(&mut self) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, true) {
            return refuse(snapshot, reason);
        }
        let modals = snapshot.modals();
        if !snapshot.count_dialog_open()
            && modals.main == -1
            && modals.side == -1
            && modals.chat == -1
            && modals.tutorial == -1
        {
            return refuse(snapshot, SendReason::NoModalOpen);
        }
        self.dispatch(WireCommand::Close, snapshot.tick() as u64)
    }

    /// Answer the open enter-amount dialog with `value`. `i32` cannot exceed
    /// `MAX_COUNT`, so the negative check is the whole `value < 0 || value >
    /// MAX_COUNT` gate here.
    pub fn answer_count<'t>(&mut self, value: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, true) {
            return refuse(snapshot, reason);
        }
        if !snapshot.count_dialog_open() {
            return refuse(snapshot, SendReason::NoCountDialog);
        }
        if value < 0 {
            return refuse(snapshot, SendReason::InvalidCount);
        }
        self.dispatch(WireCommand::Count { value }, snapshot.tick() as u64)
    }

    /// Press one shop Buy op (`Buy 1`/`Buy 5`/`Buy 10`) on the exact posted
    /// stock row. `chunk` must be a fixed shop amount — the 10/5/1 batching
    /// and the held-count settlement live in the host shop runtime
    /// (`script::shop`), not here. This never selects the `Buy X` menu
    /// entry, so it never answers a count dialog.
    pub fn shop_buy(&mut self, row: ShopRow, chunk: i32) -> SendResult<'a> {
        self.shop_row_op(ItemContainer::ShopStock, row, chunk)
    }

    /// Press one shop Sell op (`Sell 1`/`Sell 5`/`Sell 10`) on the exact
    /// posted row of the shop's player pack (`shop_template_side:inv`,
    /// 3823). Selling never acts on the stock container or the backpack
    /// component.
    pub fn shop_sell(&mut self, row: ShopRow, chunk: i32) -> SendResult<'a> {
        self.shop_row_op(ItemContainer::ShopPlayer, row, chunk)
    }

    /// Press one shop Buy op on the single stock row whose display name is
    /// `name`. A name more than one posted obj shares returns
    /// [`ShopNameError::Ambiguous`] naming every candidate; it never picks
    /// one of them. Other refusals (no open shop, a stale row) stay in the
    /// returned [`SendResult`].
    pub fn shop_buy_by_name(
        &mut self,
        name: &str,
        chunk: i32,
    ) -> Result<SendResult<'a>, ShopNameError> {
        self.shop_name_op(ItemContainer::ShopStock, name, chunk)
    }

    /// Press one shop Sell op on the single player-pack row whose display
    /// name is `name`; ambiguity returns the candidates instead of guessing.
    pub fn shop_sell_by_name(
        &mut self,
        name: &str,
        chunk: i32,
    ) -> Result<SendResult<'a>, ShopNameError> {
        self.shop_name_op(ItemContainer::ShopPlayer, name, chunk)
    }

    fn shop_name_op(
        &mut self,
        container: ItemContainer,
        name: &str,
        chunk: i32,
    ) -> Result<SendResult<'a>, ShopNameError> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return Ok(refuse(snapshot, reason));
        }
        if !snapshot.shop().open {
            return Ok(refuse(snapshot, SendReason::NoModalOpen));
        }
        let row = shop_row_by_name(snapshot, container, name)?;
        Ok(self.shop_row_op_checked(container, row, chunk))
    }

    /// Act on `row`'s exact posted row. Refuses when the shop or that
    /// container is not posted, when the chunk is not 1/5/10, or when the
    /// row is gone (a stale exact row): no same-name fallback, ever.
    fn shop_row_op(
        &mut self,
        container: ItemContainer,
        row: ShopRow,
        chunk: i32,
    ) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if !snapshot.shop().open {
            return refuse(snapshot, SendReason::NoModalOpen);
        }
        self.shop_row_op_checked(container, row, chunk)
    }

    /// The row-level half of [`Self::shop_row_op`] after its preconditions.
    /// `iop[0]=Value`, `iop[1]=Buy/Sell 1`, `iop[2]=…5`, `iop[3]=…10`.
    fn shop_row_op_checked(
        &mut self,
        container: ItemContainer,
        row: ShopRow,
        chunk: i32,
    ) -> SendResult<'a> {
        let snapshot = self.snapshot;
        let operation = match chunk {
            1 => 2,
            5 => 3,
            10 => 4,
            _ => return refuse(snapshot, SendReason::InvalidCount),
        };
        let rows = match container {
            ItemContainer::ShopPlayer => &snapshot.shop().player,
            _ => &snapshot.shop().stock,
        };
        if rows.is_empty() {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        let Some(item) = rows.iter().find(|it| {
            it.def.id == row.id && it.slot == row.slot && it.component_id == row.component
        }) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let target = OpTarget::Item(item);
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        )
    }

    /// Exact scene walk used by packed-route hops.
    pub fn walk<'t>(&mut self, tile: WorldTile) -> SendResult<'t> {
        self.walk_with_nearest(tile, false)
    }

    /// Frozen `DirectNavigator` scene walk: permit the client's nearest
    /// reachable fallback when `tile` itself is solid.
    pub fn walk_nearest<'t>(&mut self, tile: WorldTile) -> SendResult<'t> {
        self.walk_with_nearest(tile, true)
    }

    fn walk_with_nearest<'t>(&mut self, tile: WorldTile, nearest: bool) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = tile_scene_gate(snapshot, tile) {
            return refuse(snapshot, reason);
        }
        let command = if nearest {
            WireCommand::WalkNearest { tile }
        } else {
            WireCommand::Walk { tile }
        };
        self.dispatch_with(command, snapshot.tick() as u64, SendReason::Unreachable)
    }
}
