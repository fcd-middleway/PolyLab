//! Progressive image codec for textures.
//!
//! Reversible colour transform, reversible 5/3 wavelet, then bit planes coded with the
//! arithmetic coder, most visible bits first (the principle of JPEG 2000). The stream can
//! be cut after any packet, and decoding every bit plane gives the exact image back.

use crate::entropy::binary::{BinaryDecoder, BinaryEncoder, Coder, Prob};

const BLOCK: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureInfo {
    pub width: u32,
    pub height: u32,
    /// 3, or 4 when the image has transparency.
    pub planes: u8,
    pub levels: u8,
    /// Highest priority present in the stream.
    pub top: u8,
    /// Lowest priority coded. 0 is lossless.
    pub floor: u8,
}

#[derive(Clone)]
struct Contexts {
    block: Vec<Prob>,
    sig: Vec<Prob>,
    refine: Vec<Prob>,
}

/// Coefficients of one image and the state of their bit-plane coding.
#[derive(Clone)]
pub struct TextureState {
    pub info: TextureInfo,
    coef: Vec<Vec<i32>>,
    /// Lowest bit already known for each significant coefficient, plus one (0 = zero so far).
    known: Vec<Vec<u8>>,
    /// Blocks that contain a significant coefficient, per plane.
    active: Vec<Vec<bool>>,
    ctx: Contexts,
    /// Next unit to code: `(priority, level)`.
    next: Option<(u8, u8)>,
    /// Finest level that holds any information yet.
    finest: u8,
}

/// Sizes of the low-pass image after `l` decompositions.
fn low(n: usize, l: u8) -> usize {
    (0..l).fold(n, |n, _| n.div_ceil(2))
}

fn levels_for(w: usize, h: usize) -> u8 {
    let mut l = 0;
    while l < 8 && low(w.max(h), l) > 8 {
        l += 1;
    }
    l.max(1)
}

/// 5/3 lifting on `n` samples read and written through `buf`.
fn forward_line(x: &mut [i32], tmp: &mut [i32]) {
    let n = x.len();
    if n < 2 {
        return;
    }
    let mut i = 1;
    while i < n {
        let r = if i + 1 < n { x[i + 1] } else { x[i - 1] };
        x[i] -= (x[i - 1] + r) >> 1;
        i += 2;
    }
    let mut i = 0;
    while i < n {
        let l = if i > 0 { x[i - 1] } else { x[1] };
        let r = if i + 1 < n { x[i + 1] } else { x[i - 1] };
        x[i] += (l + r + 2) >> 2;
        i += 2;
    }
    let half = n.div_ceil(2);
    for i in 0..n {
        tmp[if i % 2 == 0 { i / 2 } else { half + i / 2 }] = x[i];
    }
    x.copy_from_slice(&tmp[..n]);
}

fn inverse_line(x: &mut [i32], tmp: &mut [i32]) {
    let n = x.len();
    if n < 2 {
        return;
    }
    let half = n.div_ceil(2);
    let t = &mut tmp[..n];
    for i in 0..half {
        t[2 * i] = x[i];
    }
    for i in 0..n / 2 {
        t[2 * i + 1] = x[half + i];
    }
    let mut i = 0;
    while i < n {
        let l = if i > 0 { t[i - 1] } else { t[1] };
        let r = if i + 1 < n { t[i + 1] } else { t[i - 1] };
        t[i] -= (l + r + 2) >> 2;
        i += 2;
    }
    let mut i = 1;
    while i < n {
        let r = if i + 1 < n { t[i + 1] } else { t[i - 1] };
        t[i] += (t[i - 1] + r) >> 1;
        i += 2;
    }
    x.copy_from_slice(t);
}

