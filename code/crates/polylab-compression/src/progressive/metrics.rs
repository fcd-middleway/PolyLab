//! Contraction weights (which edges to contract first), section 3.5 of the thesis.
//!
//! * `p_long(a)`: length of the edge;
//! * `p_haus(a)` (eq. 3.4): `diag + p_long(a)` for a dangling edge, `2 diag + |area change|` if
//!   the contraction creates a dangling edge, else the Hausdorff distance between the patch
//!   before and after;
//! * `p_text(a)` (eq. 3.5): `p_long(a) / 2 * number of texture region borders displaced`;
//! * `p_comb(a) = alpha * p_haus(a) + (1 - alpha) * p_text(a)` (eq. 3.6), alpha = 1/2.
//!
//! The Hausdorff distance is measured from the vertices that move: the two ends of the edge
//! to the new patch, and the merged vertex to the old one.

use super::fan::{self, Fan, FanScratch};
use super::mesh::*;
use super::simplify::midpoint;
use glam::Vec3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    EdgeLength,
    Geometry,
    Texture,
    Combined,
}

impl MetricKind {
    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "EdgeLength" | "edge_length" => Self::EdgeLength,
            "Geometry" | "geometry" => Self::Geometry,
            "Texture" | "texture" => Self::Texture,
            "Combined" | "combined" => Self::Combined,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Metric {
    pub kind: MetricKind,
    pub alpha: f32,
    /// Diagonal of the bounding box.
    pub diagonal: f32,
    /// Optional limit of section 3.6: put off contractions that turn a face over.
    pub avoid_flips: bool,
    /// Where the original surface faces around each vertex: the area-weighted normals of the
    /// faces around all the vertices it now stands for. A face can turn over little by little,
    /// each contraction looking harmless, so the comparison is always made with the original.
    fronts: Vec<Vec3>,
    /// Same, adding the lengths of these normals.
    areas: Vec<f32>,
}

/// Normals that cancel out more than this say nothing of where a surface faces.
const COHERENCE: f32 = 0.3;

type Tri = [Vec3; 3];

#[derive(Default)]
pub struct MetricScratch {
    old: Vec<Tri>,
    new: Vec<Tri>,
    flipped: bool,
}

fn v3(p: Pos) -> Vec3 {
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}
/// Barycentric coordinates of the point of triangle `t` closest to `p`.
pub fn closest_barycentric(p: Vec3, t: &[Vec3; 3]) -> [f32; 3] {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3).max(f32::MIN_POSITIVE);
        return [1.0 - v, v, 0.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6).max(f32::MIN_POSITIVE);
        return [1.0 - w, 0.0, w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6)).max(f32::MIN_POSITIVE);
        return [0.0, 1.0 - w, w];
    }
    let den = va + vb + vc;
    if den <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let (v, w) = (vb / den, vc / den);
    [1.0 - v - w, v, w]
}

pub fn point_triangle_dist2(p: Vec3, t: &[Vec3; 3]) -> f32 {
    let b = closest_barycentric(p, t);
    (t[0] * b[0] + t[1] * b[1] + t[2] * b[2]).distance_squared(p)
}

