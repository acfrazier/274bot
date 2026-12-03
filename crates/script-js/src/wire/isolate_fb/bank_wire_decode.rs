//! Bank wire-text bounds and bank argument decoding.

use super::*;

fn add_bank_wire_text(bytes: &mut usize, strings: &mut usize, value: &str) -> Result<(), String> {
    *bytes = bytes
        .checked_add(value.len())
        .filter(|total| *total <= MAX_START_CHARGE)
        .ok_or_else(|| format!("bank start text exceeds {MAX_START_CHARGE} bytes"))?;
    *strings += 1;
    Ok(())
}

fn add_bank_wire_object_text(
    bytes: &mut usize,
    strings: &mut usize,
    access: BankSeatObjectAccess<'_>,
) -> Result<(), String> {
    for value in [
        access.name(),
        access.op(),
        access.open_first_name(),
        access.open_first_op(),
    ]
    .into_iter()
    .flatten()
    {
        add_bank_wire_text(bytes, strings, value)?;
    }
    Ok(())
}

fn add_bank_wire_npc_text(
    bytes: &mut usize,
    strings: &mut usize,
    access: BankSeatNpcAccess<'_>,
) -> Result<(), String> {
    for value in [access.name(), access.op(), access.choose()]
        .into_iter()
        .flatten()
    {
        add_bank_wire_text(bytes, strings, value)?;
    }
    Ok(())
}

fn validate_bank_wire_text_bounds(row: BankSeatArgs<'_>) -> Result<(), String> {
    let mut bytes = 0usize;
    let mut strings = 0usize;
    if let Some(value) = row.item_name() {
        add_bank_wire_text(&mut bytes, &mut strings, value)?;
    }
    if let Some(value) = row.menu_op() {
        add_bank_wire_text(&mut bytes, &mut strings, value)?;
    }
    if let Some(access) = row.object_access() {
        add_bank_wire_object_text(&mut bytes, &mut strings, access)?;
    }
    if let Some(access) = row.fallback_access() {
        add_bank_wire_object_text(&mut bytes, &mut strings, access)?;
    }
    if let Some(access) = row.npc_access() {
        add_bank_wire_npc_text(&mut bytes, &mut strings, access)?;
    }
    if let Some(destination) = row.destination() {
        if let Some(access) = destination.object_access() {
            add_bank_wire_object_text(&mut bytes, &mut strings, access)?;
        }
        if let Some(access) = destination.npc_access() {
            add_bank_wire_npc_text(&mut bytes, &mut strings, access)?;
        }
    }
    for values in [row.keep_names(), row.obstacles()].into_iter().flatten() {
        for value in values.iter() {
            add_bank_wire_text(&mut bytes, &mut strings, value)?;
        }
    }
    if strings > MAX_START_CHARGE / 16 {
        return Err("bank start string count exceeds the start charge bound".into());
    }
    Ok(())
}

fn bank_operation_from_wire(
    operation: BankSeatOperation,
) -> Result<script::bank::request::BankSeatOperation, String> {
    use script::bank::request::BankSeatOperation as Operation;
    match operation {
        BankSeatOperation::None => Ok(Operation::None),
        BankSeatOperation::OpenBooth => Ok(Operation::OpenBooth),
        BankSeatOperation::OpenNearest => Ok(Operation::OpenNearest),
        BankSeatOperation::OpenNearestWorld => Ok(Operation::OpenNearestWorld),
        BankSeatOperation::OpenObject => Ok(Operation::OpenObject),
        BankSeatOperation::OpenNpc => Ok(Operation::OpenNpc),
        BankSeatOperation::OpenAccess => Ok(Operation::OpenAccess),
        BankSeatOperation::Open => Ok(Operation::Open),
        BankSeatOperation::Select => Ok(Operation::Select),
        BankSeatOperation::DepositLabel => Ok(Operation::DepositLabel),
        BankSeatOperation::WithdrawLabel => Ok(Operation::WithdrawLabel),
        BankSeatOperation::WithdrawDelta => Ok(Operation::WithdrawDelta),
        BankSeatOperation::WithdrawLoad => Ok(Operation::WithdrawLoad),
        BankSeatOperation::DepositAll => Ok(Operation::DepositAll),
        BankSeatOperation::DepositKeep => Ok(Operation::DepositKeep),
        BankSeatOperation::DepositMatch => Ok(Operation::DepositMatch),
        BankSeatOperation::SetNoteMode => Ok(Operation::SetNoteMode),
        BankSeatOperation::Close => Ok(Operation::Close),
        BankSeatOperation::WaitReady => Ok(Operation::WaitReady),
        BankSeatOperation::WaitSnapshotAfter => Ok(Operation::WaitSnapshotAfter),
        BankSeatOperation::BankNearest => Ok(Operation::BankNearest),
        BankSeatOperation::PurgePack => Ok(Operation::PurgePack),
        BankSeatOperation::WithdrawCoins => Ok(Operation::WithdrawCoins),
        BankSeatOperation::Pace => Ok(Operation::Pace),
        BankSeatOperation::BackpackReady => Ok(Operation::BackpackReady),
        BankSeatOperation::Sort => Ok(Operation::Sort),
        _ => Err(format!("unknown bank seat operation {operation:?}")),
    }
}

fn decode_bank_tile(tile: Tile<'_>) -> api::snapshot::WorldTile {
    api::snapshot::WorldTile {
        x: tile.x(),
        z: tile.z(),
        level: tile.level(),
    }
}

