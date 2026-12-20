//! Section G. Public primary client.java anchors are recorded per operation.
use super::{get_av_h, Client, Packet, R289Publication};

pub(super) enum MiscOperation {
    Camera(CameraParams),
    Shake {
        axis: usize,
        jitter: i32,
        amplitude: i32,
        frequency: i32,
    },
    CameraReset,
    Minimap(i32),
    MapFlagClear,
    Multiway(i32),
    Reboot(i32),
    Song(i32),
    Jingle {
        id: i32,
        delay: i32,
    },
    Synth {
        id: i32,
        loops: i32,
        delay: Option<i32>,
    },
    Hint {
        kind: i32,
        first: i32,
        second: i32,
        height: i32,
    },
}

impl MiscOperation {
    pub(super) fn decode(c: &Client, id: i32, p: &mut Packet) -> Option<Self> {
        decode_simple(id, p).or_else(|| decode_complex(c, id, p))
    }
}

fn decode_simple(id: i32, p: &mut Packet) -> Option<MiscOperation> {
    match id {
        136 => Some(MiscOperation::Minimap(p.g1())),
        164 => Some(MiscOperation::MapFlagClear),
        247 => Some(MiscOperation::Multiway(p.g1())),
        204 => Some(MiscOperation::Reboot(p.g2() * 30)),
        187 => decode_song(p),
        29 => Some(MiscOperation::Jingle {
            id: p.g2(),
            delay: p.g2(),
        }),
        _ => None,
    }
}

fn decode_complex(c: &Client, id: i32, p: &mut Packet) -> Option<MiscOperation> {
    match id {
        177 => decode_synth(c, p),
        73 | 82 => decode_camera(c, id, p),
        208 => decode_shake(c, p),
        133 => decode_camera_reset(c),
        115 => decode_hint(c, p),
        _ => None,
    }
}

impl MiscOperation {
    pub(super) fn apply(self, c: &mut Client) -> R289Publication {
        let mut publication = R289Publication::default();
        match self {
            Self::Minimap(state) => c.minimap_state = state,
            Self::MapFlagClear => {
                c.minimap_flag_x = 0;
                c.try_move_path.clear();
                publication.map_flag = true;
            }
            Self::Multiway(value) => {
                c.in_multizone = value;
                publication.world = true;
            }
            Self::Reboot(timer) => c.reboot_timer = timer,
            _ => apply_complex(self, c, &mut publication),
        }
        publication
    }
}

fn apply_complex(op: MiscOperation, c: &mut Client, publication: &mut R289Publication) {
    match op {
        MiscOperation::Song(id) => apply_song(c, id),
        MiscOperation::Jingle { id, delay } => apply_jingle(c, id, delay),
        MiscOperation::Synth { id, loops, delay } => apply_synth(c, id, loops, delay),
        MiscOperation::Camera(params) => {
            apply_camera(c, params);
            publication.camera = true;
        }
        MiscOperation::Shake {
            axis,
            jitter,
            amplitude,
            frequency,
        } => {
            apply_shake(c, axis, jitter, amplitude, frequency);
            publication.camera = true;
        }
        MiscOperation::CameraReset => {
            c.cinema_cam = false;
            c.cam_shake[..5].fill(false);
            publication.camera = true;
        }
        MiscOperation::Hint {
            kind,
            first,
            second,
            height,
        } => apply_hint(c, kind, first, second, height),
        _ => {}
    }
}

fn decode_song(p: &mut Packet) -> Option<MiscOperation> {
    let song = p.g2();
    Some(MiscOperation::Song(if song == 65535 { -1 } else { song }))
}

fn decode_synth(c: &Client, p: &mut Packet) -> Option<MiscOperation> {
    let (id, loops, delay) = (p.g2(), p.g1(), p.g2());
    let delay = if c.wave_enabled && !c.config.lowmem && c.wave_count < 50 {
        let slot = usize::try_from(c.wave_count).expect("negative sound count");
        assert!(
            slot < c.wave_ids.len() && slot < c.wave_loops.len() && slot < c.wave_delay.len(),
            "sound queue index"
        );
        let base = c.jagfx.delays.get(id as usize).expect("sound config index");
        Some(delay.checked_add(*base).expect("sound delay overflow"))
    } else {
        None
    };
    Some(MiscOperation::Synth { id, loops, delay })
}

fn decode_camera(c: &Client, id: i32, p: &mut Packet) -> Option<MiscOperation> {
    let (x, z, height, rate, rate2) = (p.g1(), p.g1(), p.g2(), p.g1(), p.g1());
    assert!((0..4).contains(&c.minusedlevel), "camera plane");
    let y = get_av_h(
        &c.groundh,
        &c.mapl,
        x * 128 + 64,
        z * 128 + 64,
        c.minusedlevel,
    ) - height;
    Some(MiscOperation::Camera(CameraParams {
        look: id == 82,
        x,
        z,
        height,
        rate,
        rate2,
        y,
    }))
}

pub(super) struct CameraParams {
    look: bool,
    x: i32,
    z: i32,
    height: i32,
    rate: i32,
    rate2: i32,
    y: i32,
}

