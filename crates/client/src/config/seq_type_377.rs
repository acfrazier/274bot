//! Client-Java 377 `config/SeqType.java`: defaults 10-56, decoder 92-165.
//! Java stores unsigned g2 frame words in int[], not 289's signed TS arrays.

use super::{DecodeError377, Reader377};

#[derive(Debug, PartialEq, Eq)]
pub struct SeqType377 {
    pub num_frames: i32,
    pub frames: Vec<i32>,
    pub iframes: Vec<i32>,
    pub delay: Vec<i32>,
    pub loops: i32,
    pub walkmerge: Option<Vec<i32>>,
    pub reachforward: bool,
    pub priority: i32,
    pub replaceheldleft: i32,
    pub replaceheldright: i32,
    pub maxloops: i32,
    pub preanim_move: i32,
    pub postanim_move: i32,
    pub duplicatebehaviour: i32,
    /// Opcode 12, Java field790 (not used by the pinned client).
    pub reserved: i32,
}

impl Default for SeqType377 {
    fn default() -> Self {
        Self {
            num_frames: 0,
            frames: Vec::new(),
            iframes: Vec::new(),
            delay: Vec::new(),
            loops: -1,
            walkmerge: None,
            reachforward: false,
            priority: 5,
            replaceheldleft: -1,
            replaceheldright: -1,
            maxloops: 99,
            preanim_move: -1,
            postanim_move: -1,
            duplicatebehaviour: 2,
            reserved: 0,
        }
    }
}

impl SeqType377 {
    pub fn decode(dat: &mut Reader377<'_>) -> Result<Self, DecodeError377> {
        let mut seq = Self::default();
        loop {
            let code = dat.g1()?;
            if code == 0 {
                break;
            }
            seq.decode_opcode(code, dat)?;
        }
        seq.apply_defaults();
        Ok(seq)
    }

    fn decode_opcode(&mut self, code: i32, dat: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        match code {
            1 => self.decode_frames(dat)?,
            2 => self.loops = dat.g2()?,
            3 => self.decode_walkmerge(dat)?,
            4 => self.reachforward = true,
            5 => self.priority = dat.g1()?,
            6 => self.replaceheldleft = dat.g2()?,
            _ => self.decode_playback_opcode(code, dat)?,
        }
        Ok(())
    }

    fn decode_playback_opcode(
        &mut self,
        code: i32,
        dat: &mut Reader377<'_>,
    ) -> Result<(), DecodeError377> {
        match code {
            7 => self.replaceheldright = dat.g2()?,
            8 => self.maxloops = dat.g1()?,
            9 => self.preanim_move = dat.g1()?,
            10 => self.postanim_move = dat.g1()?,
            11 => self.duplicatebehaviour = dat.g1()?,
            12 => self.reserved = dat.g4()?,
            _ => return Err(dat.unknown(code)),
        }
        Ok(())
    }

    fn decode_frames(&mut self, dat: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        self.num_frames = dat.g1()?;
        self.frames = Vec::with_capacity(self.num_frames as usize);
        self.iframes = Vec::with_capacity(self.num_frames as usize);
        self.delay = Vec::with_capacity(self.num_frames as usize);
        for _ in 0..self.num_frames {
            self.frames.push(dat.g2()?);
            let iframe = dat.g2()?;
            self.iframes.push(if iframe == 65535 { -1 } else { iframe });
            self.delay.push(dat.g2()?);
        }
        Ok(())
    }

    fn decode_walkmerge(&mut self, dat: &mut Reader377<'_>) -> Result<(), DecodeError377> {
        let count = dat.g1()?;
        let mut walkmerge = Vec::with_capacity(count as usize + 1);
        for _ in 0..count {
            walkmerge.push(dat.g1()?);
        }
        walkmerge.push(9_999_999);
        self.walkmerge = Some(walkmerge);
        Ok(())
    }

    fn apply_defaults(&mut self) {
        // SeqType.java:95-120, including the sentinel frame and merge defaults.
        if self.num_frames == 0 {
            self.num_frames = 1;
            self.frames = vec![-1];
            self.iframes = vec![-1];
            self.delay = vec![-1];
        }
        if self.preanim_move == -1 {
            self.preanim_move = if self.walkmerge.is_some() { 2 } else { 0 };
        }
        if self.postanim_move == -1 {
            self.postanim_move = if self.walkmerge.is_some() { 2 } else { 0 };
        }
    }
}
