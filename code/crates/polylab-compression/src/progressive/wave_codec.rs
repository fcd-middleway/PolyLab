//! Coding of a decimation wave, as seen from the coarse mesh.
//!
//! The same functions run in the encoder and in the decoder (see [`Coder`]). The encoder
//! rebuilds the mesh from `M0` exactly as the decoder will, with the decoder's own vertex
//! numbering, and looks up in [`Truth`] what the next decision must be. Every prediction
//! and context therefore uses only what the decoder already knows.
//!
//! For each wave:
//! 1. a spanning tree is walked from the first vertex of each component; one bit per vertex
//!    says whether it splits. Neighbours of a splitting vertex cannot split: no bit is sent.
//! 2. for each splitting vertex, in that order: geometry, connectivity, then texture.

use super::mesh::*;
use super::simplify::{Contraction, FaceRecord, Side, Wave};
use crate::entropy::binary::{Coder, IntModel, Prob};
use smallvec::SmallVec;

/// Adaptive contexts, kept from one wave to the next. One set per kind of information.
#[derive(Clone)]
pub struct Model {
    split: Vec<Prob>,
    geometry: Vec<IntModel>,
    link_both: Vec<Prob>,
    link_side: Vec<Prob>,
    face_side: Vec<Prob>,
    tri_count: Vec<Prob>,
    tri_turn: Vec<Prob>,
    tri_material: Prob,
    uv_split: Vec<Prob>,
    uv_delta: Vec<IntModel>,
    uv_escape: Prob,
    uv_fix: Vec<Prob>,
    uv_pick: Vec<Prob>,
    uv_new: Vec<IntModel>,
    uv_size: UvSize,
}

impl Default for Model {
    fn default() -> Self {
        let p = |n| vec![Prob::default(); n];
        Self {
            split: p(16 * 4),
            geometry: vec![IntModel::default(); 3 * 24],
            link_both: p(9 * 8 * 3),
            link_side: p(9 * 8),
            face_side: p(4 * 16),
            tri_count: p(3 * 4),
            tri_turn: p(3),
            tri_material: Prob::default(),
            uv_split: p(3 * 3 * 3),
            uv_delta: vec![IntModel::default(); 3 * 2 * UvSize::BINS],
            uv_escape: Prob::default(),
            uv_fix: p(2),
            uv_pick: p((3 + 3 * 3 * 3 * 2) * 5),
            uv_new: vec![IntModel::default(); 2 * 2 * UvSize::BINS],
            uv_size: UvSize::default(),
        }
    }
}

/// What the triangles coded so far tell about texture coordinates: length compared with 3D, and
/// which side they show.
#[derive(Clone, Copy, Debug, Default)]
struct UvSize {
    texture: f64,
    space: f64,
    front: f64,
}

impl UvSize {
    const BINS: usize = 20;
    /// Number of bits of the texture length expected for a 3D length.
    fn bin(&self, length: f64) -> usize {
        if self.space <= 0.0 {
            return Self::BINS - 1;
        }
        let l = (self.texture / self.space * length).min(1e9) as u32;
        (32 - l.leading_zeros() as usize).min(Self::BINS - 2)
    }
    /// Learns from a triangle, given its corners in the direction of the face.
    fn learn(&mut self, p: [V3; 3], uv: [Uv; 3]) {
        // Recent triangles count more.
        const FADE: f64 = 0.99;
        let (mut texture, mut space) = (0.0, 0.0);
        for i in 0..3 {
            let (j, e) = ((i + 1) % 3, vsub3(p[(i + 1) % 3], p[i]));
            let t = uv_sub(uv[j], uv[i]);
            texture += (t[0] * t[0] + t[1] * t[1]).sqrt();
            space += dot(e, e).sqrt();
        }
        self.texture = self.texture * FADE + texture;
        self.space = self.space * FADE + space;
        self.front = self.front * FADE + uv_area(&uv).signum();
    }
}

fn vsub3(a: V3, b: V3) -> V3 {
    std::array::from_fn(|k| a[k] - b[k])
}
fn uv_sub(a: Uv, b: Uv) -> [f64; 2] {
    std::array::from_fn(|k| a[k] as f64 - b[k] as f64)
}
/// Twice the signed area of a polygon in the texture.
fn uv_area(uv: &[Uv]) -> f64 {
    (1..uv.len() - 1).map(|i| {
        let (a, b) = (uv_sub(uv[i], uv[0]), uv_sub(uv[i + 1], uv[0]));
        a[0] * b[1] - a[1] * b[0]
    }).sum()
}

/// Texture value of the third corner of a triangle, knowing two of them: the triangle is
/// supposed to have the same shape in the texture. `side` is 1 or -1.
fn third_uv([a, b, c]: [V3; 3], ua: Uv, ub: Uv, side: f64) -> Uv {
    let (e, f) = (vsub3(b, a), vsub3(c, a));
    let l = dot(e, e);
    if l <= 0.0 {
        return ua;
    }
    let along = dot(e, f) / l;
    let n = cross(e, f);
    let across = side * dot(n, n).sqrt() / l;
    let t = uv_sub(ub, ua);
    let limit = (1 << 24) as f64;
    [
        (ua[0] as f64 + along * t[0] - across * t[1]).round().clamp(-limit, limit) as i32,
        (ua[1] as f64 + along * t[1] + across * t[0]).round().clamp(-limit, limit) as i32,
    ]
}

