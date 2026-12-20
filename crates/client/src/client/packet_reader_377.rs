use super::{BitReader377, PacketError377, PacketErrorKind377, PacketReader377};

impl<'a> PacketReader377<'a> {
    pub fn new(opcode: u8, data: &'a [u8]) -> Self {
        Self {
            opcode,
            data,
            pos: 0,
        }
    }
    /// Java Packet.java:238-265. Byte access resumes only after `access_bytes`.
    pub fn bits(&mut self) -> BitReader377<'_, 'a> {
        let bit_pos = self.pos * 8;
        BitReader377 {
            packet: self,
            bit_pos,
        }
    }
    pub fn take_bytes(&mut self, length: usize) -> Result<&'a [u8], PacketError377> {
        self.require(length)?;
        let bytes = &self.data[self.pos..self.pos + length];
        self.pos += length;
        Ok(bytes)
    }
    pub fn position(&self) -> usize {
        self.pos
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn error(&self, kind: PacketErrorKind377) -> PacketError377 {
        PacketError377 {
            opcode: self.opcode,
            offset: self.pos,
            kind,
        }
    }
    pub fn invalid(&self, field: &'static str) -> PacketError377 {
        self.error(PacketErrorKind377::InvalidValue(field))
    }
    pub(super) fn require(&self, needed: usize) -> Result<(), PacketError377> {
        if self.remaining() < needed {
            Err(self.error(PacketErrorKind377::Truncated {
                needed,
                remaining: self.remaining(),
            }))
        } else {
            Ok(())
        }
    }
    pub(super) fn take<const N: usize>(&mut self) -> Result<[u8; N], PacketError377> {
        self.require(N)?;
        let mut bytes = [0; N];
        bytes.copy_from_slice(&self.data[self.pos..self.pos + N]);
        self.pos += N;
        Ok(bytes)
    }
    pub(super) fn rest(&mut self) -> &'a [u8] {
        let rest = &self.data[self.pos..];
        self.pos = self.data.len();
        rest
    }
    pub(super) fn finish(&self) -> Result<(), PacketError377> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(self.error(PacketErrorKind377::TrailingBytes(self.remaining())))
        }
    }
    pub fn g1(&mut self) -> Result<i32, PacketError377> {
        Ok(self.take::<1>()?[0] as i32)
    }
    pub fn g1b(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g1()? as i8 as i32)
    }
    pub fn g1_alt1(&mut self) -> Result<i32, PacketError377> {
        Ok((self.g1()? - 128) & 255)
    }
    pub fn g1_alt2(&mut self) -> Result<i32, PacketError377> {
        Ok(-self.g1()? & 255)
    }
    pub fn g1_alt3(&mut self) -> Result<i32, PacketError377> {
        Ok((128 - self.g1()?) & 255)
    }
    pub fn g1b_alt1(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g1_alt1()? as i8 as i32)
    }
    pub fn g1b_alt2(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g1_alt2()? as i8 as i32)
    }
    pub fn g1b_alt3(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g1_alt3()? as i8 as i32)
    }
    pub fn g2(&mut self) -> Result<i32, PacketError377> {
        Ok(u16::from_be_bytes(self.take()?) as i32)
    }
    pub fn g2b(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g2()? as i16 as i32)
    }
    pub fn g2_alt1(&mut self) -> Result<i32, PacketError377> {
        Ok(u16::from_le_bytes(self.take()?) as i32)
    }
    pub fn g2_alt2(&mut self) -> Result<i32, PacketError377> {
        let [a, b] = self.take()?;
        Ok(((a as i32) << 8) | b.wrapping_sub(128) as i32)
    }
    pub fn g2_alt3(&mut self) -> Result<i32, PacketError377> {
        let [a, b] = self.take()?;
        Ok(((b as i32) << 8) | a.wrapping_sub(128) as i32)
    }
    pub fn g2b_alt1(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g2_alt1()? as i16 as i32)
    }
    pub fn g2b_alt2(&mut self) -> Result<i32, PacketError377> {
        Ok(self.g2_alt2()? as i16 as i32)
    }
    pub fn g3_alt3(&mut self) -> Result<i32, PacketError377> {
        let [a, b, c] = self.take()?;
        Ok(((a as i32) << 8) | ((b as i32) << 16) | c as i32)
    }
    pub fn g4(&mut self) -> Result<i32, PacketError377> {
        Ok(i32::from_be_bytes(self.take()?))
    }
    pub fn g4_alt1(&mut self) -> Result<i32, PacketError377> {
        Ok(i32::from_le_bytes(self.take()?))
    }
    pub fn g4_alt2(&mut self) -> Result<i32, PacketError377> {
        let [a, b, c, d] = self.take()?;
        Ok(i32::from_be_bytes([c, d, a, b]))
    }
    pub fn g4_alt3(&mut self) -> Result<i32, PacketError377> {
        let [a, b, c, d] = self.take()?;
        Ok(i32::from_be_bytes([b, a, d, c]))
    }
    pub fn g8(&mut self) -> Result<i64, PacketError377> {
        Ok(i64::from_be_bytes(self.take()?))
    }
    pub fn gsmarts(&mut self) -> Result<i32, PacketError377> {
        self.require(1)?;
        if self.data[self.pos] < 128 {
            self.g1()
        } else {
            Ok(self.g2()? - 32768)
        }
    }
    pub fn gjstr(&mut self) -> Result<&'a [u8], PacketError377> {
        let start = self.pos;
        let length = self.data[start..]
            .iter()
            .position(|b| *b == 10)
            .ok_or_else(|| self.error(PacketErrorKind377::UnterminatedString))?;
        self.pos += length + 1;
        Ok(&self.data[start..start + length])
    }
}

impl BitReader377<'_, '_> {
    pub(super) fn invalid(&self, field: &'static str) -> PacketError377 {
        self.packet.invalid(field)
    }
    pub fn bit_position(&self) -> usize {
        self.bit_pos
    }
    pub fn remaining_bits(&self) -> usize {
        self.packet.data.len() * 8 - self.bit_pos
    }
    pub fn gbit(&mut self, width: u8) -> Result<i32, PacketError377> {
        if width > 32 {
            return Err(self.packet.invalid("bit width"));
        }
        if self.remaining_bits() < width as usize {
            return Err(PacketError377 {
                opcode: self.packet.opcode,
                offset: self.bit_pos / 8,
                kind: PacketErrorKind377::Truncated {
                    needed: (width as usize).div_ceil(8),
                    remaining: self.remaining_bits() / 8,
                },
            });
        }
        let mut value = 0u32;
        let mut remaining = width as usize;
        while remaining != 0 {
            let available = 8 - self.bit_pos % 8;
            let take = available.min(remaining);
            let shift = available - take;
            let mask = (1u32 << take) - 1;
            let part = (self.packet.data[self.bit_pos / 8] as u32 >> shift) & mask;
            value = (value << take) | part;
            self.bit_pos += take;
            remaining -= take;
        }
        Ok(value as i32)
    }
    pub fn access_bytes(self) {
        self.packet.pos = self.bit_pos.div_ceil(8);
    }
}