fn decode_shake(c: &Client, p: &mut Packet) -> Option<MiscOperation> {
    let (axis, jitter, amplitude, frequency) = (p.g1() as usize, p.g1(), p.g1(), p.g1());
    assert!(
        axis < 5
            && axis < c.cam_shake.len()
            && axis < c.cam_shake_axis.len()
            && axis < c.cam_shake_ran.len()
            && axis < c.cam_shake_amp.len()
            && axis < c.cam_shake_cycle.len(),
        "camera shake axis"
    );
    Some(MiscOperation::Shake {
        axis,
        jitter,
        amplitude,
        frequency,
    })
}

fn decode_camera_reset(c: &Client) -> Option<MiscOperation> {
    assert!(c.cam_shake.len() >= 5, "camera reset axes");
    Some(MiscOperation::CameraReset)
}

fn decode_hint(c: &Client, p: &mut Packet) -> Option<MiscOperation> {
    let kind = p.g1();
    let (first, second, height) = match kind {
        1 | 10 => decode_hint_actor(c, kind, p),
        2..=6 => (p.g2(), p.g2(), p.g1()),
        _ => {
            for _ in 0..5 {
                p.g1();
            }
            (0, 0, 0)
        }
    };
    Some(MiscOperation::Hint {
        kind,
        first,
        second,
        height,
    })
}

fn decode_hint_actor(_c: &Client, kind: i32, p: &mut Packet) -> (i32, i32, i32) {
    let slot = p.g2();
    for _ in 0..3 {
        p.g1();
    }
    let capacity = if kind == 1 {
        crate::client::client::MAX_NPC_COUNT
    } else {
        crate::client::client::MAX_PLAYER_COUNT
    };
    assert!((slot as usize) < capacity, "hint actor index");
    (slot, 0, 0)
}

fn apply_song(c: &mut Client, id: i32) {
    if c.next_midi_song != id && c.midi_active && !c.config.lowmem && c.next_music_delay == 0 {
        c.midi_song = id;
        c.midi_fading = true;
        if let Some(od) = &mut c.on_demand {
            od.request(2, id);
        }
    }
    c.next_midi_song = id;
}

fn apply_jingle(c: &mut Client, id: i32, delay: i32) {
    if c.midi_active && !c.config.lowmem {
        c.midi_song = id;
        c.midi_fading = false;
        if let Some(od) = &mut c.on_demand {
            od.request(2, id);
        }
        c.next_music_delay = delay;
    }
}

fn apply_synth(c: &mut Client, id: i32, loops: i32, delay: Option<i32>) {
    if let Some(delay) = delay {
        let slot = c.wave_count as usize;
        c.wave_ids[slot] = id;
        c.wave_loops[slot] = loops;
        c.wave_delay[slot] = delay;
        c.wave_count += 1;
    }
}

fn apply_camera(c: &mut Client, params: CameraParams) {
    c.cinema_cam = true;
    if params.look {
        apply_camera_look(c, &params);
    } else {
        apply_camera_move(c, &params);
    }
}

fn apply_camera_look(c: &mut Client, params: &CameraParams) {
    c.cam_look_at_lx = params.x;
    c.cam_look_at_lz = params.z;
    c.cam_look_at_hei = params.height;
    c.cam_look_at_rate = params.rate;
    c.cam_look_at_rate2 = params.rate2;
    if params.rate2 >= 100 {
        let dx = (params.x * 128 + 64) as f64 - c.cam_x as f64;
        let dz = (params.z * 128 + 64) as f64 - c.cam_z as f64;
        let dy = params.y as f64 - c.cam_y as f64;
        let distance = (dx * dx + dz * dz).sqrt() as i32;
        c.cam_pitch = ((dy.atan2(distance as f64) * 325.949) as i32 & 0x7ff).clamp(128, 383);
        c.cam_yaw = (dx.atan2(dz) * -325.949) as i32 & 0x7ff;
    }
}

fn apply_camera_move(c: &mut Client, params: &CameraParams) {
    c.cam_move_to_lx = params.x;
    c.cam_move_to_lz = params.z;
    c.cam_move_to_hei = params.height;
    c.cam_move_to_rate = params.rate;
    c.cam_move_to_rate2 = params.rate2;
    if params.rate2 >= 100 {
        (c.cam_x, c.cam_y, c.cam_z) = (params.x * 128 + 64, params.y, params.z * 128 + 64);
    }
}

fn apply_shake(c: &mut Client, axis: usize, jitter: i32, amplitude: i32, frequency: i32) {
    c.cam_shake[axis] = true;
    c.cam_shake_axis[axis] = jitter;
    c.cam_shake_ran[axis] = amplitude;
    c.cam_shake_amp[axis] = frequency;
    c.cam_shake_cycle[axis] = 0;
}

fn apply_hint(c: &mut Client, kind: i32, first: i32, second: i32, height: i32) {
    c.hint_type = kind;
    match kind {
        1 => c.hint_npc = first,
        10 => c.hint_player = first,
        2..=6 => {
            let offsets = [(64, 64), (0, 64), (128, 64), (64, 0), (64, 128)];
            (c.hint_offset_x, c.hint_offset_z) = offsets[(kind - 2) as usize];
            c.hint_type = 2;
            c.hint_tile_x = first;
            c.hint_tile_z = second;
            c.hint_height = height;
        }
        _ => {}
    }
}
