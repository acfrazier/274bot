//! Revision-377 NPC cache records.
//!
//! Java source anchors (relative to the pinned client-java checkout):
//! `src/main/java/jagex2/config/NpcType.java:13-74` (field defaults),
//! `NpcType.java:124-220` (opcodes and morph sentinels), and
//! `NpcType.java:265-286` (morph availability uses the decoded array).

use super::{DecodeError377, DecodeErrorKind377, Reader377};

#[derive(Debug, PartialEq)]
pub struct NpcType377 {
    /// Cache record number; Java stores the requested id in `field1431`.
    pub id: i32,
    pub name: String,
    /// Java `field1463` is nullable raw `gjstrraw()` data.
    pub desc: Option<Vec<u8>>,
    /// Java `field1445` is a signed byte.
    pub size: i32,
    pub model: Option<Vec<i32>>,
    pub head: Option<Vec<i32>>,
    pub readyanim: i32,
    pub walkanim: i32,
    pub walkanim_b: i32,
    pub walkanim_r: i32,
    pub walkanim_l: i32,
    pub recol_s: Option<Vec<u16>>,
    pub recol_d: Option<Vec<u16>>,
    /// Java `field1449`: null until an opcode allocates its five action slots.
    pub op: Option<[Option<String>; 5]>,
    pub minimap: bool,
    pub vislevel: i32,
    pub resizeh: i32,
    pub resizev: i32,
    pub alwaysontop: bool,
    pub ambient: i32,
    pub contrast: i32,
    pub headicon: i32,
    pub turnspeed: i32,
    /// Java `field1451`, `field1430`, `field1440` (opcodes 90, 91, 92).
    pub field_1451: i32,
    pub field_1430: i32,
    pub field_1440: i32,
    /// Java `field1434`, false only after opcode 107.
    pub field_1434: bool,
    /// Java `field1457`, `field1462`, and `field1425` (opcode 106).
    pub morph_varbit: i32,
    pub morph_varp: i32,
    pub morphs: Option<Vec<i32>>,
}

impl Default for NpcType377 {
    fn default() -> Self {
        Self {
            id: -1,
            name: "null".to_owned(),
            desc: None,
            size: 1,
            model: None,
            head: None,
            readyanim: -1,
            walkanim: -1,
            walkanim_b: -1,
            walkanim_r: -1,
            walkanim_l: -1,
            recol_s: None,
            recol_d: None,
            op: None,
            minimap: true,
            vislevel: -1,
            resizeh: 128,
            resizev: 128,
            alwaysontop: false,
            ambient: 0,
            contrast: 0,
            headicon: -1,
            turnspeed: 32,
            field_1451: -1,
            field_1430: -1,
            field_1440: -1,
            field_1434: true,
            morph_varbit: -1,
            morph_varp: -1,
            morphs: None,
        }
    }
}

impl NpcType377 {
    /// Decode one complete `npc.dat` record. The record ordinal supplies its id.
    pub fn decode(reader: &mut Reader377<'_>) -> Result<Self, DecodeError377> {
        let mut npc = Self {
            id: reader.record as i32,
            ..Self::default()
        };

        loop {
            let opcode = reader.g1()?;
            if opcode == 0 {
                break;
            }
            npc.decode_opcode(opcode, reader)?;
        }

        reader.finish()?;
        Ok(npc)
    }

    fn decode_opcode(
        &mut self,
        opcode: i32,
        reader: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        match opcode {
            1 => self.model = Some(read_model_ids(reader)?),
            2 => self.name = reader.gjstr()?,
            3 => self.desc = Some(reader.gjstrraw()?),
            12 => self.size = reader.g1b()?,
            13 => self.readyanim = reader.g2()?,
            14 => self.walkanim = reader.g2()?,
            17 => {
                self.walkanim = reader.g2()?;
                self.walkanim_b = reader.g2()?;
                self.walkanim_r = reader.g2()?;
                self.walkanim_l = reader.g2()?;
            }
            _ => self.decode_media_opcode(opcode, reader)?,
        }
        Ok(())
    }

