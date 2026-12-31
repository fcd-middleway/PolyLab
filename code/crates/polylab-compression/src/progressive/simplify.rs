//! Encoder side of the simplification: edge contraction and decimation waves.

use super::mesh::*;
use super::metrics::{Metric, Weigher};
use smallvec::SmallVec;

/// Where a corner of the merged vertex `s` goes when `s` is split again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The corner belongs to `s0`.
    S0,
    /// The corner belongs to `s1`.
    S1,
    /// The face used the contracted edge: the corner becomes the two corners `s0, s1`.
    E01,
    /// Same, in the order `s1, s0`.
    E10,
}

#[derive(Clone, Debug)]
pub struct FaceRecord {
    pub face: u32,
    pub side: Side,
    /// Texture coordinates before the contraction, at `s0` and at `s1` (when it has them).
    pub uv: [Uv; 2],
}

/// Everything needed to undo one contraction. `s0` survives as the merged vertex.
#[derive(Clone, Debug)]
pub struct Contraction {
    pub s0: u32,
    pub s1: u32,
    pub pos: [Pos; 2],
    /// Neighbours of the merged vertex: 0 = linked to `s0`, 1 = to `s1`, 2 = to both.
    pub links: SmallVec<[(u32, u8); 8]>,
    pub faces: SmallVec<[FaceRecord; 8]>,
    /// Triangles `s0 s1 w` that vanished. Their corners are left untouched in the mesh.
    pub removed: SmallVec<[u32; 2]>,
    /// Matched texture coordinates `(at s0, at s1)`, replaced by their midpoint.
    pub uv_pairs: SmallVec<[(Uv, Uv); 2]>,
}

pub fn midpoint<const N: usize>(a: [i32; N], b: [i32; N]) -> [i32; N] {
    std::array::from_fn(|k| (a[k] + b[k]) >> 1)
}

impl CodecMesh {
    /// A contraction is impossible while some face touches both end points without using
    /// the edge between them: that face would visit the merged vertex twice.
    pub fn can_contract(&self, s0: u32, s1: u32) -> bool {
        self.verts[s0 as usize].faces.iter().all(|&f| {
            let f = &self.faces[f as usize];
            f.index_of(s1).is_none() || f.uses_edge(s0, s1)
        })
    }

    /// Figure 3.8 (a): a triangle on the edge lies between two faces that would then cover
    /// each other. The codec can undo it, but it makes surfaces that no longer look right.
    pub fn folds_faces(&self, s0: u32, s1: u32) -> bool {
        self.verts[s0 as usize].faces.iter().map(|&f| &self.faces[f as usize])
            .filter(|f| f.index_of(s1).is_none() && f.corners.len() == 3)
            .any(|f| {
                let i = f.index_of(s0).unwrap();
                let (u, w) = (f.corners[(i + 1) % 3].v, f.corners[(i + 2) % 3].v);
                self.verts[s1 as usize].faces.iter().any(|&g| {
                    let g = &self.faces[g as usize];
                    g.corners.len() == 3 && g.index_of(u).is_some() && g.index_of(w).is_some()
                })
            })
    }

    /// Texture coordinates to merge (matched corners of the thesis, section 3.4): the pairs
    /// seen by the faces along the edge. When the region is folded onto itself (figure 3.5),
    /// one end shows two values for the same value at the other end: none of them is matched.
    pub fn uv_pairs(&self, s0: u32, s1: u32) -> SmallVec<[(Uv, Uv); 2]> {
        let mut pairs: SmallVec<[(Uv, Uv); 2]> = SmallVec::new();
        for &f in &self.verts[s0 as usize].faces {
            let f = &self.faces[f as usize];
            if let (Some(i), Some(j)) = (f.index_of(s0), f.index_of(s1)) {
                let pair = (f.corners[i].uv, f.corners[j].uv);
                if !pairs.contains(&pair) {
                    pairs.push(pair);
                }
            }
        }
        if pairs.len() > 1 {
            let all = pairs.clone();
            pairs.retain(|p| all.iter().filter(|q| q.0 == p.0 || q.1 == p.1).count() == 1);
        }
        pairs
    }