impl Metric {
    pub fn new(kind: MetricKind, alpha: f32, m: &CodecMesh) -> Self {
        let (lo, hi) = m.verts.iter().filter(|v| v.alive).map(|v| v3(v.pos))
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p)));
        let mut fronts = vec![Vec3::ZERO; m.verts.len()];
        let mut areas = vec![0f32; m.verts.len()];
        for f in m.faces.iter().filter(|f| f.alive) {
            let at = |i: usize| v3(m.verts[f.corners[i].v as usize].pos);
            let normal: Vec3 = (1..f.corners.len() - 1).map(|i| (at(i) - at(0)).cross(at(i + 1) - at(0))).sum();
            for c in &f.corners {
                fronts[c.v as usize] += normal;
                areas[c.v as usize] += normal.length();
            }
        }
        Self { kind, alpha, avoid_flips: true, fronts, areas, diagonal: if lo.x <= hi.x { lo.distance(hi) } else { 0.0 } }
    }

    /// Follows a contraction of `s1` into `s0`.
    pub fn merge(&mut self, s0: u32, s1: u32) {
        let front = self.fronts[s1 as usize];
        self.fronts[s0 as usize] += front;
        self.areas[s0 as usize] += self.areas[s1 as usize];
    }

    /// Whether moving a corner of a triangle turns it over, given its normals before and after
    /// and where the original surface faces at its corners.
    pub fn turns(before: Vec3, after: Vec3, front: Vec3) -> bool {
        before.dot(after) < 0.0
            || (after.dot(front) < 0.0 && before.dot(front) * after.length() >= after.dot(front) * before.length())
    }

    /// Where the original surface faces at a vertex, or at the merger of two. Zero when it faces
    /// all ways, as around a small part reduced to a few vertices.
    pub fn front(&self, a: u32, b: Option<u32>) -> Vec3 {
        let (mut n, mut area) = (self.fronts[a as usize], self.areas[a as usize]);
        if let Some(b) = b {
            n += self.fronts[b as usize];
            area += self.areas[b as usize];
        }
        if n.length_squared() < (COHERENCE * area).powi(2) { Vec3::ZERO } else { n.normalize_or_zero() }
    }

    /// Weight above all others.
    pub fn last_resort(&self) -> f32 {
        3.0 * self.diagonal + 1.0
    }

    /// Weight of an edge, or infinity if it cannot be contracted.
    pub fn full_weight(&self, m: &CodecMesh, a: u32, b: u32, s: &mut MetricScratch) -> f32 {
        if !m.can_contract(a, b) {
            f32::INFINITY
        } else if m.folds_faces(a, b) {
            // Forbidden in the thesis. Kept as a last resort, since a closed tetrahedron
            // could not be reduced to a point otherwise.
            self.last_resort()
        } else {
            self.weight(m, a, b, s)
        }
    }

    fn weight(&self, m: &CodecMesh, a: u32, b: u32, s: &mut MetricScratch) -> f32 {
        let (pa, pb) = (v3(m.verts[a as usize].pos), v3(m.verts[b as usize].pos));
        let len = pa.distance(pb);
        let haus = |s: &mut MetricScratch| self.hausdorff(m, a, b, [pa, pb], len, s);
        let text = || len * 0.5 * m.displaced_borders(a, b) as f32;
        // `f32::MAX` stands for the last resort, whatever the kind.
        let w = match self.kind {
            MetricKind::EdgeLength => len,
            MetricKind::Geometry => haus(s),
            MetricKind::Texture => text(),
            MetricKind::Combined => match haus(s) {
                f32::MAX => f32::MAX,
                h => self.alpha * h + (1.0 - self.alpha) * text(),
            },
        };
        if w == f32::MAX { self.last_resort() } else { w }
    }

    fn hausdorff(&self, m: &CodecMesh, a: u32, b: u32, [pa, pb]: [Vec3; 2], len: f32, s: &mut MetricScratch) -> f32 {
        if m.edge_face_count(a, b) == 0 {
            return self.diagonal + len;
        }
        let mid = v3(midpoint(m.verts[a as usize].pos, m.verts[b as usize].pos));
        patches(self, m, a, b, mid, s);
        if m.creates_dangling_edge(a, b) {
            let area = |t: &[Tri]| t.iter().map(|t| (t[1] - t[0]).cross(t[2] - t[0]).length() * 0.5).sum::<f32>();
            return 2.0 * self.diagonal + (area(&s.old) - area(&s.new)).abs();
        }
        if self.avoid_flips && s.flipped {
            return f32::MAX;
        }
        let to = |p: Vec3, tris: &[Tri]| tris.iter().map(|t| point_triangle_dist2(p, t)).fold(f32::INFINITY, f32::min);
        // A patch may lose all its faces without leaving an edge behind (duplicated faces).
        let d2 = if s.new.is_empty() { len * len } else { to(pa, &s.new).max(to(pb, &s.new)).max(to(mid, &s.old)) };
        d2.sqrt()
    }
}