/// What the bits of a wave describe: which vertices are split, positions, edges and faces,
/// texture coordinates.
const SELECTION: usize = 0;
const GEOMETRY: usize = 1;
const CONNECTIVITY: usize = 2;
const TEXCOORDS: usize = 3;

/// Per-stream constants.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shape {
    pub has_uv: bool,
    pub num_materials: u32,
    /// Bits of a texture coordinate.
    pub uv_bits: u32,
    /// Up to version 2 of the format, the texture coordinates of new triangles were not predicted.
    pub old: bool,
}

/// Encoder only: links the decoder's numbering to the encoder's records.
pub struct Truth<'a> {
    /// Mesh left by `decimate`; its dead faces still hold their last corners.
    pub source: &'a CodecMesh,
    pub vert_to_source: Vec<u32>,
    pub vert_from_source: Vec<u32>,
    pub face_to_source: Vec<u32>,
    pub wave: Option<&'a Wave>,
    /// Record of each source vertex in the current wave.
    pub record_of: Vec<u32>,
}

pub const NONE: u32 = u32::MAX;

impl<'a> Truth<'a> {
    fn splits(&self, v: u32) -> bool {
        self.record_of[self.vert_to_source[v as usize] as usize] != NONE
    }
    fn record(&self, v: u32) -> Option<Contraction> {
        let r = self.record_of[self.vert_to_source[v as usize] as usize];
        self.wave.filter(|_| r != NONE).map(|w| w.get(r as usize))
    }
    /// Sets the records that the next calls use.
    pub fn start(&mut self, wave: &'a Wave) {
        if let Some(w) = self.wave {
            w.index.iter().for_each(|r| self.record_of[r.0 as usize] = NONE);
        }
        wave.index.iter().enumerate().for_each(|(i, r)| self.record_of[r.0 as usize] = i as u32);
        self.wave = Some(wave);
    }
}

/// Reusable buffers.
#[derive(Clone, Default)]
pub struct WaveScratch {
    state: Vec<u8>,
    queued: Vec<bool>,
    queue: Vec<u32>,
    /// Vertices to split, in order.
    pub splits: Vec<u32>,
}

fn corrupt<T>() -> Result<T, String> {
    Err("Corrupt compressed file (inconsistent mesh data)".into())
}

/// Codes a wave and applies it to `m`. `seeds` is the number of vertices of the base mesh.
pub fn code_wave<C: Coder>(
    c: &mut C,
    m: &mut CodecMesh,
    model: &mut Model,
    shape: Shape,
    seeds: usize,
    mut truth: Option<&mut Truth>,
    s: &mut WaveScratch,
) -> Result<usize, String> {
    c.part(SELECTION);
    code_tree(c, m, model, seeds, truth.as_deref(), s);
    for i in 0..s.splits.len() {
        code_split(c, m, model, shape, s.splits[i], truth.as_deref_mut())?;
    }
    Ok(s.splits.len())
}

/// First part of a wave: walks the spanning trees to find the vertices to split.
pub fn code_tree<C: Coder>(c: &mut C, m: &CodecMesh, model: &mut Model, seeds: usize, truth: Option<&Truth>, s: &mut WaveScratch) {
    let n = m.verts.len();
    s.state.clear();
    s.state.resize(n, 0); // 0 = unknown, 1 = does not split, 2 = splits
    s.queued.clear();
    s.queued.resize(n, false);
    s.queue.clear();
    s.splits.clear();
    for seed in 0..seeds {
        if s.queued[seed] {
            continue;
        }
        s.queued[seed] = true;
        s.queue.push(seed as u32);
        let mut head = s.queue.len() - 1;
        while head < s.queue.len() {
            let v = s.queue[head];
            head += 1;
            let vert = &m.verts[v as usize];
            let (mut known, mut implicit) = (0, false);
            for &w in &vert.nbrs {
                match s.state[w as usize] {
                    1 => known += 1,
                    2 => implicit = true,
                    _ => {}
                }
                if !s.queued[w as usize] {
                    s.queued[w as usize] = true;
                    s.queue.push(w);
                }
            }
            let split = !implicit && {
                let t = truth.as_ref().is_some_and(|t| t.splits(v));
                c.bit(&mut model.split[vert.nbrs.len().min(15) * 4 + known.min(3)], t)
            };
            debug_assert!(!(implicit && truth.as_ref().is_some_and(|t| t.splits(v))));
            s.state[v as usize] = 1 + split as u8;
            if split {
                s.splits.push(v);
            }
        }
    }
}

