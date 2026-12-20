//! Revision-377 location cache records.
//!
//! Java source anchors (relative to the pinned client-java checkout):
//! `src/main/java/jagex2/config/LocType.java:341-379` (defaults),
//! `LocType.java:381-529` (opcodes and decode postpass), and
//! `LocType.java:510-526` (morph sentinel conversion).

use super::{DecodeError377, DecodeErrorKind377, Reader377};

#[derive(Debug, PartialEq)]
pub struct LocType377 {
    /// Cache record number; Java assigns it from the table index.
    pub id: i32,
    /// Java `field1617` and `field1643`.
    pub model: Option<Vec<i32>>,
    pub shape: Option<Vec<i32>>,
    /// Java `field1630`, whose reset value is the literal string `"null"`.
    pub name: String,
    /// Java `field1637` is a nullable raw byte array, not a decoded String.
    pub desc: Option<Vec<u8>>,
    pub recol_s: Option<Vec<u16>>,
    pub recol_d: Option<Vec<u16>>,
    pub width: i32,
    pub length: i32,
    pub blockwalk: bool,
    pub blockrange: bool,
    pub active: bool,
    pub hillskew: bool,
    pub sharelight: bool,
    pub occlude: bool,
    pub anim: i32,
    pub wallwidth: i32,
    pub ambient: i32,
    pub contrast: i32,
    /// Java `field1644`: null until an action opcode allocates its 5 slots.
    pub op: Option<[Option<String>; 5]>,
    pub mapfunction: i32,
    pub mapscene: i32,
    pub mirror: bool,
    pub shadow: bool,
    pub resizex: i32,
    pub resizey: i32,
    pub resizez: i32,
    pub offsetx: i32,
    pub offsety: i32,
    pub offsetz: i32,
    pub forceapproach: i32,
    pub forcedecor: bool,
    pub breakroutefinding: bool,
    pub raiseobject: i32,
    /// Java `field1632`, `field1635`, and `field1659` (opcode 77).
    pub morph_varbit: i32,
    pub morph_varp: i32,
    pub morphs: Option<Vec<i32>>,
}

impl Default for LocType377 {
    fn default() -> Self {
        Self {
            id: -1,
            model: None,
            shape: None,
            name: "null".to_owned(),
            desc: None,
            recol_s: None,
            recol_d: None,
            width: 1,
            length: 1,
            blockwalk: true,
            blockrange: true,
            active: false,
            hillskew: false,
            sharelight: false,
            occlude: false,
            anim: -1,
            wallwidth: 16,
            ambient: 0,
            contrast: 0,
            op: None,
            mapfunction: -1,
            mapscene: -1,
            mirror: false,
            shadow: true,
            resizex: 128,
            resizey: 128,
            resizez: 128,
            offsetx: 0,
            offsety: 0,
            offsetz: 0,
            forceapproach: 0,
            forcedecor: false,
            breakroutefinding: false,
            raiseobject: -1,
            morph_varbit: -1,
            morph_varp: -1,
            morphs: None,
        }
    }
}

impl LocType377 {
    /// Decode one complete `loc.dat` record. The record ordinal supplies its id.
    pub fn decode(reader: &mut Reader377<'_>) -> Result<Self, DecodeError377> {
        Self::decode_with_lowmem(reader, false)
    }

    /// Java LocType.lowMem permits later model opcodes to replace earlier ones.
    /// See LocType.java:408-416 and :423-434.
    pub fn decode_with_lowmem(
        reader: &mut Reader377<'_>,
        low_mem: bool,
    ) -> Result<Self, DecodeError377> {
        let mut decoder = LocDecoder377 {
            loc: Self {
                id: reader.record as i32,
                ..Self::default()
            },
            low_mem,
            active_opcode_seen: false,
        };
        decoder.decode_opcodes(reader)?;
        decoder.apply_postpass();
        reader.finish()?;
        Ok(decoder.loc)
    }
}

struct LocDecoder377 {
    loc: LocType377,
    low_mem: bool,
    active_opcode_seen: bool,
}

impl LocDecoder377 {
    fn decode_opcodes(&mut self, reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        loop {
            let opcode = reader.g1()?;
            if opcode == 0 {
                return Ok(());
            }
            self.decode_opcode(reader, opcode)?;
        }
    }

    fn decode_opcode(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        match opcode {
            1..=5 => self.decode_model_or_text(reader, opcode),
            14..=19 => self.decode_footprint_or_collision(reader, opcode),
            21..=29 | 39 => self.decode_lighting_or_anim(reader, opcode),
            30..=38 => self.decode_action(reader, opcode),
            40 => self.decode_recolors(reader),
            60..=69 => self.decode_map_or_scale(reader, opcode),
            70..=77 => self.decode_offset_or_morph(reader, opcode),
            _ => Err(reader.unknown(opcode)),
        }
    }

    fn decode_model_or_text(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        match opcode {
            1 => self.decode_shaped_models(reader)?,
            2 => self.loc.name = reader.gjstr()?,
            3 => self.loc.desc = Some(reader.gjstrraw()?),
            5 => self.decode_unshaped_models(reader)?,
            _ => return Err(reader.unknown(opcode)),
        }
        Ok(())
    }