    fn decode_media_opcode(
        &mut self,
        opcode: i32,
        reader: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        match opcode {
            30..=39 => self.decode_action(opcode, reader)?,
            40 => {
                let (recol_s, recol_d) = decode_recol_pairs(reader)?;
                self.recol_s = Some(recol_s);
                self.recol_d = Some(recol_d);
            }
            60 => self.head = Some(read_model_ids(reader)?),
            90 => self.field_1451 = reader.g2()?,
            91 => self.field_1430 = reader.g2()?,
            92 => self.field_1440 = reader.g2()?,
            93 => self.minimap = false,
            _ => self.decode_appearance_opcode(opcode, reader)?,
        }
        Ok(())
    }

    fn decode_appearance_opcode(
        &mut self,
        opcode: i32,
        reader: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        match opcode {
            95 => self.vislevel = reader.g2()?,
            97 => self.resizeh = reader.g2()?,
            98 => self.resizev = reader.g2()?,
            99 => self.alwaysontop = true,
            100 => self.ambient = reader.g1b()?,
            101 => self.contrast = reader.g1b()? * 5,
            _ => self.decode_extra_opcode(opcode, reader)?,
        }
        Ok(())
    }

    fn decode_extra_opcode(
        &mut self,
        opcode: i32,
        reader: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        match opcode {
            102 => self.headicon = reader.g2()?,
            103 => self.turnspeed = reader.g2()?,
            106 => self.decode_morphs(reader)?,
            107 => self.field_1434 = false,
            _ => return Err(reader.unknown(opcode)),
        }
        Ok(())
    }

    fn decode_action(
        &mut self,
        opcode: i32,
        reader: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        let value = reader.gjstr()?;
        let index = (opcode - 30) as usize;
        let Some(indexed_action) = (index < 5).then_some(index) else {
            return Err(reader.error(DecodeErrorKind377::InvalidValue(
                "NPC action opcode indexes beyond Java's five slots",
            )));
        };
        let actions = self.op.get_or_insert_with(empty_action_slots);
        actions[indexed_action] = if value.eq_ignore_ascii_case("hidden") {
            None
        } else {
            Some(value)
        };
        Ok(())
    }

    fn decode_morphs(&mut self, reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        self.morph_varbit = reader.g2()?;
        if self.morph_varbit == 65_535 {
            self.morph_varbit = -1;
        }
        self.morph_varp = reader.g2()?;
        if self.morph_varp == 65_535 {
            self.morph_varp = -1;
        }
        let count = reader.g1()? as usize + 1;
        let mut morphs = Vec::with_capacity(count);
        for _ in 0..count {
            let morph = reader.g2()?;
            morphs.push(if morph == 65_535 { -1 } else { morph });
        }
        self.morphs = Some(morphs);
        Ok(())
    }
}

fn read_model_ids(reader: &mut Reader377<'_>) -> Result<Vec<i32>, DecodeError377> {
    let count = reader.g1()? as usize;
    let mut models = Vec::with_capacity(count);
    for _ in 0..count {
        models.push(reader.g2()?);
    }
    Ok(models)
}

pub(super) fn decode_recol_pairs(
    reader: &mut Reader377<'_>,
) -> Result<(Vec<u16>, Vec<u16>), DecodeError377> {
    let count = reader.g1()? as usize;
    let mut recol_s = Vec::with_capacity(count);
    let mut recol_d = Vec::with_capacity(count);
    for _ in 0..count {
        recol_s.push(reader.g2()? as u16);
        recol_d.push(reader.g2()? as u16);
    }
    Ok((recol_s, recol_d))
}

fn empty_action_slots() -> [Option<String>; 5] {
    [None, None, None, None, None]
}
