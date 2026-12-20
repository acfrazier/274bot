use crate::config::Cache;
use crate::dash3d::client_player::{recol1d, ClientPlayer};
use crate::io::Packet;
use crate::util::JString;

impl ClientPlayer {
    /// `setAppearance(buf)` from client-ts; reads the appearance block of a
    /// `PLAYER_INFO` entry.
    pub fn set_appearance(&mut self, buf: &mut Packet, cache: &Cache) {
        buf.pos = 0;
        self.gender = buf.g1();
        self.headicons = buf.g1() as u8;
        self.transmog = None;
        self.read_appearance(buf, cache);
        self.read_colours(buf);
        // Java 274 `ClientPlayer.setAppearance` 127-134: the fifth sequence
        // is `walkanim_r`, the sixth `walkanim_l` (the names `routeMove`
        // selects by yaw delta).
        self.read_animations(buf);
        let raw_name = buf.g8();
        self.name = Some(JString::to_screen_name(&JString::to_raw_username(raw_name)));
        self.combat_level = buf.g1();
        self.skill_level = buf.g2();
        self.ready = true;
        self.update_base_id();
    }

    fn read_appearance(&mut self, buf: &mut Packet, cache: &Cache) {
        for part in 0..12 {
            let msb = buf.g1();
            if msb == 0 {
                self.appearance[part] = 0;
                continue;
            }
            self.appearance[part] = ((msb as u16) << 8) + buf.g1() as u16;
            if part == 0 && self.appearance[0] == 0xffff {
                let npc_id = buf.g2();
                if npc_id >= 0 && (npc_id as usize) < cache.npcs.len() {
                    self.transmog = Some(npc_id as usize);
                }
                break;
            }
        }
    }

    fn read_colours(&mut self, buf: &mut Packet) {
        for part in 0..5 {
            let mut colour = buf.g1();
            if colour < 0 || colour as usize >= recol1d()[part].len() {
                colour = 0;
            }
            self.colour[part] = colour as u16;
        }
    }

    fn read_animations(&mut self, buf: &mut Packet) {
        self.readyanim = read_animation(buf);
        self.turnanim = read_animation(buf);
        self.walkanim = read_animation(buf);
        self.walkanim_b = read_animation(buf);
        self.walkanim_r = read_animation(buf);
        self.walkanim_l = read_animation(buf);
        self.runanim = read_animation(buf);
    }

    fn update_base_id(&mut self) {
        self.base_id = 0;
        for part in 0..12 {
            self.base_id <<= 0x4;
            if self.appearance[part] >= 256 {
                self.base_id = self
                    .base_id
                    .wrapping_add(self.appearance[part] as i64 - 256);
            }
        }
        if self.appearance[0] >= 256 {
            self.base_id = self
                .base_id
                .wrapping_add((self.appearance[0] as i64 - 256) >> 4);
        }
        if self.appearance[1] >= 256 {
            self.base_id = self
                .base_id
                .wrapping_add((self.appearance[1] as i64 - 256) >> 8);
        }
        for part in 0..5 {
            self.base_id <<= 0x3;
            self.base_id = self.base_id.wrapping_add(self.colour[part] as i64);
        }
        self.base_id <<= 0x1;
        self.base_id = self.base_id.wrapping_add(self.gender as i64);
    }
}

fn read_animation(buf: &mut Packet) -> i32 {
    let animation = buf.g2();
    if animation == 65535 {
        -1
    } else {
        animation
    }
}