    /// Contracts the edge `s0 s1` into its midpoint.
    pub fn contract(&mut self, s0: u32, s1: u32) -> Contraction {
        let pos = [self.verts[s0 as usize].pos, self.verts[s1 as usize].pos];
        let uv_pairs = self.uv_pairs(s0, s1);
        let at0 = |a: Uv| uv_pairs.iter().find(|p| p.0 == a).map_or(a, |p| midpoint(p.0, p.1));
        let at1 = |b: Uv| uv_pairs.iter().find(|p| p.1 == b).map_or(b, |p| midpoint(p.0, p.1));

        let mut faces = SmallVec::new();
        let mut removed = SmallVec::new();
        let f0 = std::mem::take(&mut self.verts[s0 as usize].faces);
        let f1 = std::mem::take(&mut self.verts[s1 as usize].faces);
        let mut kept: SmallVec<[u32; 8]> = SmallVec::new();
        for &f in &f0 {
            let face = &mut self.faces[f as usize];
            let i = face.index_of(s0).unwrap();
            let a = face.corners[i].uv;
            let Some(j) = face.index_of(s1) else {
                face.corners[i].uv = at0(a);
                faces.push(FaceRecord { face: f, side: Side::S0, uv: [a; 2] });
                kept.push(f);
                continue;
            };
            if face.corners.len() == 3 {
                face.alive = false;
                self.num_faces -= 1;
                let w = face.corners[3 - i - j].v;
                self.verts[w as usize].faces.retain(|g| *g != f);
                removed.push(f);
                continue;
            }
            let b = face.corners[j].uv;
            let side = if (i + 1) % face.corners.len() == j { Side::E01 } else { Side::E10 };
            face.corners[i].uv = at0(a);
            face.corners.remove(j);
            faces.push(FaceRecord { face: f, side, uv: [a, b] });
            kept.push(f);
        }
        for &f in &f1 {
            let face = &mut self.faces[f as usize];
            // Faces along the edge were handled above and no longer contain `s1`.
            let Some(i) = face.index_of(s1).filter(|_| face.alive) else { continue };
            let b = face.corners[i].uv;
            face.corners[i] = Corner { v: s0, uv: at1(b) };
            faces.push(FaceRecord { face: f, side: Side::S1, uv: [b; 2] });
            kept.push(f);
        }

        let n0 = std::mem::take(&mut self.verts[s0 as usize].nbrs);
        let n1 = std::mem::take(&mut self.verts[s1 as usize].nbrs);
        let mut links: SmallVec<[(u32, u8); 8]> = SmallVec::new();
        for &w in n0.iter().filter(|&&w| w != s1) {
            links.push((w, if n1.contains(&w) { 2 } else { 0 }));
        }
        for &w in n1.iter().filter(|&&w| w != s0) {
            let l = &mut self.verts[w as usize].nbrs;
            let i = l.iter().position(|&x| x == s1).unwrap();
            if n0.contains(&w) {
                l.remove(i);
                self.num_edges -= 1;
            } else {
                l[i] = s0;
                links.push((w, 1));
            }
        }
        self.num_edges -= 1;
        self.num_verts -= 1;
        self.verts[s1 as usize].alive = false;
        let v = &mut self.verts[s0 as usize];
        v.pos = midpoint(pos[0], pos[1]);
        v.faces = kept;
        v.nbrs = links.iter().map(|l| l.0).collect();
        Contraction { s0, s1, pos, links, faces, removed, uv_pairs }
    }
}

/// The contractions of a wave, written compactly: large meshes have millions of them, and they
/// are all needed until the end of the simplification.
#[derive(Clone, Debug, Default)]
pub struct Wave {
    /// Merged vertex of each contraction, and where its record starts in `bytes`.
    pub index: Vec<(u32, u32)>,
    bytes: Vec<u8>,
}