/// Applies the vertical lifting to whole rows at once, which is much kinder to the cache
/// than walking down each column.
fn vertical(data: &mut [i32], stride: usize, w: usize, h: usize, inverse: bool, tmp: &mut Vec<i32>) {
    if h < 2 {
        return;
    }
    let half = h.div_ceil(2);
    tmp.clear();
    tmp.resize(w * h, 0);
    let row = |i: usize| i * w..i * w + w;
    fn lift(t: &mut [i32], w: usize, dst: usize, a: usize, b: usize, f: impl Fn(i32, i32, i32) -> i32) {
        for x in 0..w {
            t[dst * w + x] = f(t[dst * w + x], t[a * w + x], t[b * w + x]);
        }
    }
    let next = |i: usize| if i + 1 < h { i + 1 } else { i - 1 };
    let prev = |i: usize| if i > 0 { i - 1 } else { 1 };
    if inverse {
        for i in 0..h {
            let src = if i % 2 == 0 { i / 2 } else { half + i / 2 };
            tmp[row(i)].copy_from_slice(&data[src * stride..src * stride + w]);
        }
        (0..h).step_by(2).for_each(|i| lift(tmp, w, i, prev(i), next(i), |v, a, b| v - ((a + b + 2) >> 2)));
        (1..h).step_by(2).for_each(|i| lift(tmp, w, i, i - 1, next(i), |v, a, b| v + ((a + b) >> 1)));
        for i in 0..h {
            data[i * stride..i * stride + w].copy_from_slice(&tmp[row(i)]);
        }
    } else {
        for i in 0..h {
            tmp[row(i)].copy_from_slice(&data[i * stride..i * stride + w]);
        }
        (1..h).step_by(2).for_each(|i| lift(tmp, w, i, i - 1, next(i), |v, a, b| v - ((a + b) >> 1)));
        (0..h).step_by(2).for_each(|i| lift(tmp, w, i, prev(i), next(i), |v, a, b| v + ((a + b + 2) >> 2)));
        for i in 0..h {
            let dst = if i % 2 == 0 { i / 2 } else { half + i / 2 };
            data[dst * stride..dst * stride + w].copy_from_slice(&tmp[row(i)]);
        }
    }
}

/// Subbands of a level: `(x0, y0, x1, y1)`. Level `levels` also owns the final low-pass.
fn bands(info: &TextureInfo, level: u8) -> Vec<[usize; 4]> {
    let (w, h) = (info.width as usize, info.height as usize);
    let (w0, h0) = (low(w, level - 1), low(h, level - 1));
    let (w1, h1) = (low(w, level), low(h, level));
    let mut b = vec![];
    if level == info.levels {
        b.push([0, 0, w1, h1]);
    }
    b.extend([[w1, 0, w0, h1], [0, h1, w1, h0], [w1, h1, w0, h0]]);
    b.retain(|b| b[0] < b[2] && b[1] < b[3]);
    b
}

/// Bit coded for a level and plane at a given priority: errors at coarse levels cover more
/// pixels, and errors on colour are less visible than on brightness.
fn bit_for(priority: u8, level: u8, plane: usize) -> i32 {
    let chroma = (plane == 1 || plane == 2) as i32;
    priority as i32 - level as i32 + chroma
}

impl TextureState {
    fn empty(info: TextureInfo) -> Self {
        let (w, h) = (info.width as usize, info.height as usize);
        let np = info.planes as usize;
        Self {
            info,
            coef: vec![vec![0; w * h]; np],
            known: vec![vec![0; w * h]; np],
            active: vec![vec![false; w.div_ceil(BLOCK) * h.div_ceil(BLOCK) * 4 + 64]; np],
            ctx: Contexts {
                block: vec![Prob::default(); 9 * 2],
                sig: vec![Prob::default(); 2 * 3 * 16],
                refine: vec![Prob::default(); 2 * 2],
            },
            next: Some((info.top, info.levels)),
            finest: info.levels + 1,
        }
    }

