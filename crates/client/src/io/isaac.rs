// Port of `~/experiments/Server/webclient/src/io/Isaac.ts` with i32 wrapping:
// JS `+`/`<<` become `wrapping_add`/`wrapping_shl`, `>>>` becomes a logical
// shift on the bit pattern (`(x as u32) >> n) as i32`).
mod isaac_round;

use isaac_round::Round;

#[derive(Clone)]
pub struct Isaac {
    count: i32,
    rsl: [i32; 256],
    mem: [i32; 256],
    a: i32,
    b: i32,
    c: i32,
}

impl Isaac {
    pub fn new(seed: &[i32]) -> Self {
        let mut rng = Isaac {
            count: 0,
            rsl: [0; 256],
            mem: [0; 256],
            a: 0,
            b: 0,
            c: 0,
        };
        for (i, &s) in seed.iter().take(256).enumerate() {
            rng.rsl[i] = s;
        }
        rng.init();
        rng
    }

    pub fn next_int(&mut self) -> i32 {
        if self.count == 0 {
            self.isaac();
            self.count = 255;
        } else {
            self.count -= 1;
        }
        self.rsl[self.count as usize]
    }

    fn init(&mut self) {
        let mut round = Round::new();
        for _ in 0..4 {
            round.mix();
        }
        for i in (0..256).step_by(8) {
            let values = [
                self.rsl[i],
                self.rsl[i + 1],
                self.rsl[i + 2],
                self.rsl[i + 3],
                self.rsl[i + 4],
                self.rsl[i + 5],
                self.rsl[i + 6],
                self.rsl[i + 7],
            ];
            round.add(&values);
            round.mix();
            round.store(&mut self.mem, i);
        }
        for i in (0..256).step_by(8) {
            let values = [
                self.mem[i],
                self.mem[i + 1],
                self.mem[i + 2],
                self.mem[i + 3],
                self.mem[i + 4],
                self.mem[i + 5],
                self.mem[i + 6],
                self.mem[i + 7],
            ];
            round.add(&values);
            round.mix();
            round.store(&mut self.mem, i);
        }
        self.isaac();
        self.count = 256;
    }

    fn isaac(&mut self) {
        self.c = self.c.wrapping_add(1);
        self.b = self.b.wrapping_add(self.c);

        for i in 0..256 {
            let x = self.mem[i];

            match i & 3 {
                0 => self.a ^= self.a.wrapping_shl(13),
                1 => self.a ^= ((self.a as u32) >> 6) as i32,
                2 => self.a ^= self.a.wrapping_shl(2),
                _ => self.a ^= ((self.a as u32) >> 16) as i32,
            }

            self.a = self.a.wrapping_add(self.mem[(i + 128) & 0xff]);

            let y = self.mem[((x as u32) >> 2) as usize & 0xff]
                .wrapping_add(self.a)
                .wrapping_add(self.b);
            self.mem[i] = y;
            self.b = self.mem[(((y as u32) >> 8) >> 2) as usize & 0xff].wrapping_add(x);
            self.rsl[i] = self.b;
        }
    }
}
