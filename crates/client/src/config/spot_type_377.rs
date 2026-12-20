//! Client-Java 377 `config/SpotAnimType.java`: defaults 11-48,
//! ID assignment 60-65, opcodes and sequence link 70-100.

use super::{DecodeError377, DecodeErrorKind377, Reader377};

#[derive(Debug, PartialEq, Eq)]
pub struct SpotType377 {
    pub index: usize,
    pub model: i32,
    pub anim: i32,
    /// Index into Cache377.seqs instead of a Java object reference.
    pub seq: Option<usize>,
    pub recol_s: [i32; 6],
    pub recol_d: [i32; 6],
    pub resizeh: i32,
    pub resizev: i32,
    pub orientation: i32,
    pub ambient: i32,
    pub contrast: i32,
}

impl Default for SpotType377 {
    fn default() -> Self {
        Self {
            index: 0,
            model: 0,
            anim: -1,
            seq: None,
            recol_s: [0; 6],
            recol_d: [0; 6],
            resizeh: 128,
            resizev: 128,
            orientation: 0,
            ambient: 0,
            contrast: 0,
        }
    }
}

impl SpotType377 {
    pub fn decode(dat: &mut Reader377<'_>) -> Result<Self, DecodeError377> {
        let mut spot = Self {
            index: dat.record,
            ..Self::default()
        };
        loop {
            let code = dat.g1()?;
            if code == 0 {
                return Ok(spot);
            }
            spot.decode_opcode(code, dat)?;
        }
    }

    fn decode_opcode(&mut self, code: i32, dat: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        match code {
            1 => self.model = dat.g2()?,
            2 => self.anim = dat.g2()?,
            4 => self.resizeh = dat.g2()?,
            5 => self.resizev = dat.g2()?,
            6 => self.orientation = dat.g2()?,
            7 => self.ambient = dat.g1()?,
            8 => self.contrast = dat.g1()?,
            40..=59 => self.decode_recol(code, dat)?,
            _ => return Err(dat.unknown(code)),
        }
        Ok(())
    }

    fn decode_recol(&mut self, code: i32, dat: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        let (slots, index) = if code < 50 {
            (&mut self.recol_s, (code - 40) as usize)
        } else {
            (&mut self.recol_d, (code - 50) as usize)
        };
        let slot = slots
            .get_mut(index)
            .ok_or_else(|| dat.error(DecodeErrorKind377::InvalidValue("spotanim recolour slot")))?;
        *slot = dat.g2()?;
        Ok(())
    }
}