    /// Transforms an RGBA image. `floor` is the lowest priority to keep (0 = lossless).
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8], floor: u8) -> Result<Self, String> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || w > 16384 || h > 16384 || rgba.len() != w * h * 4 {
            return Err(format!("Invalid texture ({w} x {h}, {} bytes)", rgba.len()));
        }
        let planes = if rgba.chunks_exact(4).all(|p| p[3] == 255) { 3 } else { 4 };
        let levels = levels_for(w, h);
        let mut s = Self::empty(TextureInfo { width, height, planes, levels, top: 0, floor });
        for (i, p) in rgba.chunks_exact(4).enumerate() {
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            let co = r - b;
            let t = b + (co >> 1);
            let cg = g - t;
            s.coef[0][i] = t + (cg >> 1) - 128;
            s.coef[1][i] = co;
            s.coef[2][i] = cg;
            if planes == 4 {
                s.coef[3][i] = p[3] as i32 - 128;
            }
        }
        let (mut line, mut tmp) = (vec![0; w.max(h)], Vec::new());
        for c in &mut s.coef {
            for l in 0..levels {
                let (lw, lh) = (low(w, l), low(h, l));
                for y in 0..lh {
                    forward_line(&mut c[y * w..y * w + lw], &mut line);
                }
                vertical(c, w, lw, lh, false, &mut tmp);
            }
        }
        let mut top = 0;
        for level in 1..=levels {
            for b in bands(&s.info, level) {
                for (pl, c) in s.coef.iter().enumerate() {
                    let max = (b[1]..b[3]).flat_map(|y| &c[y * w + b[0]..y * w + b[2]]).map(|v| v.unsigned_abs()).max().unwrap_or(0);
                    let high = 31 - (max | 1).leading_zeros() as i32;
                    let p = (0u8..40).find(|&p| bit_for(p, level, pl) >= high).unwrap();
                    top = top.max(p);
                }
            }
        }
        s.info.top = top;
        s.next = Some((top, levels));
        Ok(s)
    }

    pub fn finished(&self) -> bool {
        self.next.is_none()
    }

    /// Codes one `(priority, level)` unit in all colour planes.
    fn code_unit<C: Coder>(&mut self, c: &mut C, source: Option<&TextureState>) {
        let Some((priority, level)) = self.next else { return };
        let w = self.info.width as usize;
        let mut block_id = 0;
        // Block numbering restarts at each level: give each its own range.
        for l in 1..level {
            block_id += bands(&self.info, l).iter().map(|b| (b[2] - b[0]).div_ceil(BLOCK) * (b[3] - b[1]).div_ceil(BLOCK)).sum::<usize>();
        }
        let bands = bands(&self.info, level);
        for plane in 0..self.info.planes as usize {
            let bit = bit_for(priority, level, plane);
            if !(0..=24).contains(&bit) {
                continue;
            }
            let mut id = block_id;
            let chroma = (plane == 1 || plane == 2) as usize;
            let Contexts { block, sig, refine } = &mut self.ctx;
            let coef = &mut self.coef[plane];
            let known = &mut self.known[plane];
            for (bi, b) in bands.iter().enumerate() {
                let orient = if bands.len() == 4 { bi.saturating_sub(1) } else { bi }.min(2);
                for by in (b[1]..b[3]).step_by(BLOCK) {
                    for bx in (b[0]..b[2]).step_by(BLOCK) {
                        let (ex, ey) = ((bx + BLOCK).min(b[2]), (by + BLOCK).min(b[3]));
                        if self.active[plane].len() <= id {
                            self.active[plane].resize(id + 1, false);
                        }
                        let was = self.active[plane][id];
                        if !was {
                            let any = source.is_some_and(|s| {
                                (by..ey).any(|y| s.coef[plane][y * w + bx..y * w + ex].iter().any(|v| v.unsigned_abs() >> bit != 0))
                            });
                            if !c.bit(&mut block[level as usize * 2 + chroma], any) {
                                id += 1;
                                continue;
                            }
                            self.active[plane][id] = true;
                            self.finest = self.finest.min(level);
                        }
                        id += 1;
                        for y in by..ey {
                            for x in bx..ex {
                                let i = y * w + x;
                                let v = source.map_or(0, |s| s.coef[plane][i]);
                                let mag = v.unsigned_abs();
                                if known[i] != 0 {
                                    if known[i] as i32 - 1 <= bit {
                                        continue; // already known down to this bit
                                    }
                                    let first = (coef[i].unsigned_abs() >> (bit + 1) == 1) as usize;
                                    if c.bit(&mut refine[chroma * 2 + first], mag >> bit & 1 == 1) {
                                        coef[i] += coef[i].signum() << bit;
                                    }
                                    known[i] = bit as u8 + 1;
                                    continue;
                                }
                                // Neighbours inside the band that are already significant.
                                let (l, r) = (x > b[0], x + 1 < b[2]);
                                let (u, d) = (y > b[1], y + 1 < b[3]);
                                let on = |c: bool, j: usize| (c && known[j] != 0) as usize;
                                let hv = on(l, i.wrapping_sub(1)) + on(r, i + 1) + on(u, i.wrapping_sub(w)) + on(d, i + w);
                                let dg = on(l && u, i.wrapping_sub(w + 1)) + on(r && u, (i + 1).wrapping_sub(w))
                                    + on(l && d, (i + w).wrapping_sub(1)) + on(r && d, i + w + 1);
                                let k = chroma * 48 + orient * 16 + hv.min(4) * 3 + dg.min(2);
                                if c.bit(&mut sig[k], mag >> bit != 0) {
                                    let neg = c.raw((v < 0) as u32, 1) == 1;
                                    coef[i] = if neg { -(1 << bit) } else { 1 << bit };
                                    known[i] = bit as u8 + 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        self.next = if level > 1 {
            Some((priority, level - 1))
        } else if priority > self.info.floor {
            Some((priority - 1, self.info.levels))
        } else {
            None
        };
    }

    /// Codes the whole image. Packets start small, for a quick first view, then grow with
    /// what was already sent so that each one makes a visible difference.
    pub fn encode(source: &TextureState) -> Vec<Vec<u8>> {
        let mut st = Self::empty(source.info);
        let mut packets = Vec::new();
        let mut sent = 0;
        while !st.finished() {
            // The number of units is only known at the end, so it is written in front.
            let mut e = BinaryEncoder::new();
            let mut units = 0u8;
            while !st.finished() && units < 255 {
                st.code_unit(&mut e, Some(source));
                units += 1;
                if e.len() >= (sent / 5).max(200) {
                    break;
                }
            }
            let mut p = vec![units];
            p.extend(e.finish());
            sent += p.len();
            packets.push(p);
        }
        packets
    }

    pub fn decoder(info: TextureInfo) -> Result<Self, String> {
        let ok = (1..=16384).contains(&info.width) && (1..=16384).contains(&info.height)
            && (3..=4).contains(&info.planes) && info.top < 40 && info.floor <= info.top
            && info.levels == levels_for(info.width as usize, info.height as usize);
        if ok { Ok(Self::empty(info)) } else { Err("Corrupt compressed file (invalid texture)".into()) }
    }

    /// `old` for files up to version 2.
    pub fn decode_packet(&mut self, data: &[u8], old: bool) -> Result<(), String> {
        let (&units, rest) = data.split_first().ok_or("Corrupt compressed file (empty texture packet)")?;
        let mut d = BinaryDecoder::with_steady(rest, old);
        for _ in 0..units {
            self.code_unit(&mut d, None);
            if d.overrun() {
                return Err("Corrupt compressed file (texture packet too short)".into());
            }
        }
        Ok(())
    }

    /// Current image as RGBA, no larger than `max_size` and no larger than the detail
    /// received so far justifies. Returns `(width, height, pixels)`.
    pub fn to_rgba(&self, max_size: u32) -> (u32, u32, Vec<u8>) {
        let (w, h) = (self.info.width as usize, self.info.height as usize);
        let mut skip = (self.finest.min(self.info.levels + 1) - 1).min(self.info.levels);
        while skip < self.info.levels && low(w.max(h), skip) > max_size as usize {
            skip += 1;
        }
        let (ow, oh) = (low(w, skip), low(h, skip));
        let (mut line, mut tmp) = (vec![0; ow.max(oh)], Vec::new());
        let planes: Vec<Vec<i32>> = (0..self.info.planes as usize)
            .map(|p| {
                let mut c = Vec::with_capacity(ow * oh);
                for y in 0..oh {
                    c.extend((0..ow).map(|x| {
                        let (v, k) = (self.coef[p][y * w + x], self.known[p][y * w + x]);
                        // Middle of the interval still possible for the coefficient.
                        if k > 1 { v + v.signum() * (1 << (k - 2)) } else { v }
                    }));
                }
                for l in (skip..self.info.levels).rev() {
                    let (lw, lh) = (low(w, l), low(h, l));
                    vertical(&mut c, ow, lw, lh, true, &mut tmp);
                    for y in 0..lh {
                        inverse_line(&mut c[y * ow..y * ow + lw], &mut line);
                    }
                }
                c
            })
            .collect();
        let mut out = Vec::with_capacity(ow * oh * 4);
        for i in 0..ow * oh {
            let (y, co, cg) = (planes[0][i] + 128, planes[1][i], planes[2][i]);
            let t = y - (cg >> 1);
            let g = cg + t;
            let b = t - (co >> 1);
            let a = planes.get(3).map_or(255, |p| (p[i] + 128).clamp(0, 255));
            out.extend([(b + co).clamp(0, 255) as u8, g.clamp(0, 255) as u8, b.clamp(0, 255) as u8, a as u8]);
        }
        (ow as u32, oh as u32, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{rngs::StdRng, Rng, SeedableRng};

    fn image(w: usize, h: usize, seed: u64, alpha: bool) -> Vec<u8> {
        let mut r = StdRng::seed_from_u64(seed);
        (0..w * h)
            .flat_map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let n: i32 = r.gen_range(-6..=6);
                let v = |f: f32| (128.0 + 100.0 * (x * f).sin() * (y * f * 0.7).cos()) as i32;
                let edge = if x > y { 40 } else { 0 };
                [v(0.05) + n + edge, v(0.09) + n, v(0.03) - edge, if alpha { v(0.02) } else { 255 }].map(|v| v.clamp(0, 255) as u8)
            })
            .collect()
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let e: f64 = a.iter().zip(b).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>() / a.len() as f64;
        10.0 * (255.0f64.powi(2) / e.max(1e-9)).log10()
    }

    #[test]
    fn lossless_for_any_size() {
        for (i, (w, h)) in [(1, 1), (1, 9), (7, 1), (2, 3), (17, 33), (64, 64), (100, 37), (129, 255)].into_iter().enumerate() {
            for alpha in [false, true] {
                let img = image(w, h, i as u64, alpha);
                let s = TextureState::from_rgba(w as u32, h as u32, &img, 0).unwrap();
                let packets = TextureState::encode(&s);
                let mut d = TextureState::decoder(s.info).unwrap();
                packets.iter().for_each(|p| d.decode_packet(p, false).unwrap());
                assert!(d.finished());
                let (ow, oh, out) = d.to_rgba(u32::MAX);
                assert_eq!((ow as usize, oh as usize), (w, h));
                assert!(out == img, "{w}x{h} alpha={alpha}");
            }
        }
    }

    #[test]
    fn quality_grows_with_each_packet() {
        let (w, h) = (256, 256);
        let img = image(w, h, 3, false);
        let s = TextureState::from_rgba(w as u32, h as u32, &img, 0).unwrap();
        let packets = TextureState::encode(&s);
        let mut d = TextureState::decoder(s.info).unwrap();
        let (mut last, mut total) = (0.0, 0);
        for p in &packets {
            d.decode_packet(p, false).unwrap();
            total += p.len();
            let (ow, oh, out) = d.to_rgba(u32::MAX);
            if (ow as usize, oh as usize) != (w, h) {
                continue;
            }
            let q = psnr(&img, &out);
            assert!(q > last - 0.5, "quality dropped from {last} to {q}");
            last = q;
        }
        assert!(packets.len() > 5 && last > 90.0);
        assert!(total < w * h * 3 * 3 / 4);
    }
}
