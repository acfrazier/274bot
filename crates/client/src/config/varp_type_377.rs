//! Client-Java 377 `config/VarpType.java`: defaults 9-49, opcodes 80-118.
//! Opcode 3 appends the ID for each occurrence (90-92), not once per record.

use super::{DecodeError377, Reader377};

#[derive(Debug, PartialEq, Eq)]
pub struct VarpType377 {
    pub code1: i32,
    pub code2: i32,
    pub tracked: bool,
    pub code4: bool,
    pub clientcode: i32,
    pub code6: bool,
    pub code7: i32,
    pub scope: i32,
    pub transmit: bool,
    pub code12: i32,
    pub code14: bool,
    pub debugname: Option<String>,
}

impl Default for VarpType377 {
    fn default() -> Self {
        Self {
            code1: 0,
            code2: 0,
            tracked: false,
            code4: true,
            clientcode: 0,
            code6: false,
            code7: 0,
            scope: 0,
            transmit: false,
            code12: -1,
            code14: true,
            debugname: None,
        }
    }
}

impl VarpType377 {
    pub fn decode(
        dat: &mut Reader377<'_>,
        tracked_ids: &mut Vec<usize>,
    ) -> Result<Self, DecodeError377> {
        let mut varp = Self::default();
        loop {
            let code = dat.g1()?;
            if code == 0 {
                return Ok(varp);
            }
            varp.decode_opcode(code, dat, tracked_ids)?;
        }
    }

    fn decode_opcode(
        &mut self,
        code: i32,
        dat: &mut Reader377<'_>,
        tracked_ids: &mut Vec<usize>,
    ) -> Result<(), DecodeError377> {
        match code {
            1 => self.code1 = dat.g1()?,
            2 => self.code2 = dat.g1()?,
            3 => {
                self.tracked = true;
                tracked_ids.push(dat.record);
            }
            4 => self.code4 = false,
            5 => self.clientcode = dat.g2()?,
            6 => self.code6 = true,
            7 => self.code7 = dat.g4()?,
            _ => self.decode_extended_opcode(code, dat)?,
        }
        Ok(())
    }

    fn decode_extended_opcode(
        &mut self,
        code: i32,
        dat: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        match code {
            8 => {
                self.scope = 1;
                self.transmit = true;
            }
            10 => self.debugname = Some(dat.gjstr()?),
            11 => self.transmit = true,
            12 => self.code12 = dat.g4()?,
            13 => {
                self.scope = 2;
                self.transmit = true;
            }
            14 => self.code14 = false,
            _ => return Err(dat.unknown(code)),
        }
        Ok(())
    }
}
