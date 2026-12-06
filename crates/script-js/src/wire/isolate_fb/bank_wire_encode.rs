//! Bank argument and bank sub-table encoders for the seat wire.

use super::*;

fn bank_operation_open_group(
    operation: script::bank::request::BankSeatOperation,
) -> Option<BankSeatOperation> {
    use script::bank::request::BankSeatOperation as Operation;
    match operation {
        Operation::None => Some(BankSeatOperation::None),
        Operation::OpenBooth => Some(BankSeatOperation::OpenBooth),
        Operation::OpenNearest => Some(BankSeatOperation::OpenNearest),
        Operation::OpenNearestWorld => Some(BankSeatOperation::OpenNearestWorld),
        Operation::OpenObject => Some(BankSeatOperation::OpenObject),
        Operation::OpenNpc => Some(BankSeatOperation::OpenNpc),
        Operation::OpenAccess => Some(BankSeatOperation::OpenAccess),
        Operation::Open => Some(BankSeatOperation::Open),
        Operation::BankNearest => Some(BankSeatOperation::BankNearest),
        _ => None,
    }
}

fn bank_operation_item_group(
    operation: script::bank::request::BankSeatOperation,
) -> Option<BankSeatOperation> {
    use script::bank::request::BankSeatOperation as Operation;
    match operation {
        Operation::Select => Some(BankSeatOperation::Select),
        Operation::DepositLabel => Some(BankSeatOperation::DepositLabel),
        Operation::WithdrawLabel => Some(BankSeatOperation::WithdrawLabel),
        Operation::WithdrawDelta => Some(BankSeatOperation::WithdrawDelta),
        Operation::WithdrawLoad => Some(BankSeatOperation::WithdrawLoad),
        Operation::DepositAll => Some(BankSeatOperation::DepositAll),
        Operation::DepositKeep => Some(BankSeatOperation::DepositKeep),
        Operation::DepositMatch => Some(BankSeatOperation::DepositMatch),
        Operation::SetNoteMode => Some(BankSeatOperation::SetNoteMode),
        _ => None,
    }
}

fn bank_operation_tail_group(
    operation: script::bank::request::BankSeatOperation,
) -> BankSeatOperation {
    use script::bank::request::BankSeatOperation as Operation;
    match operation {
        Operation::Close => BankSeatOperation::Close,
        Operation::WaitReady => BankSeatOperation::WaitReady,
        Operation::WaitSnapshotAfter => BankSeatOperation::WaitSnapshotAfter,
        Operation::PurgePack => BankSeatOperation::PurgePack,
        Operation::WithdrawCoins => BankSeatOperation::WithdrawCoins,
        Operation::Pace => BankSeatOperation::Pace,
        Operation::BackpackReady => BankSeatOperation::BackpackReady,
        Operation::Sort => BankSeatOperation::Sort,
        // Unreachable for current operations: the open and item groups above
        // cover every other variant, so this arm only guards future additions.
        _ => BankSeatOperation::None,
    }
}

fn bank_operation_wire(operation: script::bank::request::BankSeatOperation) -> BankSeatOperation {
    if let Some(op) = bank_operation_open_group(operation) {
        return op;
    }
    if let Some(op) = bank_operation_item_group(operation) {
        return op;
    }
    bank_operation_tail_group(operation)
}

fn bank_tile_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    tile: api::snapshot::WorldTile,
) -> WIPOffset<Tile<'b>> {
    tile_off(
        b,
        TileInput {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        },
    )
}

fn bank_string_vector_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    values: &[String],
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>> {
    let mut offsets: [WIPOffset<&str>; MAX_START_CHARGE / 16] =
        [WIPOffset::new(0); MAX_START_CHARGE / 16];
    for (index, value) in values.iter().enumerate() {
        offsets[index] = b.create_string(value);
    }
    b.create_vector(&offsets[..values.len()])
}

fn bank_object_access_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    access: &script::bank::request::BankSeatObjectAccess,
) -> WIPOffset<BankSeatObjectAccess<'b>> {
    let name = b.create_string(access.name());
    let op = b.create_string(access.op());
    let open_first_name = access.open_first_name().map(|name| b.create_string(name));
    let open_first_op = access.open_first_op().map(|op| b.create_string(op));
    let mut table = BankSeatObjectAccessBuilder::new(b);
    table.add_name(name);
    table.add_op(op);
    if let Some(name) = open_first_name {
        table.add_open_first_name(name);
    }
    if let Some(op) = open_first_op {
        table.add_open_first_op(op);
    }
    table.finish()
}

fn bank_npc_access_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    access: &script::bank::request::BankSeatNpcAccess,
) -> WIPOffset<BankSeatNpcAccess<'b>> {
    let name = b.create_string(access.name());
    let op = b.create_string(access.op());
    let choose = access.choose().map(|choice| b.create_string(choice));
    let mut table = BankSeatNpcAccessBuilder::new(b);
    table.add_name(name);
    table.add_op(op);
    if let Some(choose) = choose {
        table.add_choose(choose);
    }
    table.finish()
}

