//! Encoder side of the simplification: edge contraction and decimation waves.

use super::mesh::*;
use super::metrics::{Metric, MetricScratch};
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
    metric: &Metric,
    size: WaveSize,
    progress: &mut dyn FnMut(f32),
) -> Vec<Vec<Contraction>> {
    let start = m.num_verts.max(1) as f32;
    let mut waves = Vec::new();
    let mut scratch = MetricScratch::default();
    let mut dirty = vec![true; m.verts.len()];
    let mut locked = vec![false; m.verts.len()];
    // Candidate edges `(a, b, weight)` with `a < b`.
    let mut edges: Vec<(u32, u32, f32)> = Vec::new();
    loop {
        edges.retain(|&(a, b, _)| {
            m.verts[a as usize].alive && m.verts[b as usize].alive && !dirty[a as usize] && !dirty[b as usize]
        });
        for a in 0..m.verts.len() as u32 {
            if !m.verts[a as usize].alive {
                continue;
            }
            for k in 0..m.verts[a as usize].nbrs.len() {
                let b = m.verts[a as usize].nbrs[k];
                if a < b && (dirty[a as usize] || dirty[b as usize]) {
                    let w = if !m.can_contract(a, b) {
                        f32::INFINITY
                    } else if m.folds_faces(a, b) {
                        // Forbidden in the thesis. Kept as a last resort, since a closed
                        // tetrahedron could not be reduced to a point otherwise.
                        metric.last_resort()
                    } else {
                        metric.weight(m, a, b, &mut scratch)
                    };
                    edges.push((a, b, w));
                }
            }
        }
        dirty.fill(false);
        locked.fill(false);
        edges.sort_unstable_by(|x, y| x.2.total_cmp(&y.2).then((x.0, x.1).cmp(&(y.0, y.1))));
        let usable = edges.partition_point(|e| e.2.is_finite());
        if usable == 0 {
            break;
        }
        let limit = match size {
            WaveSize::Maximal => f32::INFINITY,
            WaveSize::Dynamic(k) => {
                let mean = edges[..usable].iter().map(|e| e.2 as f64).sum::<f64>() / usable as f64;
                (mean as f32 * k).max(edges[0].2)
            }
        };
        let mut wave = Vec::new();
        for &(a, b, w) in &edges[..usable] {
            if w > limit {
                break;
            }
            if locked[a as usize] || locked[b as usize] || !m.can_contract(a, b) || (w < metric.last_resort() && m.folds_faces(a, b)) {
                continue;
            }
            let c = m.contract(a, b);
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
            wave.push(c);
        }
        if wave.is_empty() {
            break;
        }
        waves.push(wave);
        // Progress on a log scale, since each wave costs in proportion to what is left.
        progress(1.0 - m.num_verts as f32 / start);
    }
    waves
}
