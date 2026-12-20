use crate::io::{JagFile, Packet};

use super::ObjType;

impl ObjType {
    /// Eager form of the TS `init` + `list(id)`: `obj.idx` offsets the
    /// entries concatenated in `obj.dat` (both files lead with a g2 count,
    /// so entry `id` starts at `2 + sum(idx[0..id])`). The TS `list` also
    /// runs `genCert` for noted objects once the full table exists.
    pub fn unpack(jag: &JagFile) -> Vec<ObjType> {
        let Some(data) = jag.read("obj.dat") else {
            return Vec::new();
        };
        let Some(idx_data) = jag.read("obj.idx") else {
            return Vec::new();
        };
        let mut dat = Packet::new(data);
        let mut idx = Packet::new(idx_data);
        let num = idx.g2();
        let mut list = Vec::with_capacity(num as usize);
        let mut offset = 2usize;
        for id in 0..num {
            let size = idx.g2();
            dat.pos = offset;
            let mut obj = ObjType {
                id,
                ..ObjType::default()
            };
            obj.decode(&mut dat);
            list.push(obj);
            offset += size as usize;
        }
        // id order: a noted template (itself noted) copies pre-genCert state,
        // where the TS lazy `list` would resolve it first
        for i in 0..list.len() {
            if list[i].certtemplate == -1 {
                continue;
            }
            let (template, link) = {
                let ct = list[i].certtemplate as usize;
                let cl = list[i].certlink as usize;
                (list[ct].clone(), list[cl].clone())
            };
            list[i].gen_cert(&template, &link);
        }
        list
    }

    pub(super) fn decode(&mut self, dat: &mut Packet) {
        loop {
            let code = dat.g1();
            if code == 0 {
                break;
            }
            self.decode_opcode(code, dat);
        }
    }

    fn decode_opcode(&mut self, code: i32, dat: &mut Packet) {
        let handled = match code {
            1..=8 => self.decode_basic_code(code, dat),
            10..=26 => self.decode_flags_and_wear_code(code, dat),
            30..=39 => self.decode_actions_and_recol_code(code, dat),
            40 => {
                super::super::decode_helpers::read_recolours_into(
                    dat,
                    &mut self.recol_s,
                    &mut self.recol_d,
                );
                true
            }
            78..=93 => self.decode_wear_head_code(code, dat),
            95..=109 => self.decode_cert_and_count_code(code, dat),
            110..=115 => self.decode_render_attr_code(code, dat),
            _ => false,
        };
        if !handled {
            eprintln!("Error unrecognised obj config code: {code}");
        }
    }

    fn decode_basic_code(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            1 => self.model = dat.g2(),
            2 => self.name = dat.gjstr(),
            3 => self.desc = dat.gjstr(),
            4 => self.zoom2d = dat.g2(),
            5 => self.xan2d = dat.g2(),
            6 => self.yan2d = dat.g2(),
            7 => self.xof2d = dat.g2b(),
            8 => self.yof2d = dat.g2b(),
            _ => return false,
        }
        true
    }

    fn decode_flags_and_wear_code(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            // 10 skips an unknown two-byte field
            10 => dat.pos += 2,
            11 => self.stackable = true,
            12 => self.cost = dat.g4(),
            16 => self.members = true,
            23 => {
                self.manwear = dat.g2();
                self.manwear_offset = dat.g1b();
            }
            24 => self.manwear2 = dat.g2(),
            25 => {
                self.womanwear = dat.g2();
                self.womanwear_offset = dat.g1b();
            }
            26 => self.womanwear2 = dat.g2(),
            _ => return false,
        }
        true
    }

    fn decode_actions_and_recol_code(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            30..=34 => self.decode_ground_op((code - 30) as usize, dat),
            35..=39 => self.iop[(code - 35) as usize] = Some(dat.gjstr()),
            _ => return false,
        }
        true
    }

    fn decode_ground_op(&mut self, index: usize, dat: &mut Packet) {
        let s = dat.gjstr();
        self.op[index] = if s.eq_ignore_ascii_case("hidden") {
            None
        } else {
            Some(s)
        };
    }

    fn decode_wear_head_code(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            78 => self.manwear3 = dat.g2(),
            79 => self.womanwear3 = dat.g2(),
            90 => self.manhead = dat.g2(),
            91 => self.womanhead = dat.g2(),
            92 => self.manhead2 = dat.g2(),
            93 => self.womanhead2 = dat.g2(),
            _ => return false,
        }
        true
    }

    fn decode_cert_and_count_code(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            95 => self.zan2d = dat.g2(),
            97 => self.certlink = dat.g2(),
            98 => self.certtemplate = dat.g2(),
            100..=109 => {
                // both arrays are allocated together in the TS
                let countobj = self.countobj.get_or_insert_with(|| vec![0; 10]);
                let countco = self.countco.get_or_insert_with(|| vec![0; 10]);
                countobj[(code - 100) as usize] = dat.g2() as u16;
                countco[(code - 100) as usize] = dat.g2() as u16;
            }
            _ => return false,
        }
        true
    }

    fn decode_render_attr_code(&mut self, code: i32, dat: &mut Packet) -> bool {
        match code {
            110 => self.resizex = dat.g2(),
            111 => self.resizey = dat.g2(),
            112 => self.resizez = dat.g2(),
            113 => self.ambient = dat.g1b(),
            114 => self.contrast = dat.g1b() * 5,
            115 => self.team = dat.g1(),
            _ => return false,
        }
        true
    }

    fn gen_cert(&mut self, template: &ObjType, link: &ObjType) {
        self.model = template.model;
        self.zoom2d = template.zoom2d;
        self.xan2d = template.xan2d;
        self.yan2d = template.yan2d;
        self.zan2d = template.zan2d;
        self.xof2d = template.xof2d;
        self.yof2d = template.yof2d;
        self.recol_s.clone_from(&template.recol_s);
        self.recol_d.clone_from(&template.recol_d);

        self.name.clone_from(&link.name);
        self.members = link.members;
        self.cost = link.cost;

        let article = match link.name.chars().next() {
            Some('a' | 'e' | 'i' | 'o' | 'u') => "an",
            _ => "a",
        };
        self.desc = format!("Swap this note at any bank for {article} {}.", link.name);

        self.stackable = true;
    }
}