type V3 = [f64; 3];
fn vsub(a: Pos, b: Pos) -> V3 {
    std::array::from_fn(|k| (a[k] - b[k]) as f64)
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Integer rotation by the angle whose cosine and sine are `(c, s)`, exactly invertible:
/// a quarter-turn part done by swaps, then three shears with rounding (lifting).
#[derive(Clone, Copy)]
struct Turn {
    quarter: u8,
    shear: f64,
    sin: f64,
}

impl Turn {
    fn new(c: f64, s: f64) -> Self {
        let l = (c * c + s * s).sqrt();
        if l < 1e-9 {
            return Turn { quarter: 0, shear: 0.0, sin: 0.0 };
        }
        let (c, s) = (c / l, s / l);
        let (quarter, c, s) = if c >= s.abs() {
            (0, c, s)
        } else if s >= c.abs() {
            (1, s, -c)
        } else if -c >= s.abs() {
            (2, -c, -s)
        } else {
            (3, -s, c)
        };
        Turn { quarter, shear: -s / (1.0 + c), sin: s }
    }
    fn apply(self, x: &mut i32, y: &mut i32) {
        (*x, *y) = match self.quarter {
            0 => (*x, *y),
            1 => (-*y, *x),
            2 => (-*x, -*y),
            _ => (*y, -*x),
        };
        let r = |v: f64| v.round() as i32;
        *x += r(*y as f64 * self.shear);
        *y += r(*x as f64 * self.sin);
        *x += r(*y as f64 * self.shear);
    }
    fn undo(self, x: &mut i32, y: &mut i32) {
        let r = |v: f64| v.round() as i32;
        *x -= r(*y as f64 * self.shear);
        *y -= r(*x as f64 * self.sin);
        *x -= r(*y as f64 * self.shear);
        (*x, *y) = match self.quarter {
            0 => (*x, *y),
            1 => (*y, -*x),
            2 => (-*x, -*y),
            _ => (-*y, *x),
        };
    }
}

/// Local frame at a vertex: z along the mean normal, x along the longest incident edge
/// (projected). Expressed as three exactly invertible integer rotations.
struct Frame {
    turns: [Turn; 3],
    scale: usize,
}

impl Frame {
    fn new(m: &CodecMesh, s: u32) -> Self {
        let v = &m.verts[s as usize];
        let mut normal = [0.0; 3];
        for &f in &v.faces {
            let f = &m.faces[f as usize];
            let (i, n) = (f.index_of(s).unwrap(), f.corners.len());
            let a = vsub(m.verts[f.corners[(i + 1) % n].v as usize].pos, v.pos);
            let b = vsub(m.verts[f.corners[(i + n - 1) % n].v as usize].pos, v.pos);
            let c = cross(a, b);
            // Faces may be oriented inconsistently: align each with the running sum.
            let sign = if dot(c, normal) < 0.0 { -1.0 } else { 1.0 };
            (0..3).for_each(|k| normal[k] += sign * c[k]);
        }
        let (mut longest, mut total) = (([0.0; 3], -1.0), 0.0);
        for &w in &v.nbrs {
            let e = vsub(m.verts[w as usize].pos, v.pos);
            let l = dot(e, e);
            total += l.sqrt();
            if l > longest.1 {
                longest = (e, l);
            }
        }
        // Rotate `normal` onto z: around z to cancel y, then in the x-z plane.
        let (nx, ny, nz) = (normal[0], normal[1], normal[2]);
        let r = (nx * nx + ny * ny).sqrt();
        let len = (r * r + nz * nz).sqrt();
        let (c1, s1) = if r > 1e-9 * len.max(1e-300) { (nx / r, -ny / r) } else { (1.0, 0.0) };
        let (c2, s2) = if len > 0.0 { (nz / len, -r / len) } else { (1.0, 0.0) };
        let e = longest.0;
        let (x1, y1) = (c1 * e[0] - s1 * e[1], s1 * e[0] + c1 * e[1]);
        let x2 = c2 * x1 + s2 * e[2];
        let mean = (total / v.nbrs.len().max(1) as f64) as u32;
        Frame {
            turns: [Turn::new(c1, s1), Turn::new(c2, s2), Turn::new(x2, -y1)],
            scale: (32 - mean.leading_zeros()).min(23) as usize,
        }
    }
    fn to_local(&self, mut d: Pos) -> Pos {
        let [x, y, z] = &mut d;
        self.turns[0].apply(x, y);
        self.turns[1].apply(z, x);
        self.turns[2].apply(x, y);
        d
    }
    fn to_world(&self, mut d: Pos) -> Pos {
        let [x, y, z] = &mut d;
        self.turns[2].undo(x, y);
        self.turns[1].undo(z, x);
        self.turns[0].undo(x, y);
        d
    }
}

fn uv_mid_split(mid: Uv, d: Uv) -> (Uv, Uv) {
    let a = std::array::from_fn(|k| (2 * mid[k] + (d[k] & 1) + d[k]) >> 1);
    (a, std::array::from_fn(|k| a[k] - d[k]))
}

/// Predicts the texture displacement that goes with the 3D displacement `d` around `s`, from
/// the faces that show the texture value `uv` at `s`: in each, `d` is written as a
/// combination of the two sides, and the same combination is taken in texture space.
fn predict_uv(m: &CodecMesh, s: u32, uv: Uv, d: V3) -> Uv {
    let p = m.verts[s as usize].pos;
    let (mut sum, mut weight) = ([0.0f64; 2], 0.0f64);
    for &f in &m.verts[s as usize].faces {
        let f = &m.faces[f as usize];
        let (i, n) = (f.index_of(s).unwrap(), f.corners.len());
        if f.corners[i].uv != uv {
            continue;
        }
        let (a, b) = (f.corners[(i + 1) % n], f.corners[(i + n - 1) % n]);
        let (e1, e2) = (vsub(m.verts[a.v as usize].pos, p), vsub(m.verts[b.v as usize].pos, p));
        let (g11, g12, g22) = (dot(e1, e1), dot(e1, e2), dot(e2, e2));
        let det = g11 * g22 - g12 * g12;
        if det <= 1e-6 * g11 * g22 || det <= 0.0 {
            continue;
        }
        let (h1, h2) = (dot(e1, d), dot(e2, d));
        let (x, y) = ((g22 * h1 - g12 * h2) / det, (g11 * h2 - g12 * h1) / det);
        let w = det.sqrt();
        for k in 0..2 {
            sum[k] += w * (x * (a.uv[k] - uv[k]) as f64 + y * (b.uv[k] - uv[k]) as f64);
        }
        weight += w;
    }
    if weight <= 0.0 {
        return [0, 0];
    }
    sum.map(|v| (v / weight).clamp(-1e6, 1e6).round() as i32)
}

/// Index of `target` in `list`, coded in unary; `list.len()` means "not in the list".
fn pick<C: Coder>(c: &mut C, ctx: &mut [Prob], list: &[Uv], target: Uv) -> usize {
    let t = list.iter().position(|&u| u == target).unwrap_or(list.len());
    let mut i = 0;
    while i < list.len() && c.bit(&mut ctx[i.min(4)], t != i) {
        i += 1;
    }
    i
}

fn code_uv<C: Coder>(c: &mut C, model: &mut Model, slot: usize, list: &[Uv], target: Uv) -> Uv {
    let i = pick(c, &mut model.uv_pick[slot * 5..slot * 5 + 5], list, target);
    if i < list.len() {
        return list[i];
    }
    let from = list.first().copied().unwrap_or([0, 0]);
    // The clamp only matters for corrupt files.
    std::array::from_fn(|k| {
        from[k].wrapping_add(c.int(&mut model.uv_new[k], target[k].wrapping_sub(from[k]))).clamp(-(1 << 24), 1 << 24)
    })
}

/// Texture coordinates of the new triangle `s0 s1 w`, placed at `at`. First, which corners reuse a
/// known value; then the others, each predicted from the corners already known. `next` is the
/// area, in the texture, of the face next to this one, and `near` how many of the values listed
/// for each corner come from such faces.
#[allow(clippy::too_many_arguments)]
fn code_triangle_uv<C: Coder>(
    c: &mut C, model: &mut Model, lists: &[SmallVec<[Uv; 8]>; 3], at: [V3; 3], forward: bool, next: Option<f64>, near: [usize; 3], uv_bits: u32, target: [Uv; 3],
) -> [Uv; 3] {
    let mut out = [[0; 2]; 3];
    let mut known = [false; 3];
    // Regions start and end together: each choice depends on the previous one.
    let mut last = 0;
    for (step, i) in [2, 0, 1].into_iter().enumerate() {
        let list = &lists[i];
        let slot = (3 + ((step * 3 + last) * 3 + near[i].min(2)) * 2 + (list.len() > near[i]) as usize) * 5;
        let j = pick(c, &mut model.uv_pick[slot..slot + 5], list, target[i]);
        known[i] = j < list.len();
        if known[i] {
            out[i] = list[j];
        }
        last = if !known[i] { 2 } else { (j > 0) as usize };
    }
    let side = if next.filter(|&a| a != 0.0).unwrap_or(model.uv_size.front) < 0.0 { -1.0 } else { 1.0 };
    let length = |i: usize, j: usize| {
        let e = vsub3(at[i], at[j]);
        dot(e, e).sqrt()
    };
    while let Some(i) = [2, 0, 1].into_iter().find(|&i| !known[i]) {
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let (kind, guess, size) = match (known[j], known[k]) {
            (true, true) => {
                let side = if forward { side } else { -side };
                (0, third_uv([at[j], at[k], at[i]], out[j], out[k], side), length(i, j).min(length(i, k)))
            }
            (true, false) => (1, out[j], length(i, j)),
            (false, true) => (1, out[k], length(i, k)),
            _ => {
                // The first triangle of a region may be anywhere in the texture.
                out[i] = [0, 1].map(|k| c.raw(target[i][k] as u32, uv_bits) as i32);
                known[i] = true;
                continue;
            }
        };
        let slot = (model.uv_size.bin(size) * 2 + kind) * 2;
        out[i] = std::array::from_fn(|k| {
            guess[k].wrapping_add(c.int(&mut model.uv_new[slot + k], target[i][k].wrapping_sub(guess[k]))).clamp(-(1 << 24), 1 << 24)
        });
        known[i] = true;
    }
    let (p, uv) = if forward { (at, out) } else { ([at[1], at[0], at[2]], [out[1], out[0], out[2]]) };
    model.uv_size.learn(p, uv);
    out
}

/// Second part, for one vertex: geometry, connectivity, texture.
pub fn code_split<C: Coder>(
    c: &mut C,
    m: &mut CodecMesh,
    model: &mut Model,
    shape: Shape,
    s: u32,
    truth: Option<&mut Truth>,
) -> Result<(), String> {
    let rec = truth.as_ref().map(|t| t.record(s).unwrap());
    let rec = rec.as_ref();
    let mid = m.verts[s as usize].pos;

    // --- Geometry: one vector, s0 - s1, in the local frame. ---
    c.part(GEOMETRY);
    let frame = Frame::new(m, s);
    let mut swap = false;
    let mut local = [0; 3];
    if let Some(r) = rec {
        local = frame.to_local(sub3(r.pos[0], r.pos[1]));
        // Which end is called s0 is free: choose it so that the vector points forward.
        if local < [0; 3] {
            swap = true;
            local = frame.to_local(sub3(r.pos[1], r.pos[0]));
            // Rounding makes the rotation slightly asymmetric; keep whichever is forward.
            if local < [0; 3] {
                swap = false;
                local = frame.to_local(sub3(r.pos[0], r.pos[1]));
            }
        }
    }
    let g = frame.scale * 3;
    for (k, l) in local.iter_mut().enumerate() {
        *l = c.int(&mut model.geometry[g + k], *l);
    }
    if !C::ENCODING && local.iter().any(|l| l.unsigned_abs() > 1 << 24) {
        return corrupt();
    }
    let d = frame.to_world(local);
    let p0: Pos = std::array::from_fn(|k| (2 * mid[k] + (d[k] & 1) + d[k]) >> 1);
    let p1 = sub3(p0, d);
    if !C::ENCODING && p0.iter().chain(&p1).any(|v| v.unsigned_abs() > 1 << 24) {
        return corrupt();
    }
    let dv = d.map(f64::from);
    // Reads the records with s0 and s1 exchanged when `swap` is set.
    let side_of = |sd: Side| match (swap, sd) {
        (false, x) => x,
        (true, Side::S0) => Side::S1,
        (true, Side::S1) => Side::S0,
        (true, Side::E01) => Side::E10,
        (true, Side::E10) => Side::E01,
    };

    // --- Connectivity: edges. ---
    c.part(CONNECTIVITY);
    let nbrs = m.verts[s as usize].nbrs.clone();
    let faces = m.verts[s as usize].faces.clone();
    let deg = nbrs.len();
    let nbr_index = |v: u32| nbrs.iter().position(|&w| w == v);
    // Ends of each face at `s`, as positions in `nbrs`.
    let mut ends: SmallVec<[(u32, u32); 8]> = SmallVec::new();
    for &f in &faces {
        let f = &m.faces[f as usize];
        let (i, n) = (f.index_of(s).unwrap(), f.corners.len());
        match (nbr_index(f.corners[(i + n - 1) % n].v), nbr_index(f.corners[(i + 1) % n].v)) {
            (Some(p), Some(q)) => ends.push((p as u32, q as u32)),
            _ => return corrupt(),
        }
    }
    let source_code = |truth: &Option<&mut Truth>, w: u32| {
        let (Some(t), Some(r)) = (truth.as_ref(), rec) else { return 0 };
        let sw = t.vert_to_source[w as usize];
        let code = r.links.iter().find(|l| l.0 == sw).unwrap().1;
        if swap && code < 2 { 1 - code } else { code }
    };
    const UNKNOWN: u8 = 3;
    let mut code: SmallVec<[u8; 16]> = SmallVec::from_elem(UNKNOWN, deg);
    // Known codes on the two sides of each neighbour, one bit per value.
    let mut around: SmallVec<[u8; 16]> = SmallVec::from_elem(0, deg);
    let mut both = 0usize;
    let mut order: SmallVec<[u32; 16]> = SmallVec::new();
    let mut seen: SmallVec<[bool; 16]> = SmallVec::from_elem(false, deg);
    let dl = dot(dv, dv).sqrt();
    for start in 0..deg {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        order.push(start as u32);
        // Walk around the vertex from face to face, so that neighbours in the ring follow
        // each other and predict each other.
        while let Some(i) = order.pop() {
            let i = i as usize;
            let e = vsub(m.verts[nbrs[i] as usize].pos, mid);
            let el = dot(e, e).sqrt();
            let cos = if el > 0.0 && dl > 0.0 { dot(e, dv) / (el * dl) } else { 0.0 };
            let bin = (((cos + 1.0) * 4.5) as usize).min(8);
            let ctx = bin * 8 + around[i] as usize;
            let t = source_code(&truth, nbrs[i]);
            code[i] = if c.bit(&mut model.link_both[ctx * 3 + both.min(2)], t == 2) {
                both += 1;
                2
            } else {
                c.bit(&mut model.link_side[ctx], t == 1) as u8
            };
            for &(p, q) in &ends {
                let other = if p as usize == i { q } else if q as usize == i { p } else { continue } as usize;
                around[other] |= 1 << code[i];
                if !seen[other] {
                    seen[other] = true;
                    order.push(other as u32);
                }
            }
        }
    }

    // --- Connectivity: faces, deduced from the edges whenever possible. ---
    let mut sides: SmallVec<[Side; 8]> = SmallVec::new();
    let mut face_recs: SmallVec<[Option<&FaceRecord>; 8]> = SmallVec::new();
    for (k, &f) in faces.iter().enumerate() {
        let fr = truth.as_ref().map(|t| {
            let sf = t.face_to_source[f as usize];
            rec.unwrap().faces.iter().find(|r| r.face == sf).unwrap()
        });
        let t = fr.map_or(Side::S0, |r| side_of(r.side));
        let (cp, cn) = (code[ends[k].0 as usize], code[ends[k].1 as usize]);
        let ctx = (m.faces[f as usize].corners.len() - 3).min(3) * 16;
        let mut choose = |slot: usize, a: Side, b: Side| {
            if c.bit(&mut model.face_side[ctx + slot], t == b) { b } else { a }
        };
        let side = match (cp, cn) {
            (0, 0) => Side::S0,
            (1, 1) => Side::S1,
            (0, 1) => Side::E01,
            (1, 0) => Side::E10,
            (0, 2) => choose(0, Side::S0, Side::E01),
            (2, 0) => choose(0, Side::S0, Side::E10),
            (1, 2) => choose(0, Side::S1, Side::E10),
            (2, 1) => choose(0, Side::S1, Side::E01),
            _ => {
                let expands = matches!(t, Side::E01 | Side::E10);
                let e = c.bit(&mut model.face_side[ctx + 1], expands);
                let (slot, a, b) = if e { (2, Side::E01, Side::E10) } else { (3, Side::S0, Side::S1) };
                if c.bit(&mut model.face_side[ctx + slot], t == b) { b } else { a }
            }
        };
        debug_assert!(fr.is_none() || side == t);
        sides.push(side);
        face_recs.push(fr);
    }

    // --- Texture coordinates of the existing faces. ---
    let mut merged: SmallVec<[(Uv, Uv, Uv); 4]> = SmallVec::new(); // (coarse, at s0, at s1)
    let mut new_uv: SmallVec<[[Uv; 2]; 8]> = SmallVec::new();
    if shape.has_uv {
        c.part(TEXCOORDS);
        let mut values: SmallVec<[Uv; 4]> = SmallVec::new();
        for &f in &faces {
            let f = &m.faces[f as usize];
            let uv = f.corners[f.index_of(s).unwrap()].uv;
            if !values.contains(&uv) {
                values.push(uv);
            }
        }
        for (i, &uv) in values.iter().enumerate() {
            let pair = rec.and_then(|r| r.uv_pairs.iter().find(|p| super::simplify::midpoint(p.0, p.1) == uv))
                .map(|p| if swap { (p.1, p.0) } else { *p });
            // A region with faces on both sides was cut by the split.
            let mut on = [false; 2];
            if !shape.old {
                for (&f, side) in faces.iter().zip(&sides) {
                    let f = &m.faces[f as usize];
                    if f.corners[f.index_of(s).unwrap()].uv == uv {
                        on[0] |= *side != Side::S1;
                        on[1] |= *side != Side::S0;
                    }
                }
            }
            let spread = if on == [true; 2] { 2 } else { on[1] as usize };
            let ctx = (spread * 3 + i.min(2)) * 3 + values.len().min(3) - 1;
            if c.bit(&mut model.uv_split[ctx], pair.is_some()) {
                let guess = predict_uv(m, s, uv, dv);
                let set = values.len().min(3) - 1;
                let slot = if shape.old { 0 } else { model.uv_size.bin(dl) } * 6 + set * 2;
                let mut du = pair.map_or([0; 2], |(a, b)| [a[0] - b[0], a[1] - b[1]]);
                for k in 0..2 {
                    du[k] = guess[k].wrapping_add(c.int(&mut model.uv_delta[slot + k], du[k].wrapping_sub(guess[k])));
                }
                if !C::ENCODING && du.iter().any(|v| v.unsigned_abs() > 1 << 24) {
                    return corrupt();
                }
                let (a, b) = uv_mid_split(uv, du);
                merged.push((uv, a, b));
            } else {
                merged.push((uv, uv, uv));
            }
        }
        // What the rules above give for each corner, and what it should be.
        let mut wrong = false;
        for (k, &f) in faces.iter().enumerate() {
            let f = &m.faces[f as usize];
            let uv = f.corners[f.index_of(s).unwrap()].uv;
            let &(_, a, b) = merged.iter().find(|x| x.0 == uv).unwrap();
            new_uv.push([a, b]);
            if let Some(r) = face_recs[k] {
                let want = if swap { [r.uv[1], r.uv[0]] } else { r.uv };
                wrong |= match sides[k] {
                    Side::S0 => want[0] != a,
                    Side::S1 => want[1] != b,
                    _ => want != [a, b],
                };
            }
        }
        // Rare: seams that end or cross here. Correct the corners one by one.
        if c.bit(&mut model.uv_escape, wrong) {
            let known: SmallVec<[Uv; 8]> = merged.iter().flat_map(|x| [x.1, x.2, x.0]).fold(SmallVec::new(), |mut l, u| {
                if !l.contains(&u) {
                    l.push(u);
                }
                l
            });
            for k in 0..faces.len() {
                let want = face_recs[k].map(|r| if swap { [r.uv[1], r.uv[0]] } else { r.uv });
                for e in 0..2 {
                    if (sides[k] == Side::S0 && e == 1) || (sides[k] == Side::S1 && e == 0) {
                        continue;
                    }
                    let t = want.map_or([0; 2], |w| w[e]);
                    if c.bit(&mut model.uv_fix[e], want.is_some() && t != new_uv[k][e]) {
                        new_uv[k][e] = code_uv(c, model, 2, &known, t);
                    }
                }
            }
        }
    } else {
        new_uv.resize(faces.len(), [[0; 2]; 2]);
    }

    // --- Vanished triangles s0 s1 w: only possible where w is linked to both. ---
    struct NewTri {
        w: u32,
        forward: bool,
        material: u16,
        uv: [Uv; 3],
        source: u32,
    }
    let mut tris: SmallVec<[NewTri; 2]> = SmallVec::new();
    for i in (0..deg).filter(|&i| code[i] == 2) {
        let w = nbrs[i];
        // Triangles to code here, in the encoder.
        let mut todo: SmallVec<[u32; 2]> = SmallVec::new();
        if let (Some(t), Some(r)) = (truth.as_ref(), rec) {
            let sw = t.vert_to_source[w as usize];
            todo.extend(r.removed.iter().copied().filter(|&f| t.source.faces[f as usize].index_of(sw).is_some()));
        }
        // Existing faces along `s w`, with their side and direction.
        let mut along: SmallVec<[(usize, bool); 4]> = SmallVec::new();
        for (k, e) in ends.iter().enumerate() {
            if e.0 as usize == i {
                along.push((k, true)); // goes w -> s
            }
            if e.1 as usize == i {
                along.push((k, false)); // goes s -> w
            }
        }
        // End of the new triangle's edge that an existing face shares: s0 or s1?
        let end_of = |k: usize, incoming: bool| match (sides[k], incoming) {
            (Side::S0, _) | (Side::E01, true) | (Side::E10, false) => 0usize,
            _ => 1,
        };
        let mut n = 0;
        loop {
            c.part(CONNECTIVITY);
            let ctx = n.min(2) * 4 + along.len().min(3);
            if !c.bit(&mut model.tri_count[ctx], n < todo.len()) {
                break;
            }
            if n >= 1 << 16 {
                return corrupt();
            }
            // The triangle s0 s1 w runs w -> s0 and s1 -> w. A well oriented neighbour runs
            // the opposite way along the shared edge.
            let vote = along.first().map(|&(k, incoming)| (end_of(k, incoming) == 0) != incoming);
            let src = todo.get(n).map(|&f| {
                let t = truth.as_ref().unwrap();
                let face = &t.source.faces[f as usize];
                let r = rec.unwrap();
                let (x0, x1) = if swap { (r.s1, r.s0) } else { (r.s0, r.s1) };
                let (i0, i1) = (face.index_of(x0).unwrap(), face.index_of(x1).unwrap());
                let iw = 3 - i0 - i1;
                ((i0 + 1) % 3 == i1, face.material, [face.corners[i0].uv, face.corners[i1].uv, face.corners[iw].uv], f)
            });
            let (fwd, mat, uv, source) = src.unwrap_or((false, 0, [[0; 2]; 3], NONE));
            let guess = vote.unwrap_or(true);
            let turn = c.bit(&mut model.tri_turn[vote.map_or(0, |v| 1 + v as usize)], fwd != guess);
            let forward = guess != turn;
            let near = along.first().map(|&(k, _)| m.faces[faces[k] as usize].material).unwrap_or(0);
            let mut material = near;
            if shape.num_materials > 1 && c.bit(&mut model.tri_material, mat != near) {
                material = c.raw(mat as u32, 16) as u16;
                if material as u32 >= shape.num_materials {
                    return corrupt();
                }
            }
            let mut out = [[0; 2]; 3];
            if shape.has_uv {
                c.part(TEXCOORDS);
                // Candidates: the faces across the shared edges first, then anything known.
                let mut lists: [SmallVec<[Uv; 8]>; 3] = Default::default();
                let mut add = |l: usize, u: Uv| {
                    if !lists[l].contains(&u) {
                        lists[l].push(u);
                    }
                };
                for &(k, incoming) in &along {
                    let end = end_of(k, incoming);
                    let f = &m.faces[faces[k] as usize];
                    add(2, f.corners[f.index_of(w).unwrap()].uv);
                    add(end, new_uv[k][end]);
                    // The other end of the same region, when its values were merged.
                    let uv = f.corners[f.index_of(s).unwrap()].uv;
                    if let Some(x) = merged.iter().find(|x| x.0 == uv) {
                        add(1 - end, if end == 0 { x.2 } else { x.1 });
                    }
                }
                // How many values the neighbouring faces suggest.
                let near = lists.each_ref().map(|l| l.len());
                let mut add = |l: usize, u: Uv| {
                    if !lists[l].contains(&u) {
                        lists[l].push(u);
                    }
                };
                for x in &merged {
                    add(0, x.1);
                    add(1, x.2);
                }
                for &f in &m.verts[w as usize].faces {
                    let f = &m.faces[f as usize];
                    add(2, f.corners[f.index_of(w).unwrap()].uv);
                }
                if shape.old {
                    out[2] = code_uv(c, model, 0, &lists[2], uv[2]);
                    out[0] = code_uv(c, model, 1, &lists[0], uv[0]);
                    out[1] = code_uv(c, model, 1, &lists[1], uv[1]);
                } else {
                    let at = [p0, p1, m.verts[w as usize].pos].map(|p| p.map(f64::from));
                    // Which side of the texture the region shows, from the face next to this one.
                    let next = along.first().map(|&(k, _)| {
                        let uv: SmallVec<[Uv; 8]> = m.faces[faces[k] as usize].corners.iter().map(|c| c.uv).collect();
                        uv_area(&uv)
                    });
                    out = code_triangle_uv(c, model, &lists, at, forward, next, near, shape.uv_bits, uv);
                }
            }
            tris.push(NewTri { w, forward, material, uv: out, source });
            n += 1;
        }
    }

    // --- Apply. `s` becomes s0; s1 is a new vertex. ---
    let s1 = m.add_vertex(p1);
    m.verts[s as usize].pos = p0;
    m.verts[s as usize].nbrs.clear();
    m.verts[s as usize].faces.clear();
    for (i, &w) in nbrs.iter().enumerate() {
        match code[i] {
            0 => m.verts[s as usize].nbrs.push(w),
            1 => {
                m.verts[s1 as usize].nbrs.push(w);
                let l = &mut m.verts[w as usize].nbrs;
                let j = l.iter().position(|&x| x == s).unwrap();
                l[j] = s1;
            }
            _ => {
                m.verts[s as usize].nbrs.push(w);
                m.verts[s1 as usize].nbrs.push(w);
                m.verts[w as usize].nbrs.push(s1);
                m.num_edges += 1;
            }
        }
    }
    m.verts[s as usize].nbrs.push(s1);
    m.verts[s1 as usize].nbrs.push(s);
    m.num_edges += 1;
    for (k, &f) in faces.iter().enumerate() {
        let corners = &mut m.faces[f as usize].corners;
        let i = corners.iter().position(|x| x.v == s).unwrap();
        let (a, b) = (Corner { v: s, uv: new_uv[k][0] }, Corner { v: s1, uv: new_uv[k][1] });
        match sides[k] {
            Side::S0 => corners[i] = a,
            Side::S1 => corners[i] = b,
            Side::E01 => {
                corners[i] = a;
                corners.insert(i + 1, b);
            }
            Side::E10 => {
                corners[i] = b;
                corners.insert(i + 1, a);
            }
        }
        if sides[k] != Side::S1 {
            m.verts[s as usize].faces.push(f);
        }
        if sides[k] != Side::S0 {
            m.verts[s1 as usize].faces.push(f);
        }
    }
    let first_new = tris.len();
    let mut sources: SmallVec<[u32; 2]> = SmallVec::with_capacity(first_new);
    for t in tris {
        let (a, b, w) = (Corner { v: s, uv: t.uv[0] }, Corner { v: s1, uv: t.uv[1] }, Corner { v: t.w, uv: t.uv[2] });
        let corners: Corners = if t.forward { SmallVec::from_slice(&[a, b, w]) } else { SmallVec::from_slice(&[b, a, w]) };
        m.add_face(corners, t.material);
        sources.push(t.source);
    }
    if let (Some(t), Some(r)) = (truth, rec) {
        let (x0, x1) = if swap { (r.s1, r.s0) } else { (r.s0, r.s1) };
        t.vert_to_source[s as usize] = x0;
        t.vert_from_source[x0 as usize] = s;
        t.vert_to_source.push(x1);
        t.vert_from_source[x1 as usize] = s1;
        t.face_to_source.extend(sources);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_rotation_is_exactly_invertible() {
        for a in 0..360 {
            let (sin, cos) = (a as f64).to_radians().sin_cos();
            let t = Turn::new(cos, sin);
            for (x, y) in [(5, 0), (-3, 7), (1000, -999), (0, 0), (-1, -1)] {
                let (mut u, mut v) = (x, y);
                t.apply(&mut u, &mut v);
                let (ex, ey) = (cos * x as f64 - sin * y as f64, sin * x as f64 + cos * y as f64);
                assert!((u as f64 - ex).abs() < 2.0 && (v as f64 - ey).abs() < 2.0, "{a}: {u},{v} vs {ex},{ey}");
                t.undo(&mut u, &mut v);
                assert_eq!((u, v), (x, y));
            }
        }
    }

    #[test]
    fn frame_sends_the_normal_to_z_and_the_longest_edge_to_x() {
        let mut m = CodecMesh::default();
        let o = m.add_vertex([0, 0, 0]);
        // Plane spanned by (3, 1, 2) and (-1, 2, 1).
        let a = m.add_vertex([3000, 1000, 2000]);
        let b = m.add_vertex([-1000, 2000, 1000]);
        for (x, y) in [(o, a), (a, b), (b, o)] {
            m.add_edge(x, y);
        }
        m.add_face([o, a, b].iter().map(|&v| Corner { v, uv: [0, 0] }).collect(), 0);
        let f = Frame::new(&m, o);
        let (la, lb) = (f.to_local([3000, 1000, 2000]), f.to_local([-1000, 2000, 1000]));
        assert!(la[1].abs() < 5 && la[2].abs() < 5 && la[0] > 3700, "{la:?}");
        assert!(lb[2].abs() < 5, "{lb:?}");
        assert_eq!(f.to_world(la), [3000, 1000, 2000]);
    }
}
