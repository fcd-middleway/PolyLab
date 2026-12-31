//! Adaptive binary arithmetic coder (range coder) used by the progressive codec.
//!
//! [`super::arithmetic`] codes multi-symbol alphabets and renormalises bit by bit. The
//! progressive codec codes binary decisions with many small contexts, for which this
//! variant is much faster and adapts better. The principle is the same.
//!
//! [`Coder`] is implemented by both the encoder and the decoder, so that one function
//! describes the syntax of a packet for both directions. They can then never disagree.

/// Probability that the next bit is 0, tracked at two adaptation speeds.
#[derive(Clone, Copy, Debug)]
pub struct Prob {
    fast: u16,
    slow: u16,
    /// Bits seen, up to 64: the first ones count more.
    seen: u8,
}

impl Default for Prob {
    fn default() -> Self {
        Self { fast: 1 << 15, slow: 1 << 15, seen: 0 }
    }
}

impl Prob {
    const STEADY: u8 = 64;
    #[inline]
    fn p0(self) -> u32 {
        ((self.fast as u32 + self.slow as u32) >> 1).clamp(48, 65536 - 48)
    }
    #[inline]
    fn update(&mut self, bit: bool) {
        // 1 for the first bits, 7 from the 64th.
        let slow = 8 - (self.seen | 1).leading_zeros();
        let fast = slow.min(4);
        self.seen = (self.seen + 1).min(Self::STEADY);
        if bit {
            self.fast -= self.fast >> fast;
            self.slow -= self.slow >> slow;
        } else {
            self.fast += (65535 - self.fast) >> fast;
            self.slow += (65535 - self.slow) >> slow;
        }
    }
}

const TOP: u32 = 1 << 24;

/// Codes a value and returns it. The encoder writes its argument; the decoder ignores its
/// argument and returns what it reads.
pub trait Coder {
    const ENCODING: bool;
    fn bit(&mut self, p: &mut Prob, bit: bool) -> bool;
    /// `n` equiprobable bits (`n <= 32`).
    fn raw(&mut self, value: u32, n: u32) -> u32;
    /// Says what the next bits describe, for statistics.
    #[inline]
    fn part(&mut self, _part: usize) {}

    /// Non-negative integer: adaptive bit length, then two adaptive mantissa bits.
    fn uint(&mut self, m: &mut IntModel, value: u32) -> u32 {
        let len = 32 - value.leading_zeros();
        let mut n = 0u32;
        while n < 32 && self.bit(&mut m.len[n as usize], len > n) {
            n += 1;
        }
        if n <= 1 {
            return n;
        }
        let mut v = 1u32;
        let mut left = n - 1;
        for k in 0..2 {
            if left == 0 {
                break;
            }
            left -= 1;
            let ctx = &mut m.mantissa[n as usize - 1][if k == 0 { 0 } else { 1 + (v & 1) as usize }];
            v = v << 1 | self.bit(ctx, value >> left & 1 == 1) as u32;
        }
        if left > 0 {
            v = v << left | self.raw(value & ((1 << left) - 1), left);
        }
        v
    }

    fn int(&mut self, m: &mut IntModel, value: i32) -> i32 {
        let mag = self.uint(m, value.unsigned_abs());
        if mag == 0 {
            0
        } else if self.bit(&mut m.sign, value < 0) {
            (mag as i32).wrapping_neg()
        } else {
            mag as i32
        }
    }
}

#[derive(Clone, Debug)]
pub struct IntModel {
    len: [Prob; 32],
    mantissa: [[Prob; 3]; 32],
    sign: Prob,
}

impl Default for IntModel {
    fn default() -> Self {
        Self { len: Default::default(), mantissa: Default::default(), sign: Prob::default() }
    }
}

pub struct BinaryEncoder {
    low: u64,
    range: u32,
    cache: u8,
    pending: u64,
    started: bool,
    out: Vec<u8>,
    part: usize,
    part_start: f64,
    spent: [f64; PARTS],
}

/// Number of kinds of data told apart by [`Coder::part`].
pub const PARTS: usize = 4;

impl Default for BinaryEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl BinaryEncoder {
    pub fn new() -> Self {
        Self { low: 0, range: u32::MAX, cache: 0, pending: 0, started: false, out: Vec::new(), part: 0, part_start: 0.0, spent: [0.0; PARTS] }
    }

    /// Bits written so far, with fractions.
    fn position(&self) -> f64 {
        ((self.out.len() as u64 + self.pending) * 8 + self.started as u64 * 8) as f64 + 32.0 - (self.range as f32).log2() as f64
    }

    /// Bits spent on each part.
    pub fn spent(&mut self) -> [f64; PARTS] {
        self.part(self.part);
        self.spent
    }

    /// Bytes produced so far.
    pub fn len(&self) -> usize {
        self.out.len()
    }

    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    fn shift(&mut self) {
        if self.low < 0xFF00_0000 || self.low > 0xFFFF_FFFF {
            let carry = (self.low >> 32) as u8;
            // The very first byte is always 0, so it is not written.
            if self.started {
                self.out.push(self.cache.wrapping_add(carry));
            }
            self.started = true;
            for _ in 0..self.pending {
                self.out.push(0xFFu8.wrapping_add(carry));
            }
            self.pending = 0;
            self.cache = (self.low >> 24) as u8;
        } else {
            self.pending += 1;
        }
        self.low = (self.low << 8) & 0xFFFF_FFFF;
    }

