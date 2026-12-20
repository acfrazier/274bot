//! R289 world operations, staged against the exact outer frame. Primary:
//! pinned client.java method149, full-follows2755 and rebuild2999.
use super::*;

mod zone_289_ops;

pub(super) struct ZoneFrame {
    origin: Option<(i32, i32)>,
    clear: bool,
    operations: Vec<ZoneOperation>,
}

enum ZoneOperation {
    Merge {
        x: i32,
        z: i32,
        shape: i32,
        angle: i32,
        id: i32,
        t1: i32,
        t2: i32,
        pid: i32,
        east: i32,
        south: i32,
        west: i32,
        north: i32,
    },
    LocAnim {
        x: i32,
        z: i32,
        shape: i32,
        angle: i32,
        seq: i32,
    },
    Projectile {
        x: i32,
        z: i32,
        x2: i32,
        z2: i32,
        target: i32,
        id: i32,
        h1: i32,
        h2: i32,
        t1: i32,
        t2: i32,
        angle: i32,
        startpos: i32,
    },
    MapAnim {
        x: i32,
        z: i32,
        id: i32,
        height: i32,
        time: i32,
    },
    LocChange {
        x: i32,
        z: i32,
        id: i32,
        shape: i32,
        angle: i32,
    },
    ObjectAdd {
        x: i32,
        z: i32,
        id: i32,
        count: i32,
        receiver: Option<i32>,
    },
    ObjectDelete {
        x: i32,
        z: i32,
        id: i32,
    },
    ObjectCount {
        x: i32,
        z: i32,
        id: i32,
        old: i32,
        count: i32,
    },
    AreaSound {
        x: i32,
        z: i32,
        id: i32,
        radius: i32,
        loops: i32,
    },
}

impl ZoneFrame {
    pub(super) fn decode(client: &Client, id: i32, p: &mut Packet) -> Self {
        assert!((0..4).contains(&client.minusedlevel), "invalid zone plane");
        let enclosed = id == ServerProt289::UPDATE_ZONE_PARTIAL_ENCLOSED;
        let follows = matches!(id, 144 | 155);
        let origin = (enclosed || follows).then(|| (p.g1(), p.g1()));
        let (x, z) = origin.unwrap_or((client.zone_update_x, client.zone_update_z));
        let mut operations = Vec::new();
        if enclosed {
            while p.available() > 0 {
                let inner = p.g1();
                operations.push(ZoneOperation::decode(inner, x, z, p));
            }
        } else if !follows {
            operations.push(ZoneOperation::decode(id, x, z, p));
        }
        for operation in &operations {
            operation.validate(client);
        }
        Self {
            origin,
            clear: id == 144,
            operations,
        }
    }

    pub(super) fn apply(self, c: &mut Client) -> R289Publication {
        let mut publication = R289Publication::default();
        if let Some((x, z)) = self.origin {
            apply_origin(c, &mut publication, x, z, self.clear);
        }
        for op in self.operations {
            op.apply(c, &mut publication);
        }
        publication
    }
}

fn apply_origin(c: &mut Client, publication: &mut R289Publication, x: i32, z: i32, clear: bool) {
    c.zone_update_x = x;
    c.zone_update_z = z;
    publication.scene = true;
    if !clear {
        return;
    }
    c.record_zone_replay_reset(x, z);
    clear_ground_objects(c, x, z);
    clear_location_times(c, x, z);
}

fn clear_ground_objects(c: &mut Client, x: i32, z: i32) {
    for tx in x..x + 8 {
        for tz in z..z + 8 {
            if tile(tx, tz) && c.ground_obj.take(c.minusedlevel, tx, tz).is_some() {
                c.show_object(tx, tz);
            }
        }
    }
}

fn clear_location_times(c: &mut Client, x: i32, z: i32) {
    let mut node = c.loc_changes.head();
    while let Some(loc) = node {
        if loc.level == c.minusedlevel && (x..x + 8).contains(&loc.x) && (z..z + 8).contains(&loc.z)
        {
            loc.end_time = 0;
        }
        node = c.loc_changes.next_node();
    }
}

fn tile(x: i32, z: i32) -> bool {
    (0..BuildArea::SIZE).contains(&x) && (0..BuildArea::SIZE).contains(&z)
}

fn shape_angle(p: &mut Packet) -> (i32, i32) {
    let info = p.g1();
    let shape = info >> 2;
    assert!(
        (shape as usize) < LOC_SHAPE_TO_LAYER.len(),
        "invalid zone loc shape"
    );
    (shape, info & 3)
}
