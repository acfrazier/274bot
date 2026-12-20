use super::super::{Client, LOCAL_PLAYER_INDEX, MAX_NPC_COUNT, MAX_PLAYER_COUNT, REMOVAL_CAPACITY};
use super::{bit, bytes, optional_id, signed5, ActorFrame, Appearance, Mask, Movement};
use crate::io::Packet;
use crate::wordfilter::WordPack;

pub(super) fn decode(c: &Client, npc: bool, p: &mut Packet) -> ActorFrame {
    let mut frame = ActorFrame {
        npc,
        plane: None,
        retained: Vec::new(),
        removed: Vec::new(),
        movements: Vec::new(),
        masks: Vec::new(),
    };
    let mut updates = Vec::new();
    p.gbit_start();
    decode_local_movement(c, npc, p, &mut frame, &mut updates);
    let (old_count, ids) = if npc {
        (c.npc_count, &c.npc_ids)
    } else {
        (c.player_count, &c.player_ids)
    };
    let old_count = usize::try_from(old_count).expect("negative actor count");
    assert!(old_count <= ids.len());
    let count = bit(p, 8) as usize;
    assert!(count <= old_count, "too many retained actors");
    frame.removed.extend_from_slice(&ids[count..old_count]);
    for &id in &ids[..count] {
        decode_old_visible_actor(c, npc, p, id, &mut frame, &mut updates);
    }
    decode_new_actors(c, npc, p, &mut frame, &mut updates);
    p.gbit_end();
    let max_actors = if npc { MAX_NPC_COUNT } else { MAX_PLAYER_COUNT };
    assert!(frame.retained.len() <= max_actors);
    assert!(frame.removed.len() <= REMOVAL_CAPACITY);
    assert!(updates.len() <= MAX_PLAYER_COUNT);
    for &id in &frame.removed {
        assert!(id >= 0 && (id as usize) < max_actors);
    }
    for index in updates {
        let operations = decode_actor_mask(npc, p);
        frame.masks.push((index, operations));
    }
    assert_eq!(p.available(), 0, "unconsumed actor frame");
    frame
}

fn decode_local_movement(
    c: &Client,
    npc: bool,
    p: &mut Packet,
    frame: &mut ActorFrame,
    updates: &mut Vec<usize>,
) {
    if npc || bit(p, 1) == 0 {
        return;
    }
    let local = LOCAL_PLAYER_INDEX as usize;
    assert!(c.local_player.is_some(), "missing local actor");
    match bit(p, 2) {
        0 => updates.push(local),
        kind @ (1 | 2) => {
            let first = bit(p, 3);
            let second = if kind == 2 { Some(bit(p, 3)) } else { None };
            frame.movements.push((
                local,
                Movement::Step {
                    run: kind == 2,
                    first,
                    second,
                },
            ));
            if bit(p, 1) != 0 {
                updates.push(local);
            }
        }
        3 => {
            frame.plane = Some(bit(p, 2));
            let x = bit(p, 7);
            let z = bit(p, 7);
            let jump = bit(p, 1) != 0;
            frame
                .movements
                .push((local, Movement::Teleport { x, z, jump }));
            if bit(p, 1) != 0 {
                updates.push(local);
            }
        }
        _ => unreachable!(),
    }
}

fn decode_old_visible_actor(
    c: &Client,
    npc: bool,
    p: &mut Packet,
    id: i32,
    frame: &mut ActorFrame,
    updates: &mut Vec<usize>,
) {
    let index = usize::try_from(id).expect("negative actor index");
    let exists = if npc {
        c.npc.get(index).is_some_and(Option::is_some)
    } else {
        c.players.get(index).is_some_and(Option::is_some)
    };
    assert!(exists, "missing retained actor");
    if bit(p, 1) == 0 {
        frame.retained.push(id);
        return;
    }
    match bit(p, 2) {
        0 => {
            frame.retained.push(id);
            updates.push(index);
        }
        kind @ (1 | 2) => {
            frame.retained.push(id);
            let first = bit(p, 3);
            let second = if kind == 2 { Some(bit(p, 3)) } else { None };
            frame.movements.push((
                index,
                Movement::Step {
                    run: kind == 2,
                    first,
                    second,
                },
            ));
            if bit(p, 1) != 0 {
                updates.push(index);
            }
        }
        3 => frame.removed.push(id),
        _ => unreachable!(),
    }
}

