use super::*;
use api::snapshot::WorldTile;

pub(super) fn dispatch_single_interact_req(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    owner_slot: Option<&mut script::SlotScript>,
    revision: api::selected::ClientRevision,
    req: script::interact::InteractReq,
) -> bool {
    use script::interact::InteractReq;
    match req {
        InteractReq::OpenBooth {
            x,
            z,
            level,
            id,
            name: booth_name,
            action,
        } => dispatch_open_booth(
            ix,
            context,
            owner_slot,
            OpenBoothRequest {
                target: WorldTile { x, z, level },
                id,
                booth_name: booth_name.as_deref(),
                action: action.as_deref(),
            },
        ),
        InteractReq::OpenStand {
            x,
            z,
            level,
            kind,
            name,
            stand_op,
            ..
        } => dispatch_open_stand(
            ix,
            context,
            owner_slot,
            OpenStandRequest {
                tile: WorldTile { x, z, level },
                kind: &kind,
                name: name.as_deref(),
                stand_op,
            },
        ),
        InteractReq::Walk {
            x,
            z,
            level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id,
            track_door_crossing,
            avoid,
            cross,
            allow_danger_zones,
        } => dispatch_walk_request(
            context,
            owner_slot,
            WalkRequestArgs {
                dest: WorldTile { x, z, level },
                radius: 0,
                exact: true,
                compat_tile_intent: false,
                allow_teleports,
                allow_wilderness,
                allow_bank_fetch,
                allow_prereq_dialogue,
                allow_quest_start,
                request_id,
                track_door_crossing,
                avoid,
                cross,
                allow_danger_zones,
            },
        ),
        InteractReq::WalkNear {
            x,
            z,
            level,
            radius,
            compat_tile_intent,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id,
            track_door_crossing,
            avoid,
            cross,
            allow_danger_zones,
        } => dispatch_walk_request(
            context,
            owner_slot,
            WalkRequestArgs {
                dest: WorldTile { x, z, level },
                radius,
                exact: false,
                compat_tile_intent,
                allow_teleports,
                allow_wilderness,
                allow_bank_fetch,
                allow_prereq_dialogue,
                allow_quest_start,
                request_id,
                track_door_crossing,
                avoid,
                cross,
                allow_danger_zones,
            },
        ),
        InteractReq::AbortWalk { request_id } => {
            retire_logical_walk(
                owner_slot,
                context.navs,
                context.name,
                Some(request_id),
                script::native::WalkEnd::Cancelled,
            );
            false
        }
        InteractReq::WalkNearestBank => dispatch_walk_nearest_bank(context, revision),
        InteractReq::WalkTo { x, z, level } => {
            dispatch_walk_to(ix, context, WorldTile { x, z, level })
        }
        InteractReq::InspectRoute {
            x,
            z,
            level,
            from_x,
            from_z,
            from_level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            avoid,
            cross,
            request_id,
            max_expansions,
        } => {
            dispatch_inspect_route(
                context,
                InspectRouteArgs {
                    from: WorldTile {
                        x: from_x,
                        z: from_z,
                        level: from_level,
                    },
                    to: WorldTile { x, z, level },
                    allow_teleports,
                    allow_wilderness,
                    allow_bank_fetch,
                    avoid,
                    cross,
                    request_id,
                    max_expansions,
                },
            );
            true
        }
        InteractReq::InspectAck { seq, generation } => apply_inspect_ack(context, seq, generation),
        other => dispatch_bank_req(ix, context, revision, other),
    }
}

/// Record a route inspection's acknowledgement on the slot's inspect state.
fn apply_inspect_ack(context: &InteractContext<'_>, seq: u64, generation: u64) -> bool {
    if let Some(bot) = context
        .navs
        .lock()
        .expect("navs mutex poisoned")
        .get_mut(context.name)
    {
        bot.aux.inspect.apply_ack(seq, generation);
    }
    false
}

