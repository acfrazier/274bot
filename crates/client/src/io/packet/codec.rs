use super::*;

enum U32Order {
    Big,
    Little,
}

impl Packet {
    pub fn g1(&mut self) -> i32 {
        self.assert_can_read(1);
        let v = self.data[self.pos] as i32;
        self.pos += 1;
        v
    }

    // signed
    pub fn g1b(&mut self) -> i32 {
        self.assert_can_read(1);
        let v = self.data[self.pos] as i8 as i32;
        self.pos += 1;
        v
    }

    pub fn g2(&mut self) -> i32 {
        self.assert_can_read(2);
        let v = u16::from_be_bytes([self.data[self.pos], self.data[self.pos + 1]]) as i32;
        self.pos += 2;
        v
    }

    // signed
    pub fn g2b(&mut self) -> i32 {
        self.assert_can_read(2);
        let v = i16::from_be_bytes([self.data[self.pos], self.data[self.pos + 1]]) as i32;
        self.pos += 2;
        v
    }

    pub fn g3(&mut self) -> i32 {
        self.assert_can_read(3);
        let v = (self.data[self.pos] as i32) << 16
            | u16::from_be_bytes([self.data[self.pos + 1], self.data[self.pos + 2]]) as i32;
        self.pos += 3;
        v
    }

    pub fn g4(&mut self) -> i32 {
        self.assert_can_read(4);
        let v = i32::from_be_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        v
    }

