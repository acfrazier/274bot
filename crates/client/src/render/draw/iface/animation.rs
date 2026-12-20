use crate::client::client::Client;
use crate::config::if_type::ComponentType;
use crate::render::Renderer;

struct AnimationChild {
    id: i32,
    kind: i32,
    anim: i32,
    anim2: i32,
    cycle: i32,
    frame: i32,
    rotation: i32,
}

impl Renderer {
    /// `animateInterface`: advance `id`'s children by `delta`. Java 274
    /// Client.java:1410 / 289:10424 recurse into type 1; 377:11558 uses type 0.
    /// A `TYPE_MODEL` child with a model anim selects the
    /// active/inactive seq (`get_if_active` picks `model_anim2` else
    /// `model_anim`), adds `delta` to `anim_cycle`, and steps `anim_frame`
    /// while the cycle exceeds the frame delay, wrapping with `loops` (TS
    /// 10571-10589). Missing children or a missing seq skip. Returns
    /// whether any child frame advanced. This state-only pass needs no head.
    pub fn animate_interface(client: &mut Client, id: i32, delta: i32) -> bool {
        let Some(child_count) = interface_child_count(client, id) else {
            return false;
        };
        let recursive_type = if client.revision().spec().interface_anim_recurses_layers {
            ComponentType::TYPE_LAYER
        } else {
            ComponentType::TYPE_UNUSED
        };
        let mut updated = false;
        for child_index in 0..child_count {
            let child_id = interface_child_id(client, id, child_index)
                .expect("the pass never unloads the parent or edits its decoded children");
            if child_id == -1 {
                break;
            }
            let Some(child) = animation_child(client, child_id) else {
                break;
            };
            if child.kind == recursive_type {
                updated |= Renderer::animate_interface(client, child_id, delta);
            }
            updated |= animate_model_child(client, &child, delta);
        }
        updated
    }
}

fn interface_child_count(client: &Client, id: i32) -> Option<usize> {
    let component = client.if_(id as usize)?;
    let children = component.children.as_ref()?;
    Some(children.len())
}

fn interface_child_id(client: &Client, id: i32, index: usize) -> Option<i32> {
    client
        .if_(id as usize)?
        .children
        .as_ref()
        .map(|children| children[index])
}

fn animation_child(client: &Client, id: i32) -> Option<AnimationChild> {
    let child = client.if_(id as usize)?;
    Some(AnimationChild {
        id,
        kind: child.r#type,
        anim: child.model_anim,
        anim2: child.model_anim2,
        cycle: child.anim_cycle,
        frame: child.anim_frame,
        rotation: child.model_rotation,
    })
}

fn animate_model_child(client: &mut Client, child: &AnimationChild, delta: i32) -> bool {
    let is_model = child.kind == ComponentType::TYPE_MODEL;
    let has_animation = child.anim != -1 || child.anim2 != -1;
    let mut updated = animate_sequence(client, child, delta, is_model && has_animation);
    if client.revision().spec().interface_anim_rotates_models && is_model && child.rotation != 0 {
        rotate_model(client, child.id, child.rotation, delta);
        updated = true;
    }
    updated
}

fn animate_sequence(
    client: &mut Client,
    child: &AnimationChild,
    delta: i32,
    enabled: bool,
) -> bool {
    if !enabled {
        return false;
    }
    let active = Renderer::get_if_active(client, child.id);
    let seq_id = if active { child.anim2 } else { child.anim };
    if seq_id == -1 || seq_id as usize >= client.cache.seqs.len() {
        return false;
    }
    let frame_padding = client.revision().spec().interface_anim_frame_padding;
    let (cycle, frame, advanced) = advance_sequence(
        &client.cache,
        seq_id,
        child.cycle + delta,
        child.frame,
        frame_padding,
    );
    if let Some(com) = client.overlay_mut(child.id as usize) {
        com.anim_cycle = cycle;
        com.anim_frame = frame;
    }
    advanced
}

fn advance_sequence(
    cache: &crate::config::Cache,
    seq_id: i32,
    mut cycle: i32,
    mut frame: i32,
    frame_padding: i32,
) -> (i32, i32, bool) {
    let seq = &cache.seqs[seq_id as usize];
    let mut advanced = false;
    while cycle > seq.get_delay(frame) {
        cycle -= seq.get_delay(frame) + frame_padding;
        frame += 1;
        if frame >= seq.num_frames {
            frame -= seq.loops;
            if frame < 0 || frame >= seq.num_frames {
                frame = 0;
            }
        }
        advanced = true;
    }
    (cycle, frame, advanced)
}

fn rotate_model(client: &mut Client, id: i32, rotation: i32, delta: i32) {
    if let Some(com) = client.overlay_mut(id as usize) {
        com.model_xan = com
            .model_xan
            .wrapping_add(delta.wrapping_mul(rotation >> 16))
            & 0x7ff;
        com.model_yan = com
            .model_yan
            .wrapping_add(delta.wrapping_mul(i32::from(rotation as i16)))
            & 0x7ff;
    }
}