fn decode_bank_object_access(
    row: BankSeatObjectAccess<'_>,
) -> Result<script::bank::request::BankSeatObjectAccess, String> {
    Ok(script::bank::request::BankSeatObjectAccess::new(
        row.name()
            .ok_or_else(|| "bank object access has no name".to_string())?
            .to_owned(),
        row.op()
            .ok_or_else(|| "bank object access has no op".to_string())?
            .to_owned(),
        row.open_first_name().map(str::to_owned),
        row.open_first_op().map(str::to_owned),
    ))
}

fn decode_bank_npc_access(
    row: BankSeatNpcAccess<'_>,
) -> Result<script::bank::request::BankSeatNpcAccess, String> {
    Ok(script::bank::request::BankSeatNpcAccess::new(
        row.name()
            .ok_or_else(|| "bank NPC access has no name".to_string())?
            .to_owned(),
        row.op()
            .ok_or_else(|| "bank NPC access has no op".to_string())?
            .to_owned(),
        row.choose().map(str::to_owned),
    ))
}

fn decode_bank_destination(
    row: BankSeatDestination<'_>,
) -> Result<script::bank::request::BankSeatDestination, String> {
    Ok(script::bank::request::BankSeatDestination::new(
        row.tile()
            .map(decode_bank_tile)
            .ok_or_else(|| "bank destination has no tile".to_string())?,
        row.object_access()
            .map(decode_bank_object_access)
            .transpose()?,
        row.npc_access().map(decode_bank_npc_access).transpose()?,
    ))
}

pub(super) fn decode_bank_args(
    row: BankSeatArgs<'_>,
    kind: NativeKind,
) -> Result<script::bank::request::BankSeatArgs, String> {
    validate_bank_wire_text_bounds(row)?;
    let operation = bank_operation_from_wire(row.operation())?;
    let mut args = script::bank::request::BankSeatArgs::new(operation);
    if operation == script::bank::request::BankSeatOperation::WithdrawLoad {
        args.set_withdraw_load_selector(match (row.item_id(), row.item_name()) {
            (Some(id), None) => Some(script::bank::request::WithdrawLoadSelector::Id(id)),
            (None, Some(name)) => Some(script::bank::request::WithdrawLoadSelector::Name(
                name.to_owned(),
            )),
            (None, None) => None,
            (Some(_), Some(_)) => {
                return Err("WithdrawLoad requires exactly one of item_id and item_name".to_string())
            }
        });
    } else {
        args.set_item_id(row.item_id());
        args.set_item_name(row.item_name().map(str::to_owned));
    }
    args.set_menu_op(row.menu_op().map(str::to_owned));
    args.set_quantity(row.quantity());
    args.set_lands_as_id(row.lands_as_id());
    args.set_stand(row.stand().map(decode_bank_tile));
    args.set_destination(row.destination().map(decode_bank_destination).transpose()?);
    args.set_object_access(
        row.object_access()
            .map(decode_bank_object_access)
            .transpose()?,
    );
    args.set_npc_access(row.npc_access().map(decode_bank_npc_access).transpose()?);
    args.set_fallback_access(
        row.fallback_access()
            .map(decode_bank_object_access)
            .transpose()?,
    );
    args.set_return_to(row.return_to().map(decode_bank_tile));
    args.set_keep_names(
        row.keep_names()
            .map(|names| names.iter().map(str::to_owned).collect())
            .unwrap_or_default(),
    );
    args.set_timeout_ms(row.timeout_ms());
    args.set_baseline_generation(row.baseline_generation());
    args.set_prefer_nearby(row.prefer_nearby());
    args.set_nearby_radius(row.nearby_radius());
    args.set_obstacles(
        row.obstacles()
            .map(|names| names.iter().map(str::to_owned).collect())
            .unwrap_or_default(),
    );
    // The builder writes explicit defaults. An absent scalar is therefore
    // distinct from the caller explicitly setting false.
    let has_wilderness = row._tab.vtable().get(BankSeatArgs::VT_ALLOW_WILDERNESS) != 0;
    args.set_allow_wilderness(has_wilderness.then(|| row.allow_wilderness()));
    args.set_use_mage_bank(row.use_mage_bank());
    args.set_use_zanaris_bank(row.use_zanaris_bank());
    args.set_note_mode(row.note_mode());
    args.set_deposit_all(row.deposit_all());
    args.set_common_junk(row.common_junk());
    args.set_hooks_present(row.hooks_present());
    // Bound raw vectors before allocating their owned copies.
    if let Some(rows) = row.expected_pack() {
        if rows.len() > script::bank::request::MAX_EXPECTED_PACK_ROWS {
            return Err(script::bank::request::BankRequestError::TooManyExpectedRows.to_string());
        }
        args.set_expected_pack(Some(
            rows.iter()
                .map(|row| script::bank::request::BankPackRow {
                    slot: row.slot(),
                    id: row.id(),
                    count: row.count(),
                })
                .collect(),
        ));
    }
    if let Some(rows) = row.category_overrides() {
        if rows.len() > script::bank::request::MAX_SORT_OVERRIDES {
            return Err(script::bank::request::BankRequestError::TooManyOverrides.to_string());
        }
        args.set_category_overrides(
            rows.iter()
                .map(|row| script::bank::request::BankCategoryOverride {
                    id: row.id(),
                    category: row.category(),
                })
                .collect(),
        );
    }
    args.validate(kind).map_err(|error| error.to_string())?;
    Ok(args)
}