fn decode_new_actors(
    c: &Client,
    npc: bool,
    p: &mut Packet,
    frame: &mut ActorFrame,
    updates: &mut Vec<usize>,
) {
    let threshold = if npc { 21 } else { 10 };
    while p.bit_pos + threshold < p.frame_end().expect("bounded actor frame") * 8 {
        let id = bit(p, if npc { 14 } else { 11 });
        if id == if npc { 16383 } else { 2047 } {
            break;
        }
        let index = id as usize;
        assert!(index < if npc { MAX_NPC_COUNT } else { MAX_PLAYER_COUNT });
        let npc_type = if npc { Some(bit(p, 11) as usize) } else { None };
        let dx = signed5(p);
        let dz = signed5(p);
        let jump = bit(p, 1) != 0;
        let extended = bit(p, 1) != 0;
        let appearance = if !npc && c.players.get(index).is_none_or(|p| p.is_none()) {
            c.player_appearance_buffer
                .get(index)
                .and_then(|p| p.as_ref())
                .map(|p| Appearance::decode(p.data().to_vec()))
        } else {
            None
        };
        assert!(c.local_player.is_some(), "missing local origin");
        frame.retained.push(id);
        frame.movements.push((
            index,
            Movement::New {
                dx,
                dz,
                jump,
                npc_type,
                appearance,
            },
        ));
        if extended {
            updates.push(index);
        }
    }
}

fn decode_actor_mask(npc: bool, p: &mut Packet) -> Vec<Mask> {
    let mut mask = p.g1();
    if !npc && mask & 128 != 0 {
        mask |= p.g1() << 8;
    }
    let mut operations = Vec::new();
    decode_mask_common(npc, mask, p, &mut operations);
    decode_mask_extended(npc, mask, p, &mut operations);
    operations
}

fn decode_mask_common(npc: bool, mask: i32, p: &mut Packet, operations: &mut Vec<Mask>) {
    if mask & 1 != 0 {
        if npc {
            operations.push(ActorFrame::hit(p));
        } else {
            let length = p.g1() as usize;
            operations.push(Mask::Appearance(Appearance::decode(bytes(p, length))));
        }
    }
    if mask & 2 != 0 {
        operations.push(Mask::Anim(optional_id(p.g2()), p.g1()));
    }
    if mask & 4 != 0 {
        operations.push(Mask::Face(optional_id(p.g2())));
    }
    if mask & 8 != 0 {
        operations.push(Mask::Say(p.gjstr()));
    }
    if mask & 16 != 0 {
        operations.push(ActorFrame::hit(p));
    }
    if mask & 32 != 0 {
        operations.push(if npc {
            Mask::Type(p.g2() as usize)
        } else {
            Mask::Square(p.g2(), p.g2())
        });
    }
    if mask & 64 != 0 {
        decode_mask_chat(npc, p, operations);
    }
}

fn decode_mask_chat(npc: bool, p: &mut Packet, operations: &mut Vec<Mask>) {
    if npc {
        operations.push(Mask::Spot(optional_id(p.g2()), p.g4()));
    } else {
        let colour_effect = p.g2();
        let staff = p.g1();
        let length = p.g1() as usize;
        let mut packed = Packet::new(bytes(p, length));
        let text = WordPack::unpack(&mut packed, length);
        operations.push(Mask::Chat {
            colour_effect,
            staff,
            text,
        });
    }
}

fn decode_mask_extended(npc: bool, mask: i32, p: &mut Packet, operations: &mut Vec<Mask>) {
    if npc {
        if mask & 128 != 0 {
            operations.push(Mask::Square(p.g2(), p.g2()));
        }
    } else {
        if mask & 256 != 0 {
            operations.push(Mask::Spot(optional_id(p.g2()), p.g4()));
        }
        if mask & 512 != 0 {
            operations.push(Mask::Exact {
                x0: p.g1(),
                z0: p.g1(),
                x1: p.g1(),
                z1: p.g1(),
                end: p.g2(),
                start: p.g2(),
                facing: p.g1(),
            });
        }
        if mask & 1024 != 0 {
            operations.push(ActorFrame::hit(p));
        }
    }
}
