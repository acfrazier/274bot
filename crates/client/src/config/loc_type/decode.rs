use crate::io::{JagFile, Packet};

use super::{LocMorph, LocType, CENTREPIECE_STRAIGHT};

impl LocType {
    /// Decode location definitions while keeping the morph sidecar internal.
    pub fn unpack(jag: &JagFile) -> Vec<LocType> {
        Self::unpack_locs_with_morphs(jag).0
    }

    /// Decode location definitions and the morph sidecar used by `Cache`.
    pub fn unpack_locs_with_morphs(jag: &JagFile) -> (Vec<LocType>, Vec<(usize, LocMorph)>) {
        let Some(data) = jag.read("loc.dat") else {
            return (Vec::new(), Vec::new());
        };
        let Some(idx_data) = jag.read("loc.idx") else {
            return (Vec::new(), Vec::new());
        };
        let mut dat = Packet::new(data);
        let mut idx = Packet::new(idx_data);
        let num = idx.g2();
        let mut list = Vec::with_capacity(num as usize);
        let mut loc_morphs = Vec::new();
        let mut offset = 2usize;
        for id in 0..num {
            let size = idx.g2();
            dat.pos = offset;
            let mut loc = LocType {
                id,
                ..LocType::default()
            };
            let morph = loc.decode(&mut dat);
            list.push(loc);
            if let Some(morph) = morph {
                loc_morphs.push((id as usize, morph));
            }
            offset += size as usize;
        }
        (list, loc_morphs)
    }

    fn decode(&mut self, dat: &mut Packet) -> Option<LocMorph> {
        let mut active = -1;
        let mut morph = None;
        loop {
            let code = dat.g1();
            if code == 0 {
                break;
            }
            self.decode_opcode(code, dat, &mut active, &mut morph);
        }
        self.finish_decode(active);
        morph
    }

    fn decode_opcode(
        &mut self,
        code: i32,
        dat: &mut Packet,
        active: &mut i32,
        morph: &mut Option<LocMorph>,
    ) {
        let handled = match code {
            1..=15 => self.decode_basic_opcode(code, dat),
            17..=24 => self.decode_flag_opcode(code, dat, active),
            28..=39 => self.decode_appearance_opcode(code, dat),
            40 => {
                super::super::decode_helpers::read_recolours_into(
                    dat,
                    &mut self.recol_s,
                    &mut self.recol_d,
                );
                true
            }
            60..=67 => self.decode_scale_opcode(code, dat),
            68..=72 => self.decode_offset_opcode(code, dat),
            73..=77 => self.decode_extra_opcode(code, dat, morph),
            _ => false,
        };
        if !handled {
            eprintln!("Error unrecognised loc config code: {code}");
        }
    }

    fn decode_basic_opcode(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            1 => self.decode_shaped_models(dat),
            2 => self.name = dat.gjstr(),
            3 => self.desc = dat.gjstr(),
            5 => self.decode_models(dat),
            14 => self.width = dat.g1(),
            15 => self.length = dat.g1(),
            _ => return false,
        }
        true
    }

    fn decode_flag_opcode(&mut self, code: i32, dat: &mut Packet, active: &mut i32) -> bool {
        match code {
            17 => self.blockwalk = false,
            18 => self.blockrange = false,
            19 => self.decode_active(dat, active),
            21 => self.hillskew = true,
            22 => self.sharelight = true,
            23 => self.occlude = true,
            24 => self.decode_anim(dat),
            _ => return false,
        }
        true
    }

    fn decode_appearance_opcode(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            28 => self.wallwidth = dat.g1(),
            29 => self.ambient = dat.g1b(),
            39 => self.contrast = dat.g1b(),
            30..=38 => self.decode_op(code, dat),
            _ => return false,
        }
        true
    }

    fn decode_scale_opcode(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            60 => self.mapfunction = dat.g2(),
            62 => self.mirror = true,
            64 => self.shadow = false,
            65 => self.resizex = dat.g2(),
            66 => self.resizey = dat.g2(),
            67 => self.resizez = dat.g2(),
            _ => return false,
        }
        true
    }

    fn decode_offset_opcode(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            68 => self.mapscene = dat.g2(),
            69 => self.forceapproach = dat.g1(),
            70 => self.offsetx = dat.g2b(),
            71 => self.offsety = dat.g2b(),
            72 => self.offsetz = dat.g2b(),
            _ => return false,
        }
        true
    }

    fn decode_extra_opcode(
        &mut self,
        code: i32,
        dat: &mut Packet,
        morph: &mut Option<LocMorph>,
    ) -> bool {
        match code {
            73 => self.forcedecor = true,
            74 => self.breakroutefinding = true,
            75 => self.raiseobject = dat.g1(),
            77 => *morph = Some(decode_morph(dat)),
            _ => return false,
        }
        true
    }

    fn decode_shaped_models(&mut self, dat: &mut Packet) {
        let count = dat.g1();
        let mut model = Vec::with_capacity(count as usize);
        let mut shape = Vec::with_capacity(count as usize);
        for _ in 0..count {
            model.push(dat.g2());
            shape.push(dat.g1());
        }
        self.model = Some(model);
        self.shape = Some(shape);
    }

    fn decode_models(&mut self, dat: &mut Packet) {
        let count = dat.g1();
        let mut model = Vec::with_capacity(count as usize);
        for _ in 0..count {
            model.push(dat.g2());
        }
        self.model = Some(model);
        self.shape = None;
    }

    fn decode_active(&mut self, dat: &mut Packet, active: &mut i32) {
        *active = dat.g1();
        if *active == 1 {
            self.active = true;
        }
    }

    fn decode_anim(&mut self, dat: &mut Packet) {
        self.anim = dat.g2();
        if self.anim == 65535 {
            self.anim = -1;
        }
    }

    fn decode_op(&mut self, code: i32, dat: &mut Packet) {
        let index = (code - 30) as usize;
        if self.op.len() <= index {
            self.op.resize(index + 1, None);
        }
        let s = dat.gjstr();
        self.op[index] = if s.eq_ignore_ascii_case("hidden") {
            None
        } else {
            Some(s)
        };
    }

    fn finish_decode(&mut self, active: i32) {
        if active == -1 {
            self.active = false;
            let straight = self
                .shape
                .as_ref()
                .is_some_and(|s| s.first() == Some(&CENTREPIECE_STRAIGHT));
            if self.model.is_some() && (self.shape.is_none() || straight) {
                self.active = true;
            }
            if !self.op.is_empty() {
                self.active = true;
            }
        }

        if self.breakroutefinding {
            self.blockwalk = false;
            self.blockrange = false;
        }

        if self.raiseobject == -1 {
            self.raiseobject = if self.blockwalk { 1 } else { 0 };
        }
    }
}

fn decode_morph(dat: &mut Packet) -> LocMorph {
    let varbit = dat.g2();
    let count = dat.g1() as usize;
    let mut targets = Vec::with_capacity(count + 1);
    for _ in 0..=count {
        let target = dat.g2();
        targets.push(if target == 65535 { -1 } else { target });
    }
    LocMorph {
        varbit: if varbit == 65535 { -1 } else { varbit },
        varp: -1,
        targets,
    }
}