    /// Ends the packet. The decoder reads missing bytes as 0, so trailing zeros are dropped.
    pub fn finish(mut self) -> Vec<u8> {
        // Pick the value with the most trailing zero bits inside [low, low + range).
        let hi = self.low + self.range as u64 - 1;
        for k in (0..=32).rev() {
            let v = hi >> k << k;
            if v >= self.low {
                self.low = v;
                break;
            }
        }
        for _ in 0..5 {
            self.shift();
        }
        while self.out.last() == Some(&0) {
            self.out.pop();
        }
        self.out
    }
}

impl Coder for BinaryEncoder {
    const ENCODING: bool = true;
    #[inline]
    fn bit(&mut self, p: &mut Prob, bit: bool) -> bool {
        let bound = (self.range >> 16) * p.p0();
        if bit {
            self.low += bound as u64;
            self.range -= bound;
        } else {
            self.range = bound;
        }
        p.update(bit);
        while self.range < TOP {
            self.range <<= 8;
            self.shift();
        }
        bit
    }
    #[inline]
    fn raw(&mut self, value: u32, n: u32) -> u32 {
        for i in (0..n).rev() {
            self.range >>= 1;
            if value >> i & 1 == 1 {
                self.low += self.range as u64;
            }
            while self.range < TOP {
                self.range <<= 8;
                self.shift();
            }
        }
        value
    }
    fn part(&mut self, part: usize) {
        let now = self.position();
        self.spent[self.part] += now - self.part_start;
        (self.part, self.part_start) = (part, now);
    }
}

/// Where a decoder stopped in its packet.
#[derive(Clone, Copy, Debug)]
pub struct DecoderState {
    pub pos: usize,
    range: u32,
    code: u32,
    /// Up to version 2 of the format, the first bits did not count more than the others.
    steady: bool,
}

pub struct BinaryDecoder<'a> {
    data: &'a [u8],
    state: DecoderState,
}

impl<'a> BinaryDecoder<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self::with_steady(data, false)
    }
    pub fn with_steady(data: &'a [u8], steady: bool) -> Self {
        let mut d = Self { data, state: DecoderState { pos: 0, range: u32::MAX, code: 0, steady } };
        for _ in 0..4 {
            d.state.code = d.state.code << 8 | d.next();
        }
        d
    }
    /// Continues from `state()`, on the same data.
    pub fn resume(data: &'a [u8], state: DecoderState) -> Self {
        Self { data, state }
    }
    pub fn state(&self) -> DecoderState {
        self.state
    }
    #[inline]
    fn next(&mut self) -> u32 {
        let b = self.data.get(self.state.pos).copied().unwrap_or(0);
        self.state.pos += 1;
        b as u32
    }
    /// True once far more bytes were consumed than exist: the packet is corrupt.
    pub fn overrun(&self) -> bool {
        self.state.pos > self.data.len() + 64
    }
}

impl Coder for BinaryDecoder<'_> {
    const ENCODING: bool = false;
    #[inline]
    fn bit(&mut self, p: &mut Prob, _: bool) -> bool {
        let bound = (self.state.range >> 16) * p.p0();
        let bit = self.state.code >= bound;
        if bit {
            self.state.code -= bound;
            self.state.range -= bound;
        } else {
            self.state.range = bound;
        }
        if self.state.steady {
            p.seen = Prob::STEADY;
        }
        p.update(bit);
        while self.state.range < TOP {
            self.state.range <<= 8;
            self.state.code = self.state.code << 8 | self.next();
        }
        bit
    }
    #[inline]
    fn raw(&mut self, _: u32, n: u32) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            self.state.range >>= 1;
            let bit = self.state.code >= self.state.range;
            if bit {
                self.state.code -= self.state.range;
            }
            v = v << 1 | bit as u32;
            while self.state.range < TOP {
                self.state.range <<= 8;
                self.state.code = self.state.code << 8 | self.next();
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{rngs::StdRng, Rng, SeedableRng};

    #[test]
    fn round_trip_mixed_symbols() {
        for seed in 0..200u64 {
            let mut rng = StdRng::seed_from_u64(seed);
            let n = rng.gen_range(0..400);
            let skew: f64 = rng.gen();
            let vals: Vec<(u8, i32)> = (0..n)
                .map(|_| match rng.gen_range(0..3) {
                    0 => (0, rng.gen_bool(skew) as i32),
                    1 => (1, rng.gen::<i32>() >> rng.gen_range(0..32)),
                    _ => (2, rng.gen::<i32>()),
                })
                .collect();
            fn run<C: Coder>(c: &mut C, vals: &[(u8, i32)]) -> Vec<(u8, i32)> {
                let (mut p, mut m) = (Prob::default(), IntModel::default());
                vals.iter()
                    .map(|&(k, v)| (k, match k {
                        0 => c.bit(&mut p, v == 1) as i32,
                        1 => c.int(&mut m, v),
                        _ => c.raw(v as u32, 32) as i32,
                    }))
                    .collect()
            }
            let mut e = BinaryEncoder::new();
            run(&mut e, &vals);
            let bytes = e.finish();
            let blank: Vec<_> = vals.iter().map(|&(k, _)| (k, 0)).collect();
            assert_eq!(run(&mut BinaryDecoder::new(&bytes), &blank), vals, "seed {seed}");
        }
    }

    #[test]
    fn skewed_bits_compress() {
        let mut e = BinaryEncoder::new();
        let mut p = Prob::default();
        for i in 0..10_000 {
            e.bit(&mut p, i % 100 == 0);
        }
        // Entropy is 0.081 bit per symbol, i.e. about 101 bytes.
        assert!(e.finish().len() < 130);
    }
}