    pub fn g8(&mut self) -> i64 {
        self.assert_can_read(8);
        let v = i64::from_be_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
            self.data[self.pos + 4],
            self.data[self.pos + 5],
            self.data[self.pos + 6],
            self.data[self.pos + 7],
        ]);
        self.pos += 8;
        v
    }

    pub fn gsmarts(&mut self) -> i32 {
        if self.data[self.pos] < 0x80 {
            self.g1() - 0x40
        } else {
            self.g2() - 0xc000
        }
    }

    pub fn gsmart(&mut self) -> i32 {
        if self.data[self.pos] < 0x80 {
            self.g1()
        } else {
            self.g2() - 0x8000
        }
    }

    pub fn gjstr(&mut self) -> String {
        let mut s = String::new();
        while self.pos < self.frame_end().unwrap_or(self.data.len()) {
            let b = self.data[self.pos];
            self.pos += 1;
            if b == 10 {
                return s;
            }
            s.push(b as char);
        }
        assert!(
            self.frame_end().is_none(),
            "unterminated string in bounded frame"
        );
        s
    }

    pub fn gdata(&mut self, length: usize, offset: usize, dest: &mut [u8]) {
        self.assert_can_read(length);
        let end = self.pos + length;
        dest[offset..offset + length].copy_from_slice(&self.data[self.pos..end]);
        self.pos = end;
    }

    pub fn p1_enc(&mut self, opcode: i32) {
        // A revision mapper may reject a legacy writer. The client latches
        // that rejection and discards its whole pending batch before flushing.
        // Do not advance ISAAC or ask an observer to decode an invalid opcode.
        if opcode < 0 {
            return;
        }
        if self.has_observer() {
            self.finish_observation(true);
        }
        let r = self.random.as_mut().map(|r| r.next_int()).unwrap_or(0);
        self.data[self.pos] = opcode.wrapping_add(r) as u8;
        self.pos += 1;
        if let PacketRole::OutboundObserved(state) = &mut self.role {
            let opcode = opcode as u8;
            state.observation = Some(PacketObservation {
                opcode,
                body_start: NonZeroUsize::new(self.pos)
                    .expect("an opcode has a nonzero end cursor"),
                body_length: state.observer.packet_body_length(opcode),
            });
        }
        if self.has_observer() {
            self.finish_observation(false);
        }
    }

    pub fn p1(&mut self, value: i32) {
        self.data[self.pos] = value as u8;
        self.pos += 1;
        self.observe_progress();
    }

    pub fn p2(&mut self, value: i32) {
        self.data[self.pos] = (value >> 8) as u8;
        self.data[self.pos + 1] = value as u8;
        self.pos += 2;
        self.observe_progress();
    }

    pub fn ip2(&mut self, value: i32) {
        self.data[self.pos] = value as u8;
        self.data[self.pos + 1] = (value >> 8) as u8;
        self.pos += 2;
        self.observe_progress();
    }

    pub fn p3(&mut self, value: i32) {
        self.data[self.pos] = (value >> 16) as u8;
        self.data[self.pos + 1] = (value >> 8) as u8;
        self.data[self.pos + 2] = value as u8;
        self.pos += 3;
        self.observe_progress();
    }

    fn write_u32(&mut self, value: i32, order: U32Order) {
        match order {
            U32Order::Big => {
                self.data[self.pos] = (value >> 24) as u8;
                self.data[self.pos + 1] = (value >> 16) as u8;
                self.data[self.pos + 2] = (value >> 8) as u8;
                self.data[self.pos + 3] = value as u8;
            }
            U32Order::Little => {
                self.data[self.pos] = value as u8;
                self.data[self.pos + 1] = (value >> 8) as u8;
                self.data[self.pos + 2] = (value >> 16) as u8;
                self.data[self.pos + 3] = (value >> 24) as u8;
            }
        }
        self.pos += 4;
        self.observe_progress();
    }

    pub fn p4(&mut self, value: i32) {
        self.write_u32(value, U32Order::Big);
    }

    pub fn ip4(&mut self, value: i32) {
        self.write_u32(value, U32Order::Little);
    }

    pub fn p8(&mut self, value: i64) {
        self.data[self.pos..self.pos + 8].copy_from_slice(&value.to_be_bytes());
        self.pos += 8;
        self.observe_progress();
    }

    pub fn pjstr(&mut self, s: &str) {
        for c in s.chars() {
            self.data[self.pos] = c as u8;
            self.pos += 1;
        }
        self.data[self.pos] = 10;
        self.pos += 1;
        self.observe_progress();
    }

    pub fn pdata(&mut self, src: &[u8], offset: usize, length: usize) {
        let end = self.pos + length;
        self.data[self.pos..end].copy_from_slice(&src[offset..offset + length]);
        self.pos = end;
        self.observe_progress();
    }

    pub fn psize1(&mut self, size: i32) {
        self.data[self.pos - size as usize - 1] = size as u8;
        self.finish_observation(true);
    }

    pub fn gbit_start(&mut self) {
        self.bit_pos = self.pos << 3;
    }

    pub fn gbit_end(&mut self) {
        self.pos = (self.bit_pos + 7) >> 3;
    }

    pub fn gbit(&mut self, n: usize) -> i32 {
        let mut byte_pos = self.bit_pos >> 3;
        let mut remaining = 8 - (self.bit_pos & 7);
        let mut value: i32 = 0;
        self.bit_pos += n;
        let mut n = n;

        while n > remaining {
            value = value.wrapping_add(
                ((self.data[byte_pos] as i32) & BITMASK[remaining])
                    .wrapping_shl((n - remaining) as u32),
            );
            byte_pos += 1;
            n -= remaining;
            remaining = 8;
        }

        if n == remaining {
            value = value.wrapping_add((self.data[byte_pos] as i32) & BITMASK[remaining]);
        } else {
            value = value.wrapping_add(
                (((self.data[byte_pos] as u32) >> (remaining - n)) as i32) & BITMASK[n],
            );
        }

        value
    }

    // Packet.ts `rsaenc` (lines 277-291): treat the written bytes as a big-endian
    // integer, modpow it, then write p1(len) + big-endian ciphertext.
    pub fn rsaenc(&mut self, modulus: &BigUint, exponent: &BigUint) {
        let length = self.pos;
        self.pos = 0;
        let mut temp = vec![0u8; length];
        self.gdata(length, 0, &mut temp);

        let big_raw = BigUint::from_bytes_be(&temp);
        let big_enc = big_raw.modpow(exponent, modulus);
        let mut raw_enc = big_enc.to_bytes_be();
        if raw_enc.first().is_some_and(|b| b & 0x80 != 0) {
            raw_enc.insert(0, 0);
        }

        self.pos = 0;
        self.p1(raw_enc.len() as i32);
        self.pdata(&raw_enc, 0, raw_enc.len());
    }
}