/// Triangles around the edge before and after the contraction.
fn patches(metric: &Metric, m: &CodecMesh, a: u32, b: u32, mid: Vec3, s: &mut MetricScratch) {
    s.old.clear();
    s.new.clear();
    s.flipped = false;
    let merged = metric.front(a, Some(b));
    for (from, &f) in m.verts[a as usize].faces.iter().map(|f| (a, f)).chain(m.verts[b as usize].faces.iter().map(|f| (b, f))) {
        let f = &m.faces[f as usize];
        if from == b && f.index_of(a).is_some() {
            continue;
        }
        for i in 1..f.corners.len() - 1 {
            let c = [f.corners[0], f.corners[i], f.corners[i + 1]].map(|c| c.v);
            let p = c.map(|v| v3(m.verts[v as usize].pos));
            s.old.push(p);
            let touched = c.map(|v| v == a || v == b);
            if touched.iter().filter(|&&t| t).count() < 2 {
                let q: Tri = std::array::from_fn(|k| if touched[k] { mid } else { p[k] });
                let normal = |t: &Tri| (t[1] - t[0]).cross(t[2] - t[0]);
                if metric.avoid_flips && touched.contains(&true) {
                    let front: Vec3 = (0..3).map(|k| if touched[k] { merged } else { metric.front(c[k], None) }).sum();
                    s.flipped |= Metric::turns(normal(&p), normal(&q), front);
                }
                s.new.push(q);
            }
        }
    }
}

/// Weights of all candidate edges, vertex by vertex.
#[derive(Default)]
pub struct Weigher {
    fans: [Fan; 2],
    fan: FanScratch,
    general: MetricScratch,
}

impl Weigher {
    /// Appends `(a, b, weight)` for the neighbours `b > a` that `wanted` selects. The weight
    /// is infinite if the edge cannot be contracted.
    pub fn weigh(&mut self, metric: &Metric, m: &CodecMesh, a: u32, wanted: impl Fn(u32) -> bool, out: &mut Vec<(u32, u32, f32)>) {
        let mut triangles = None;
        let [fa, fb] = &mut self.fans;
        for &b in m.verts[a as usize].nbrs.iter().filter(|&&b| a < b && wanted(b)) {
            let w = if *triangles.get_or_insert_with(|| fa.load(m, a)) && fb.load(m, b) {
                fan::weight(metric, m, (a, fa), (b, fb), &mut self.fan)
            } else {
                metric.full_weight(m, a, b, &mut self.general)
            };
            out.push((a, b, w));
        }
    }
}

impl CodecMesh {
    /// Whether some edge around `ab` loses its last face when `ab` is contracted.
    fn creates_dangling_edge(&self, a: u32, b: u32) -> bool {
        let faces = &self.verts[a as usize].faces;
        faces.iter().map(|&f| &self.faces[f as usize]).filter(|f| f.corners.len() == 3 && f.index_of(b).is_some()).any(|f| {
            let w = f.corners[3 - f.index_of(a).unwrap() - f.index_of(b).unwrap()].v;
            // Each triangle `a b w` takes one use from both edges.
            let gone = faces.iter().filter(|&&g| {
                let g = &self.faces[g as usize];
                g.corners.len() == 3 && g.index_of(b).is_some() && g.index_of(w).is_some()
            });
            self.edge_face_count(a, w) + self.edge_face_count(b, w) == 2 * gone.count()
        })
    }

    /// Texture regions, seen at either end of the edge, whose texture stays in place while
    /// the vertex moves: their border slides over the surface.
    pub fn displaced_borders(&self, a: u32, b: u32) -> usize {
        let pairs = self.uv_pairs(a, b);
        let count = |v: u32, first: bool| {
            let mut seen: smallvec::SmallVec<[Uv; 4]> = Default::default();
            for &f in &self.verts[v as usize].faces {
                let f = &self.faces[f as usize];
                let uv = f.corners[f.index_of(v).unwrap()].uv;
                if !seen.contains(&uv) && !pairs.iter().any(|p| if first { p.0 == uv } else { p.1 == uv }) {
                    seen.push(uv);
                }
            }
            seen.len()
        };
        count(a, true) + count(b, false)
    }
}
