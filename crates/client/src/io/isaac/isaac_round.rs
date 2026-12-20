pub(super) struct Round {
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
    pub e: i32,
    pub f: i32,
    pub g: i32,
    pub h: i32,
}

impl Round {
    pub fn new() -> Self {
        Self {
            a: -0x61c8_8647i32,
            b: -0x61c8_8647i32,
            c: -0x61c8_8647i32,
            d: -0x61c8_8647i32,
            e: -0x61c8_8647i32,
            f: -0x61c8_8647i32,
            g: -0x61c8_8647i32,
            h: -0x61c8_8647i32,
        }
    }

    pub fn mix(&mut self) {
        self.a ^= self.b.wrapping_shl(11);
        self.d = self.d.wrapping_add(self.a);
        self.b = self.b.wrapping_add(self.c);
        self.b ^= ((self.c as u32) >> 2) as i32;
        self.e = self.e.wrapping_add(self.b);
        self.c = self.c.wrapping_add(self.d);
        self.c ^= self.d.wrapping_shl(8);
        self.f = self.f.wrapping_add(self.c);
        self.d = self.d.wrapping_add(self.e);
        self.d ^= ((self.e as u32) >> 16) as i32;
        self.g = self.g.wrapping_add(self.d);
        self.e = self.e.wrapping_add(self.f);
        self.e ^= self.f.wrapping_shl(10);
        self.h = self.h.wrapping_add(self.e);
        self.f = self.f.wrapping_add(self.g);
        self.f ^= ((self.g as u32) >> 4) as i32;
        self.a = self.a.wrapping_add(self.f);
        self.g = self.g.wrapping_add(self.h);
        self.g ^= self.h.wrapping_shl(8);
        self.b = self.b.wrapping_add(self.g);
        self.h = self.h.wrapping_add(self.a);
        self.h ^= ((self.a as u32) >> 9) as i32;
        self.c = self.c.wrapping_add(self.h);
        self.a = self.a.wrapping_add(self.b);
    }

    pub fn add(&mut self, values: &[i32; 8]) {
        self.a = self.a.wrapping_add(values[0]);
        self.b = self.b.wrapping_add(values[1]);
        self.c = self.c.wrapping_add(values[2]);
        self.d = self.d.wrapping_add(values[3]);
        self.e = self.e.wrapping_add(values[4]);
        self.f = self.f.wrapping_add(values[5]);
        self.g = self.g.wrapping_add(values[6]);
        self.h = self.h.wrapping_add(values[7]);
    }

    pub fn store(&self, mem: &mut [i32; 256], i: usize) {
        mem[i] = self.a;
        mem[i + 1] = self.b;
        mem[i + 2] = self.c;
        mem[i + 3] = self.d;
        mem[i + 4] = self.e;
        mem[i + 5] = self.f;
        mem[i + 6] = self.g;
        mem[i + 7] = self.h;
    }
}