fn bank_destination_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    destination: &script::bank::request::BankSeatDestination,
) -> WIPOffset<BankSeatDestination<'b>> {
    let tile = bank_tile_off(b, destination.tile());
    let object_access = destination
        .object_access()
        .map(|access| bank_object_access_off(b, access));
    let npc_access = destination
        .npc_access()
        .map(|access| bank_npc_access_off(b, access));
    let mut table = BankSeatDestinationBuilder::new(b);
    table.add_tile(tile);
    if let Some(access) = object_access {
        table.add_object_access(access);
    }
    if let Some(access) = npc_access {
        table.add_npc_access(access);
    }
    table.finish()
}

struct BankTextOffs<'b> {
    item_id: Option<i32>,
    item_name: Option<WIPOffset<&'b str>>,
    menu_op: Option<WIPOffset<&'b str>>,
}

fn bank_text_fields_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
    operation: script::bank::request::BankSeatOperation,
) -> BankTextOffs<'b> {
    let (item_id, item_name) = bank_item_selector_off(bank, operation);
    let item_name = item_name.map(|name| b.create_string(name));
    let menu_op = bank.menu_op().map(|op| b.create_string(op));
    BankTextOffs {
        item_id,
        item_name,
        menu_op,
    }
}

fn bank_item_selector_off(
    bank: &script::bank::request::BankSeatArgs,
    operation: script::bank::request::BankSeatOperation,
) -> (Option<i32>, Option<&str>) {
    if operation == script::bank::request::BankSeatOperation::WithdrawLoad {
        match bank.withdraw_load_selector() {
            Some(script::bank::request::WithdrawLoadSelector::Id(id)) => (Some(*id), None),
            Some(script::bank::request::WithdrawLoadSelector::Name(name)) => {
                (None, Some(name.as_str()))
            }
            None => (None, None),
        }
    } else {
        (bank.item_id(), bank.item_name())
    }
}

struct BankSubtableOffs<'b> {
    stand: Option<WIPOffset<Tile<'b>>>,
    destination: Option<WIPOffset<BankSeatDestination<'b>>>,
    object_access: Option<WIPOffset<BankSeatObjectAccess<'b>>>,
    npc_access: Option<WIPOffset<BankSeatNpcAccess<'b>>>,
    fallback_access: Option<WIPOffset<BankSeatObjectAccess<'b>>>,
    return_to: Option<WIPOffset<Tile<'b>>>,
}

fn bank_subtable_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
) -> BankSubtableOffs<'b> {
    let stand = bank.stand().map(|tile| bank_tile_off(b, tile));
    let destination = bank
        .destination()
        .map(|destination| bank_destination_off(b, destination));
    let object_access = bank
        .object_access()
        .map(|access| bank_object_access_off(b, access));
    let npc_access = bank
        .npc_access()
        .map(|access| bank_npc_access_off(b, access));
    let fallback_access = bank
        .fallback_access()
        .map(|access| bank_object_access_off(b, access));
    let return_to = bank.return_to().map(|tile| bank_tile_off(b, tile));
    BankSubtableOffs {
        stand,
        destination,
        object_access,
        npc_access,
        fallback_access,
        return_to,
    }
}

struct BankVectorOffs<'b> {
    keep_names: Option<WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>>>,
    obstacles: Option<WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>>>,
    expected_pack: Option<WIPOffset<flatbuffers::Vector<'b, BankPackRow>>>,
    category_overrides: Option<WIPOffset<flatbuffers::Vector<'b, BankCategoryOverride>>>,
}

type BankStringsOff<'b> =
    Option<WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>>>;
type BankRowVectorOff<'b, T> = Option<WIPOffset<flatbuffers::Vector<'b, T>>>;

fn bank_string_vector_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
) -> (BankStringsOff<'b>, BankStringsOff<'b>) {
    let keep_names = if bank.keep_names().is_empty() {
        None
    } else {
        Some(bank_string_vector_off(b, bank.keep_names()))
    };
    let obstacles = if bank.obstacles().is_empty() {
        None
    } else {
        Some(bank_string_vector_off(b, bank.obstacles()))
    };
    (keep_names, obstacles)
}

fn bank_packed_vector_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
) -> (
    BankRowVectorOff<'b, BankPackRow>,
    BankRowVectorOff<'b, BankCategoryOverride>,
) {
    let expected_pack = bank.expected_pack().map(|rows| {
        let mut packed = [BankPackRow::new(0, 0, 0); script::bank::request::MAX_EXPECTED_PACK_ROWS];
        for (out, row) in packed.iter_mut().zip(rows) {
            *out = BankPackRow::new(row.slot, row.id, row.count);
        }
        b.create_vector(&packed[..rows.len().min(packed.len())])
    });
    let category_overrides = if bank.category_overrides().is_empty() {
        None
    } else {
        let mut packed =
            [BankCategoryOverride::new(0, 0); script::bank::request::MAX_SORT_OVERRIDES];
        for (out, row) in packed.iter_mut().zip(bank.category_overrides()) {
            *out = BankCategoryOverride::new(row.id, row.category);
        }
        let len = bank.category_overrides().len().min(packed.len());
        Some(b.create_vector(&packed[..len]))
    };
    (expected_pack, category_overrides)
}