/// Bank, inventory and held-item requests.
fn dispatch_bank_req(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    revision: api::selected::ClientRevision,
    req: script::interact::InteractReq,
) -> bool {
    use script::interact::InteractReq;
    match req {
        InteractReq::Deposit { name, id } => dispatch_deposit(ix, context, &name, id),
        InteractReq::Withdraw { name, action } => {
            dispatch_withdraw(ix, context.snapshot, context.obj_names, &name, &action)
        }
        InteractReq::WithdrawX { .. } => false,
        InteractReq::Held {
            name,
            action,
            slot: item_slot,
            target_item_id,
        } => dispatch_held(
            ix,
            context.snapshot,
            context.obj_names,
            HeldArgs {
                name: &name,
                action: &action,
                slot: item_slot,
                target_item_id,
            },
        ),
        InteractReq::HeldOp {
            item_id,
            slot,
            operation,
        } => dispatch_held_op(
            ix,
            context.snapshot,
            context.cache.as_deref(),
            item_id,
            slot,
            operation,
        ),
        InteractReq::InvButton {
            id,
            slot: item_slot,
            component,
            operation,
            bank_generation,
        } => dispatch_inv_button(
            ix,
            context.snapshot,
            InvButtonArgs {
                id,
                slot: item_slot,
                component,
                operation,
                bank_generation,
            },
        ),
        InteractReq::BankDrag {
            id,
            slot: item_slot,
            component,
            target_slot,
            insert,
            bank_generation,
        } => dispatch_bank_drag(
            ix,
            context.snapshot,
            BankDragArgs {
                id,
                item_slot,
                component,
                target_slot,
                insert,
                bank_generation,
            },
        ),
        InteractReq::PuzzleMove {
            id,
            slot: item_slot,
            component,
            generation,
        } => dispatch_puzzle_move(
            ix,
            context.snapshot,
            context.cache.as_deref(),
            PuzzleMoveArgs {
                id,
                slot: item_slot,
                component,
                generation,
            },
        ),
        other => dispatch_scene_req(ix, context, revision, other),
    }
}

/// Shop, panel, scene object and widget-target requests.
fn dispatch_scene_req(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    revision: api::selected::ClientRevision,
    req: script::interact::InteractReq,
) -> bool {
    use script::interact::InteractReq;
    match req {
        InteractReq::ShopButton {
            kind,
            name: _,
            id,
            slot: item_slot,
            component,
            chunk,
        } => dispatch_shop_button(
            ix,
            context.snapshot,
            ShopButtonArgs {
                kind: &kind,
                id,
                item_slot,
                component,
                chunk,
            },
        ),
        InteractReq::MakePanel {
            id,
            slot: item_slot,
            component,
            operation,
        } => dispatch_make_panel(ix, context.snapshot, id, item_slot, component, operation),
        InteractReq::Close => dispatch_close_logged(ix),
        InteractReq::Npc {
            name,
            action,
            index,
        } => dispatch_npc(ix, context, &name, action, index),
        InteractReq::Loc {
            x,
            z,
            level,
            action,
            id,
        } => dispatch_loc(ix, context, WorldTile { x, z, level }, action, id),
        InteractReq::Obj {
            x,
            z,
            level,
            name,
            action,
            id,
        } => dispatch_obj(
            ix,
            context,
            WorldTile { x, z, level },
            name.as_deref(),
            action,
            id,
        ),
        InteractReq::Player { name, action } => {
            dispatch_player(ix, context.snapshot, &name, action)
        }
        InteractReq::UseOn {
            name,
            kind,
            target_name,
            x,
            z,
            level,
            index,
            source_item_id,
            source_item_slot,
            target_item_id,
            target_item_slot,
        } => dispatch_use_on(
            ix,
            context,
            UseOnArgs {
                name: &name,
                kind: &kind,
                target_name: target_name.as_deref(),
                x,
                z,
                level,
                index,
                source_item_id,
                source_item_slot,
                target_item_id,
                target_item_slot,
            },
        ),
        InteractReq::UseWidgetOn {
            component_id,
            kind,
            target_name,
            x,
            z,
            level,
            index,
            target_id,
            target_item_id,
            target_item_slot,
        } => dispatch_use_widget_on(
            ix,
            context,
            component_id,
            OpTargetQuery {
                kind: &kind,
                target_name: target_name.as_deref(),
                target_item_id,
                target_item_slot,
                tile: WorldTile { x, z, level },
                index,
                target_id,
            },
        ),
        other => dispatch_dialog_req(ix, context, revision, other),
    }
}

