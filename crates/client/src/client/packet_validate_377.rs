use super::{
    require_reference, HintArrow377, InventoryEntry377, InventorySlot377, Operation377,
    PacketContext377, PacketErrorKind377, ReferenceKind377,
};

impl Operation377<'_> {
    pub(super) fn validate(
        &self,
        context: &impl PacketContext377,
    ) -> Result<(), PacketErrorKind377> {
        match self {
            Self::Interface(op) => op.validate(context),
            Self::Zone(frame) => frame.validate(context),
            Self::PlayerInfo(info) => info.validate(context),
            Self::NpcInfo(info) => info.validate(context),
            Self::Rebuild(rebuild) => rebuild.validate(context),
            Self::InventoryFull { component, entries } => {
                validate_inventory_full(context, *component, entries)
            }
            Self::InventoryPartial { component, entries } => {
                validate_inventory_partial(context, *component, entries)
            }
            Self::InventoryStopTransmit { component } => {
                validate_component(context, *component).map(|_| ())
            }
            _ => validate_other(self, context),
        }
    }
}

fn validate_other(
    operation: &Operation377<'_>,
    context: &impl PacketContext377,
) -> Result<(), PacketErrorKind377> {
    match operation {
        Operation377::Varp { id, .. } => require_reference(context, ReferenceKind377::Varp, *id),
        Operation377::UpdateStat { stat, .. } => {
            require_reference(context, ReferenceKind377::Stat, *stat)
        }
        Operation377::UpdatePid { slot, .. } => {
            require_reference(context, ReferenceKind377::Player, *slot)
        }
        Operation377::SynthSound { sound, delay, .. } if *delay != 65535 => {
            require_reference(context, ReferenceKind377::Sound, *sound)
        }
        Operation377::MidiSong(_) | Operation377::MidiJingle { .. } => {
            validate_midi(operation, context)
        }
        Operation377::Hint(_) => validate_hint(operation, context),
        _ => Ok(()),
    }
}

fn validate_midi(
    operation: &Operation377<'_>,
    context: &impl PacketContext377,
) -> Result<(), PacketErrorKind377> {
    let song = match operation {
        Operation377::MidiSong(song) if *song != -1 => *song,
        Operation377::MidiJingle { song, .. } => *song,
        _ => return Ok(()),
    };
    require_reference(context, ReferenceKind377::Midi, song)
}

fn validate_hint(
    operation: &Operation377<'_>,
    context: &impl PacketContext377,
) -> Result<(), PacketErrorKind377> {
    match operation {
        Operation377::Hint(HintArrow377::Player { slot, .. }) => {
            require_reference(context, ReferenceKind377::Player, *slot)
        }
        Operation377::Hint(HintArrow377::Npc { slot, .. }) => {
            require_reference(context, ReferenceKind377::NpcSlot, *slot)
        }
        _ => Ok(()),
    }
}

fn validate_component(
    context: &impl PacketContext377,
    component: i32,
) -> Result<usize, PacketErrorKind377> {
    require_reference(context, ReferenceKind377::Component, component)?;
    context
        .inventory_capacity(component)
        .ok_or(PacketErrorKind377::InvalidValue("inventory component"))
}

fn validate_inventory_full(
    context: &impl PacketContext377,
    component: i32,
    entries: &[InventoryEntry377],
) -> Result<(), PacketErrorKind377> {
    let capacity = validate_component(context, component)?;
    if entries.len() > capacity {
        return Err(PacketErrorKind377::InvalidValue("full inventory capacity"));
    }
    for entry in entries {
        validate_inventory_entry(context, entry)?;
    }
    Ok(())
}

fn validate_inventory_partial(
    context: &impl PacketContext377,
    component: i32,
    entries: &[InventorySlot377],
) -> Result<(), PacketErrorKind377> {
    let capacity = validate_component(context, component)?;
    for entry in entries {
        if (entry.slot as usize) < capacity {
            validate_inventory_entry(context, &entry.entry)?;
        }
    }
    Ok(())
}

fn validate_inventory_entry(
    context: &impl PacketContext377,
    entry: &InventoryEntry377,
) -> Result<(), PacketErrorKind377> {
    if entry.object_plus_one != 0 {
        require_reference(context, ReferenceKind377::Object, entry.object_plus_one - 1)?;
    }
    Ok(())
}