fn bank_vector_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
) -> BankVectorOffs<'b> {
    let (keep_names, obstacles) = bank_string_vector_offs(b, bank);
    let (expected_pack, category_overrides) = bank_packed_vector_offs(b, bank);
    BankVectorOffs {
        keep_names,
        obstacles,
        expected_pack,
        category_overrides,
    }
}

fn bank_add_item_selector_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut BankSeatArgsBuilder<'a, 'b, A>,
    bank: &script::bank::request::BankSeatArgs,
    text: BankTextOffs<'b>,
) {
    if let Some(item_id) = text.item_id {
        table.add_item_id(item_id);
    }
    if let Some(item_name) = text.item_name {
        table.add_item_name(item_name);
    }
    if let Some(menu_op) = text.menu_op {
        table.add_menu_op(menu_op);
    }
    if let Some(quantity) = bank.quantity() {
        table.add_quantity(quantity);
    }
    if let Some(lands_as_id) = bank.lands_as_id() {
        table.add_lands_as_id(lands_as_id);
    }
}

fn bank_add_subtable_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut BankSeatArgsBuilder<'a, 'b, A>,
    subtables: BankSubtableOffs<'b>,
) {
    if let Some(stand) = subtables.stand {
        table.add_stand(stand);
    }
    if let Some(destination) = subtables.destination {
        table.add_destination(destination);
    }
    if let Some(access) = subtables.object_access {
        table.add_object_access(access);
    }
    if let Some(access) = subtables.npc_access {
        table.add_npc_access(access);
    }
    if let Some(access) = subtables.fallback_access {
        table.add_fallback_access(access);
    }
    if let Some(return_to) = subtables.return_to {
        table.add_return_to(return_to);
    }
}

fn bank_add_request_scalar_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut BankSeatArgsBuilder<'a, 'b, A>,
    bank: &script::bank::request::BankSeatArgs,
    vectors: &BankVectorOffs<'b>,
) {
    if let Some(names) = vectors.keep_names {
        table.add_keep_names(names);
    }
    if let Some(timeout_ms) = bank.timeout_ms() {
        table.add_timeout_ms(timeout_ms);
    }
    if let Some(baseline_generation) = bank.baseline_generation() {
        table.add_baseline_generation(baseline_generation);
    }
    if let Some(prefer_nearby) = bank.prefer_nearby() {
        table.add_prefer_nearby(prefer_nearby);
    }
    if let Some(nearby_radius) = bank.nearby_radius() {
        table.add_nearby_radius(nearby_radius);
    }
    if let Some(obstacles) = vectors.obstacles {
        table.add_obstacles(obstacles);
    }
}

fn bank_add_mode_toggle_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut BankSeatArgsBuilder<'a, 'b, A>,
    bank: &script::bank::request::BankSeatArgs,
) {
    if let Some(allow_wilderness) = bank.allow_wilderness() {
        table.add_allow_wilderness(allow_wilderness);
    }
    if let Some(use_mage_bank) = bank.use_mage_bank() {
        table.add_use_mage_bank(use_mage_bank);
    }
    if let Some(use_zanaris_bank) = bank.use_zanaris_bank() {
        table.add_use_zanaris_bank(use_zanaris_bank);
    }
    table.add_note_mode(bank.note_mode());
    table.add_deposit_all(bank.deposit_all());
    table.add_common_junk(bank.common_junk());
    table.add_hooks_present(bank.hooks_present());
}

fn bank_add_pack_vector_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut BankSeatArgsBuilder<'a, 'b, A>,
    vectors: &BankVectorOffs<'b>,
) {
    if let Some(rows) = vectors.expected_pack {
        table.add_expected_pack(rows);
    }
    if let Some(rows) = vectors.category_overrides {
        table.add_category_overrides(rows);
    }
}

fn bank_add_optional_offs<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut BankSeatArgsBuilder<'a, 'b, A>,
    bank: &script::bank::request::BankSeatArgs,
    text: BankTextOffs<'b>,
    subtables: BankSubtableOffs<'b>,
    vectors: BankVectorOffs<'b>,
) {
    bank_add_item_selector_fields(table, bank, text);
    bank_add_subtable_fields(table, subtables);
    bank_add_request_scalar_fields(table, bank, &vectors);
    bank_add_mode_toggle_fields(table, bank);
    bank_add_pack_vector_fields(table, &vectors);
}

pub(super) fn bank_args_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
) -> WIPOffset<BankSeatArgs<'b>> {
    let operation = bank.operation();
    let text = bank_text_fields_off(b, bank, operation);
    let subtables = bank_subtable_offs(b, bank);
    let vectors = bank_vector_offs(b, bank);
    let mut table = BankSeatArgsBuilder::new(b);
    table.add_operation(bank_operation_wire(operation));
    bank_add_optional_offs(&mut table, bank, text, subtables, vectors);
    table.finish()
}