/// Dialogue, modal, tab and duel requests.
fn dispatch_dialog_req(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    revision: api::selected::ClientRevision,
    req: script::interact::InteractReq,
) -> bool {
    use api::interact::SendResult;
    use script::interact::InteractReq;
    match req {
        InteractReq::SayPublic { text } => {
            matches!(ix.say_public(&text), SendResult::Sent { .. })
        }
        InteractReq::ContinueDialog { component_id } => {
            matches!(ix.continue_dialog(component_id), SendResult::Sent { .. })
        }
        InteractReq::Answer { option } => {
            matches!(ix.answer_choice(option), SendResult::Sent { .. })
        }
        InteractReq::IfButton { component_id } => {
            dispatch_if_button(ix, context.snapshot, component_id)
        }
        InteractReq::DuelAccept {
            screen,
            partner,
            rules,
        } => dispatch_duel_accept(ix, context, revision, &screen, &partner, rules),
        InteractReq::CloseModal => matches!(ix.close_modal(), SendResult::Sent { .. }),
        InteractReq::AnswerCount { value } => {
            finish_bank_send(ix.answer_count(value), format_args!("count {value}"))
        }
        InteractReq::SideTab { tab } => matches!(ix.click_side_tab(tab), SendResult::Sent { .. }),
        other => dispatch_raw_or_settings_req(ix, context, other),
    }
}

fn dispatch_raw_or_settings_req(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    req: script::interact::InteractReq,
) -> bool {
    use api::interact::SendResult;
    use script::interact::InteractReq;
    match req {
        InteractReq::FlushOut => ix.flush_out(),
        InteractReq::WoodcutBatch {
            knife_id,
            knife_slot,
            knife_com_id,
            carrier_id,
            carrier_slot,
            carrier_com_id,
            loc_id,
            loc_x,
            loc_z,
            loc_op,
            make_one,
        } => matches!(
            ix.woodcut_batch(api::interact::WoodcutBatch {
                knife_id,
                knife_slot,
                knife_com_id,
                carrier_id,
                carrier_slot,
                carrier_com_id,
                loc_id,
                loc_x,
                loc_z,
                loc_op,
                make_one,
            }),
            SendResult::Sent { .. }
        ),
        other => dispatch_settings_req(ix, context, other),
    }
}

/// Equipment, settings and host-local requests. The earlier groups consume
/// every other request, so this group is the last of the chain.
fn dispatch_settings_req(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    req: script::interact::InteractReq,
) -> bool {
    use api::interact::SendResult;
    use script::interact::InteractReq;
    match req {
        InteractReq::Wear { name, id, slot } => {
            dispatch_wear(ix, context.snapshot, &name, id, slot)
        }
        InteractReq::Unequip { name } => {
            dispatch_unequip(ix, context.snapshot, context.obj_names, &name)
        }
        InteractReq::SetRun { on } => matches!(ix.set_run(on), SendResult::Sent { .. }),
        InteractReq::SetRetaliate { on } => {
            matches!(ix.set_retaliate(on), SendResult::Sent { .. })
        }
        InteractReq::SetNoteMode { on } => {
            finish_bank_send(ix.set_note_mode(on), format_args!("note mode on={on}"))
        }
        InteractReq::Key { down, key, .. } => ix.apply_amount_key(down, &key),
        InteractReq::RunPolicyOverride { .. } => false,
        InteractReq::GatherRun { .. }
        | InteractReq::GatherStop { .. }
        | InteractReq::CombatFight { .. }
        | InteractReq::CombatStop { .. }
        | InteractReq::CastNpc { .. }
        | InteractReq::Team(_)
        | InteractReq::ProgressRead { .. } => false,
        InteractReq::Mouse { .. }
        | InteractReq::KeyGesture { .. }
        | InteractReq::SetCameraYaw { .. }
        | InteractReq::NoteProgress
        | InteractReq::LoopSettled
        | InteractReq::WaitEnqueued
        | InteractReq::WaitSettled
        | InteractReq::RecoveryAnchor { .. }
        | InteractReq::RecoveryAnchorNone
        | InteractReq::ChannelOpen { .. }
        | InteractReq::ChannelPost { .. }
        | InteractReq::ChannelClose { .. }
        | InteractReq::ChannelMessage { .. }
        | InteractReq::ChannelStatus { .. } => false,
        _ => unreachable!("earlier dispatch groups consume every other request"),
    }
}