impl Wave {
    pub fn len(&self) -> usize {
        self.index.len()
    }
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    fn put(&mut self, mut v: u32) {
        while v >= 128 {
            self.bytes.push(v as u8 | 128);
            v >>= 7;
        }
        self.bytes.push(v as u8);
    }
    fn put_signed(&mut self, v: i32) {
        self.put(((v << 1) ^ (v >> 31)) as u32);
    }

    pub fn push(&mut self, c: &Contraction) {
        self.index.push((c.s0, u32::try_from(self.bytes.len()).expect("a wave holds less than 4 GB")));
        // Numbers are close to each other when neighbours are.
        self.put_signed(c.s1.wrapping_sub(c.s0) as i32);
        for k in 0..3 {
            self.put_signed(c.pos[0][k]);
            self.put_signed(c.pos[1][k].wrapping_sub(c.pos[0][k]));
        }
        self.put(c.links.len() as u32);
        for &(v, code) in &c.links {
            self.put_signed(v.wrapping_sub(c.s0) as i32);
            self.bytes.push(code);
        }
        self.put(c.faces.len() as u32);
        let mut last = (0, [[0; 2]; 2]);
        for r in &c.faces {
            self.put_signed(r.face.wrapping_sub(last.0) as i32);
            let same = r.uv == last.1;
            self.bytes.push(r.side as u8 | (same as u8) << 2);
            if !same {
                r.uv.iter().flatten().for_each(|&t| self.put_signed(t));
            }
            last = (r.face, r.uv);
        }
        self.put(c.removed.len() as u32);
        c.removed.iter().for_each(|&f| self.put_signed(f.wrapping_sub(last.0) as i32));
        self.put(c.uv_pairs.len() as u32);
        c.uv_pairs.iter().flat_map(|p| [p.0, p.1]).flatten().for_each(|t| self.put_signed(t));
    }

    pub fn get(&self, i: usize) -> Contraction {
        let (s0, start) = self.index[i];
        let mut b = &self.bytes[start as usize..];
        fn byte(b: &mut &[u8]) -> u8 {
            let v = b[0];
            *b = &b[1..];
            v
        }
        fn get(b: &mut &[u8]) -> u32 {
            let (mut v, mut shift) = (0, 0);
            loop {
                let x = byte(b);
                v |= ((x & 127) as u32) << shift;
                if x < 128 {
                    return v;
                }
                shift += 7;
            }
        }
        fn signed(b: &mut &[u8]) -> i32 {
            let v = get(b);
            (v >> 1) as i32 ^ -((v & 1) as i32)
        }
        let near = |from: u32, d: i32| from.wrapping_add(d as u32);
        let s1 = near(s0, signed(&mut b));
        let mut pos = [[0; 3]; 2];
        for k in 0..3 {
            pos[0][k] = signed(&mut b);
            pos[1][k] = pos[0][k].wrapping_add(signed(&mut b));
        }
        let links = (0..get(&mut b)).map(|_| (near(s0, signed(&mut b)), byte(&mut b))).collect();
        let mut last = (0, [[0; 2]; 2]);
        let faces = (0..get(&mut b)).map(|_| {
            let face = near(last.0, signed(&mut b));
            let flags = byte(&mut b);
            let uv = if flags & 4 != 0 { last.1 } else { std::array::from_fn(|_| std::array::from_fn(|_| signed(&mut b))) };
            last = (face, uv);
            FaceRecord { face, side: [Side::S0, Side::S1, Side::E01, Side::E10][(flags & 3) as usize], uv }
        }).collect();
        let removed = (0..get(&mut b)).map(|_| near(last.0, signed(&mut b))).collect();
        let n = get(&mut b);
        let mut uv = || -> Uv { std::array::from_fn(|_| signed(&mut b)) };
        let uv_pairs = (0..n).map(|_| (uv(), uv())).collect();
        Contraction { s0, s1, pos, links, faces, removed, uv_pairs }
    }
}