    fn decode_shaped_models(&mut self, reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        let count = reader.g1()? as usize;
        if self.loc.model.is_some() && !self.low_mem {
            // Java's non-low-memory decoder retains its first model
            // list and skips later opcode-1 payloads.
            reader.take(count * 3)?;
            return Ok(());
        }
        let mut models = Vec::with_capacity(count);
        let mut shapes = Vec::with_capacity(count);
        for _ in 0..count {
            models.push(reader.g2()?);
            shapes.push(reader.g1()?);
        }
        self.loc.model = Some(models);
        self.loc.shape = Some(shapes);
        Ok(())
    }

    fn decode_unshaped_models(&mut self, reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        let count = reader.g1()? as usize;
        if count == 0 {
            return Ok(());
        }
        if self.loc.model.is_some() && !self.low_mem {
            // See opcode 1: Java skips a later model list when
            // its low-memory override is not active.
            reader.take(count * 2)?;
            return Ok(());
        }
        let mut models = Vec::with_capacity(count);
        for _ in 0..count {
            models.push(reader.g2()?);
        }
        self.loc.model = Some(models);
        self.loc.shape = None;
        Ok(())
    }

    fn decode_footprint_or_collision(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        match opcode {
            14 => self.loc.width = reader.g1()?,
            15 => self.loc.length = reader.g1()?,
            17 => self.loc.blockwalk = false,
            18 => self.loc.blockrange = false,
            19 => {
                self.active_opcode_seen = true;
                if reader.g1()? == 1 {
                    self.loc.active = true;
                }
            }
            _ => return Err(reader.unknown(opcode)),
        }
        Ok(())
    }

    fn decode_lighting_or_anim(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        match opcode {
            21 => self.loc.hillskew = true,
            22 => self.loc.sharelight = true,
            23 => self.loc.occlude = true,
            24 => self.loc.anim = read_sentinel_u16(reader)?,
            28 => self.loc.wallwidth = reader.g1()?,
            29 => self.loc.ambient = reader.g1b()?,
            39 => self.loc.contrast = reader.g1b()?,
            _ => return Err(reader.unknown(opcode)),
        }
        Ok(())
    }

    fn decode_action(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        let value = reader.gjstr()?;
        let index = (opcode - 30) as usize;
        if index >= 5 {
            return Err(reader.error(DecodeErrorKind377::InvalidValue(
                "location action opcode indexes beyond Java's five slots",
            )));
        }
        let actions = self.loc.op.get_or_insert([None, None, None, None, None]);
        actions[index] = if value.eq_ignore_ascii_case("hidden") {
            None
        } else {
            Some(value)
        };
        Ok(())
    }

    fn decode_recolors(&mut self, reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        let count = reader.g1()? as usize;
        let mut recol_s = Vec::with_capacity(count);
        let mut recol_d = Vec::with_capacity(count);
        for _ in 0..count {
            recol_s.push(reader.g2()? as u16);
            recol_d.push(reader.g2()? as u16);
        }
        self.loc.recol_s = Some(recol_s);
        self.loc.recol_d = Some(recol_d);
        Ok(())
    }

    fn decode_map_or_scale(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        match opcode {
            60 => self.loc.mapfunction = reader.g2()?,
            62 => self.loc.mirror = true,
            64 => self.loc.shadow = false,
            65 => self.loc.resizex = reader.g2()?,
            66 => self.loc.resizey = reader.g2()?,
            67 => self.loc.resizez = reader.g2()?,
            68 => self.loc.mapscene = reader.g2()?,
            69 => self.loc.forceapproach = reader.g1()?,
            _ => return Err(reader.unknown(opcode)),
        }
        Ok(())
    }

    fn decode_offset_or_morph(
        &mut self,
        reader: &mut Reader377<'_>,
        opcode: i32,
    ) -> Result<(), DecodeError377> {
        match opcode {
            70 => self.loc.offsetx = reader.g2b()?,
            71 => self.loc.offsety = reader.g2b()?,
            72 => self.loc.offsetz = reader.g2b()?,
            73 => self.loc.forcedecor = true,
            74 => self.loc.breakroutefinding = true,
            75 => self.loc.raiseobject = reader.g1()?,
            77 => self.decode_morphs(reader)?,
            _ => return Err(reader.unknown(opcode)),
        }
        Ok(())
    }

    fn decode_morphs(&mut self, reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        self.loc.morph_varbit = read_sentinel_u16(reader)?;
        self.loc.morph_varp = read_sentinel_u16(reader)?;
        let count = reader.g1()? as usize + 1;
        let mut morphs = Vec::with_capacity(count);
        for _ in 0..count {
            morphs.push(read_sentinel_u16(reader)?);
        }
        self.loc.morphs = Some(morphs);
        Ok(())
    }

    fn apply_postpass(&mut self) {
        // Java method568's terminator postpass (LocType.java:387-403, 529).
        if !self.active_opcode_seen {
            self.loc.active = false;
            let is_centrepiece_straight =
                self.loc.shape.as_ref().and_then(|shapes| shapes.first()) == Some(&10);
            if self.loc.model.is_some() && (self.loc.shape.is_none() || is_centrepiece_straight) {
                self.loc.active = true;
            }
            if self.loc.op.is_some() {
                self.loc.active = true;
            }
        }
        if self.loc.breakroutefinding {
            self.loc.blockwalk = false;
            self.loc.blockrange = false;
        }
        if self.loc.raiseobject == -1 {
            self.loc.raiseobject = i32::from(self.loc.blockwalk);
        }
    }
}
fn read_sentinel_u16(reader: &mut Reader377<'_>) -> Result<i32, DecodeError377> {
    let value = reader.g2()?;
    Ok(if value == 65_535 { -1 } else { value })
}
