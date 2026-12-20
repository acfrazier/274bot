use super::super::entity_377::{
    actor_target_field_matches, ActorReference377, PLAYER_NEW_INDEX_SENTINEL_377,
};
use super::{
    require_reference, PacketContext377, PacketErrorKind377, PlayerActorUpdate377,
    PlayerAddition377, PlayerAppearance377, PlayerInfo377, PlayerUpdateBlock377, ReferenceKind377,
};

pub(super) fn validate(
    info: &PlayerInfo377<'_>,
    context: &impl PacketContext377,
) -> Result<(), PacketErrorKind377> {
    validate_old_visible(info, context)?;
    let additions = validate_additions(&info.additions)?;
    validate_updates(info, context, &additions)
}

fn validate_old_visible(
    info: &PlayerInfo377<'_>,
    context: &impl PacketContext377,
) -> Result<(), PacketErrorKind377> {
    let visible_count = context
        .visible_player_count()
        .ok_or(PacketErrorKind377::InvalidValue("visible_player_count"))?;
    if info.old_visible_count != info.old_visible.len() || info.old_visible_count > visible_count {
        return Err(PacketErrorKind377::InvalidValue("old_visible_player_count"));
    }
    Ok(())
}

fn validate_additions(additions: &[PlayerAddition377]) -> Result<[u64; 32], PacketErrorKind377> {
    let mut seen = [0u64; 32];
    for addition in additions {
        if addition.index < 0 || addition.index >= PLAYER_NEW_INDEX_SENTINEL_377 {
            return Err(PacketErrorKind377::InvalidValue("new_player_index"));
        }
        let slot = addition.index as usize;
        let word = slot / 64;
        let bit = 1u64 << (slot % 64);
        if seen[word] & bit != 0 {
            return Err(PacketErrorKind377::InvalidValue(
                "duplicate_new_player_index",
            ));
        }
        seen[word] |= bit;
    }
    Ok(seen)
}

struct PlayerUpdateValidation {
    old_updates: [u64; 4],
    new_updates: [u64; 32],
    local_update: bool,
    next_block: usize,
}

fn validate_updates(
    info: &PlayerInfo377<'_>,
    context: &impl PacketContext377,
    additions: &[u64; 32],
) -> Result<(), PacketErrorKind377> {
    let mut state = PlayerUpdateValidation {
        old_updates: [0; 4],
        new_updates: [0; 32],
        local_update: false,
        next_block: 0,
    };
    for update in &info.updates {
        validate_update_range(update, info.blocks.len(), state.next_block)?;
        state.next_block = update.blocks.end;
        validate_update_actor(info, update, additions, &mut state)?;
        validate_update_blocks(context, &info.blocks[update.blocks.clone()])?;
    }
    if state.next_block != info.blocks.len() {
        return Err(PacketErrorKind377::InvalidValue(
            "unassigned_player_update_blocks",
        ));
    }
    Ok(())
}

fn validate_update_range(
    update: &PlayerActorUpdate377,
    block_count: usize,
    next_block: usize,
) -> Result<(), PacketErrorKind377> {
    if update.blocks.start != next_block
        || update.blocks.start > update.blocks.end
        || update.blocks.end > block_count
    {
        return Err(PacketErrorKind377::InvalidValue(
            "player_update_block_range",
        ));
    }
    Ok(())
}

fn validate_update_actor(
    info: &PlayerInfo377<'_>,
    update: &PlayerActorUpdate377,
    additions: &[u64; 32],
    state: &mut PlayerUpdateValidation,
) -> Result<(), PacketErrorKind377> {
    match update.actor {
        ActorReference377::LocalPlayer if !state.local_update => state.local_update = true,
        ActorReference377::LocalPlayer => {
            return Err(PacketErrorKind377::InvalidValue(
                "duplicate_local_player_update",
            ));
        }
        ActorReference377::OldVisible(ordinal)
            if ordinal < info.old_visible_count
                && !info.old_visible[ordinal].removed
                && state.old_updates[ordinal / 64] & (1u64 << (ordinal % 64)) == 0 =>
        {
            state.old_updates[ordinal / 64] |= 1u64 << (ordinal % 64);
        }
        ActorReference377::OldVisible(_) => {
            return Err(PacketErrorKind377::InvalidValue(
                "player_update_old_ordinal",
            ));
        }
        ActorReference377::New(index)
            if index >= 0
                && (index as usize) < PLAYER_NEW_INDEX_SENTINEL_377 as usize
                && additions[index as usize / 64] & (1u64 << (index as usize % 64)) != 0
                && state.new_updates[index as usize / 64] & (1u64 << (index as usize % 64))
                    == 0 =>
        {
            state.new_updates[index as usize / 64] |= 1u64 << (index as usize % 64);
        }
        ActorReference377::New(_) => {
            return Err(PacketErrorKind377::InvalidValue("player_update_new_index"));
        }
    }
    Ok(())
}

fn validate_update_blocks(
    context: &impl PacketContext377,
    blocks: &[PlayerUpdateBlock377<'_>],
) -> Result<(), PacketErrorKind377> {
    for block in blocks {
        validate_update_block(context, block)?;
    }
    Ok(())
}

fn validate_update_block(
    context: &impl PacketContext377,
    block: &PlayerUpdateBlock377<'_>,
) -> Result<(), PacketErrorKind377> {
    use ReferenceKind377 as R;
    match block {
        PlayerUpdateBlock377::Animation {
            sequence: Some(sequence),
            ..
        } => require_reference(context, R::Sequence, *sequence),
        PlayerUpdateBlock377::SpotAnimation {
            animation: Some(animation),
            ..
        } => require_reference(context, R::Spotanim, *animation),
        PlayerUpdateBlock377::Appearance(appearance) => validate_appearance(context, appearance),
        PlayerUpdateBlock377::FaceEntity(target) if !actor_target_field_matches(*target) => {
            Err(PacketErrorKind377::InvalidValue("face_entity_target"))
        }
        _ => Ok(()),
    }
}

fn validate_appearance(
    context: &impl PacketContext377,
    appearance: &PlayerAppearance377<'_>,
) -> Result<(), PacketErrorKind377> {
    use ReferenceKind377 as R;
    if let Some(npc) = appearance.npc_transform {
        require_reference(context, R::Npc, npc)?;
    }
    for (slot, part) in appearance.equipment.iter().enumerate() {
        let Some(part) = part else {
            continue;
        };
        if *part == 65535 && slot == 0 && appearance.npc_transform.is_some() {
            continue;
        }
        if (256..512).contains(part) {
            require_reference(context, R::IdentityKit, *part - 256)?;
        } else if *part >= 512 {
            require_reference(context, R::Object, *part - 512)?;
        }
    }
    for sequence in appearance.sequences.iter().flatten() {
        require_reference(context, R::Sequence, *sequence)?;
    }
    Ok(())
}