/// How many contractions a wave performs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WaveSize {
    /// Contract while the weight stays under the mean weight of the queue at the start of the
    /// wave, times this factor (1 in the thesis).
    Dynamic(f32),
    /// Contract everything the independence rule allows.
    Maximal,
}

/// Simplifies `m` as far as possible. Returns the waves, finest first.
///
/// Within a wave, a merged vertex and its neighbours are locked, so no two merged vertices
/// are adjacent. The splits of a wave are then independent and can be coded in any order.
pub fn decimate(
    m: &mut CodecMesh,
    metric: &mut Metric,
    size: WaveSize,
    progress: &mut dyn FnMut(f32),
) -> Vec<Wave> {
    let start = m.num_verts.max(1) as f32;
    let mut waves = Vec::new();
    let mut weigher = Weigher::default();
    let mut dirty = vec![true; m.verts.len()];
    let mut locked = vec![false; m.verts.len()];
    // Candidate edges `(a, b, weight)` with `a < b`.
    let mut edges: Vec<(u32, u32, f32)> = Vec::new();
    // Those light enough for the current wave, lightest first.
    let mut queue: Vec<(u32, u32, f32)> = Vec::new();
    loop {
        edges.retain(|&(a, b, _)| {
            m.verts[a as usize].alive && m.verts[b as usize].alive && !dirty[a as usize] && !dirty[b as usize]
        });
        for a in 0..m.verts.len() as u32 {
            if !m.verts[a as usize].alive {
                continue;
            }
            let moved = dirty[a as usize];
            weigher.weigh(metric, m, a, |b| moved || dirty[b as usize], &mut edges);
        }
        dirty.fill(false);
        locked.fill(false);
        let mean = |below: f32| edges.iter().map(|e| e.2).filter(|&w| w < below)
            .fold((0usize, 0f64, f32::INFINITY), |(n, t, l), w| (n + 1, t + w as f64, l.min(w)));
        // Last resorts wait until nothing else is left, and do not weigh on the mean.
        let (count, total, least) = Some(mean(metric.last_resort())).filter(|m| m.0 > 0).unwrap_or_else(|| mean(f32::INFINITY));
        if count == 0 {
            break;
        }
        let limit = match size {
            WaveSize::Maximal if least < metric.last_resort() => metric.last_resort().next_down(),
            WaveSize::Maximal => f32::MAX,
            WaveSize::Dynamic(k) => ((total / count as f64) as f32 * k).max(least),
        };
        queue.clear();
        queue.extend(edges.iter().filter(|e| e.2 <= limit));
        queue.sort_unstable_by(|x, y| x.2.total_cmp(&y.2).then((x.0, x.1).cmp(&(y.0, y.1))));
        let mut wave = Wave::default();
        for &(a, b, w) in &queue {
            if locked[a as usize] || locked[b as usize] || !m.can_contract(a, b) || (w < metric.last_resort() && m.folds_faces(a, b)) {
                continue;
            }
            let c = m.contract(a, b);
            metric.merge(a, b);
            locked[a as usize] = true;
            locked[b as usize] = true;
            for l in &c.links {
                locked[l.0 as usize] = true;
            }
            // Weights depend on the faces around both end points.
            dirty[a as usize] = true;
            for f in &c.faces {
                for k in &m.faces[f.face as usize].corners {
                    dirty[k.v as usize] = true;
                }
            }
            for l in &c.links {
                dirty[l.0 as usize] = true;
            }
            wave.push(&c);
        }
        if wave.is_empty() {
            break;
        }
        wave.bytes.shrink_to_fit();
        waves.push(wave);
        // Progress on a log scale, since each wave costs in proportion to what is left.
        progress(1.0 - m.num_verts as f32 / start);
    }
    waves
}
