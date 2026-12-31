//! Contraction weights (which edges to contract first).
//!
//! * geometry: local Hausdorff distance between the patch before and after, extended to
//!   borders and other feature edges, with penalties for flipped faces and dangling edges;
//! * texture: how far texture coordinates slide over the surface, region by region;
//! * combined: `alpha * geometry + (1 - alpha) * texture`.
//!
//! The repository only holds a summary of the thesis (`docs/COMPRESSION/THEORY.md`), which
//! names these criteria without their formulas. Those below follow its descriptions and
//! are to be checked against the thesis.

use super::mesh::*;
use super::simplify::midpoint;
use glam::{Vec2, Vec3};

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

#[derive(Clone, Copy, Debug)]
pub struct Metric {
    pub kind: MetricKind,
    pub alpha: f32,
    /// Converts a texture distance to the unit of positions (0 when there is no texture).
    pub uv_scale: f32,
}

struct Tri {
    p: [Vec3; 3],
    uv: [Vec2; 3],
}

#[derive(Default)]
pub struct MetricScratch {
    old: Vec<Tri>,
    new: Vec<Tri>,
}

fn v3(p: Pos) -> Vec3 {
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}
fn v2(t: Uv) -> Vec2 {
    Vec2::new(t[0] as f32, t[1] as f32)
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

fn point_segment_dist2(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let l = ab.length_squared();
    let t = if l > 0.0 { ((p - a).dot(ab) / l).clamp(0.0, 1.0) } else { 0.0 };
    (a + ab * t).distance_squared(p)
}

impl Metric {
    pub fn new(kind: MetricKind, alpha: f32, m: &CodecMesh, has_uv: bool) -> Self {
        let (mut a3, mut a2) = (0f64, 0f64);
        if has_uv {
            for f in m.faces.iter().filter(|f| f.alive) {
                for i in 1..f.corners.len() - 1 {
                    let c = [f.corners[0], f.corners[i], f.corners[i + 1]];
                    let p = c.map(|c| v3(m.verts[c.v as usize].pos));
                    let t = c.map(|c| v2(c.uv));
                    a3 += (p[1] - p[0]).cross(p[2] - p[0]).length() as f64;
                    a2 += (t[1] - t[0]).perp_dot(t[2] - t[0]).abs() as f64;
                }
            }
        }
        let uv_scale = if a2 > 0.0 { (a3 / a2).sqrt() as f32 } else { 0.0 };
        Self { kind, alpha, uv_scale }
    }

    pub fn weight(&self, m: &CodecMesh, a: u32, b: u32, s: &mut MetricScratch) -> f32 {
        let (pa, pb) = (v3(m.verts[a as usize].pos), v3(m.verts[b as usize].pos));
        let len = pa.distance(pb);
        // A small length term orders the edges of flat areas, whose distortion is nil.
        let base = 1e-3 * len;
        let (wg, wt) = match self.kind {
            MetricKind::EdgeLength => return len,
            MetricKind::Geometry => (1.0, 0.0),
            MetricKind::Texture => (0.0, 1.0),
            MetricKind::Combined => (self.alpha, 1.0 - self.alpha),
        };
        let mid = v3(midpoint(m.verts[a as usize].pos, m.verts[b as usize].pos));
        self.patches(m, a, b, mid, s);
        let wt = if self.uv_scale > 0.0 { wt } else { 0.0 };
        let g = if wg > 0.0 || wt == 0.0 { self.geometry(m, a, b, [pa, pb, mid], len, s) } else { 0.0 };
        let t = if wt > 0.0 { self.texture(m, a, b, [pa, pb], s) } else { 0.0 };
        if wt == 0.0 { base + g } else { base + wg * g + wt * t }
    }

    /// Triangles around the edge before and after the contraction.
    fn patches(&self, m: &CodecMesh, a: u32, b: u32, mid: Vec3, s: &mut MetricScratch) {
        s.old.clear();
        s.new.clear();
        let pairs = m.uv_pairs(a, b);
        let merged = |c: Corner| {
            let pair = if c.v == a {
                pairs.iter().find(|p| p.0 == c.uv)
            } else {
                pairs.iter().find(|p| p.1 == c.uv)
            };
            pair.map_or(c.uv, |p| midpoint(p.0, p.1))
        };
        for (from, &f) in m.verts[a as usize].faces.iter().map(|f| (a, f)).chain(m.verts[b as usize].faces.iter().map(|f| (b, f))) {
            let f = &m.faces[f as usize];
            if from == b && f.index_of(a).is_some() {
                continue;
            }
            for i in 1..f.corners.len() - 1 {
                let c = [f.corners[0], f.corners[i], f.corners[i + 1]];
                let p = c.map(|c| v3(m.verts[c.v as usize].pos));
                s.old.push(Tri { p, uv: c.map(|c| v2(c.uv)) });
                let touched = c.map(|c| c.v == a || c.v == b);
                if touched.iter().filter(|&&t| t).count() < 2 {
                    s.new.push(Tri {
                        p: std::array::from_fn(|k| if touched[k] { mid } else { p[k] }),
                        uv: std::array::from_fn(|k| v2(if touched[k] { merged(c[k]) } else { c[k].uv })),
                    });
                }
            }
        }
    }

    fn geometry(&self, m: &CodecMesh, a: u32, b: u32, [pa, pb, mid]: [Vec3; 3], len: f32, s: &MetricScratch) -> f32 {
        let to = |p: Vec3, tris: &[Tri]| tris.iter().map(|t| point_triangle_dist2(p, &t.p)).fold(f32::INFINITY, f32::min);
        let mut h2 = 0f32;
        if s.new.is_empty() {
            h2 = len * len * 0.25;
        } else {
            h2 = h2.max(to(pa, &s.new)).max(to(pb, &s.new)).max(to(mid, &s.old));
        }

        // Borders, complex and isolated edges are lines of the shape: they must stay in place.
        let mut penalty = 0.0;
        let (mut line_a, mut line_b) = (f32::INFINITY, f32::INFINITY);
        let (mut has_a, mut has_b) = (false, false);
        let (va, vb) = (&m.verts[a as usize], &m.verts[b as usize]);
        let on_edge = m.edge_face_count(a, b);
        if on_edge != 2 {
            has_a = true;
            has_b = true;
        }
        for (first, v, x) in [(true, va, a), (false, vb, b)] {
            for &w in v.nbrs.iter().filter(|&&w| w != a && w != b) {
                let n = m.edge_face_count(x, w);
                let shared = if first { vb.nbrs.contains(&w) } else { va.nbrs.contains(&w) };
                if n != 2 {
                    if first { has_a = true } else { has_b = true }
                    let q = v3(m.verts[w as usize].pos);
                    line_a = line_a.min(point_segment_dist2(pa, mid, q));
                    line_b = line_b.min(point_segment_dist2(pb, mid, q));
                }
                if first && shared && n > 0 {
                    // Each vanishing triangle takes one use from both edges.
                    let gone = va.faces.iter()
                        .filter(|&&f| {
                            let f = &m.faces[f as usize];
                            f.corners.len() == 3 && f.index_of(b).is_some() && f.index_of(w).is_some()
                        })
                        .count();
                    if n + m.edge_face_count(b, w) == 2 * gone {
                        penalty += len;
                    }
                }
            }
        }
        let whole = len * len * 0.25;
        if has_a {
            h2 = h2.max(line_a.min(whole));
        }
        if has_b {
            h2 = h2.max(line_b.min(whole));
        }

        // A face that turns over folds the surface.
        let mut k = 0;
        for t in &s.old {
            if t.p.iter().filter(|&&p| p == pa || p == pb).count() >= 2 {
                continue;
            }
            let Some(n) = s.new.get(k) else { break };
            k += 1;
            let normal = |p: &[Vec3; 3]| (p[1] - p[0]).cross(p[2] - p[0]);
            if normal(&t.p).dot(normal(&n.p)) < 0.0 {
                penalty += len;
                break;
            }
        }
        h2.sqrt() + penalty
    }

    /// For each texture coordinate of the two end points, compares it with what the new
    /// patch shows at the same place on the surface, within the same texture region.
    fn texture(&self, m: &CodecMesh, a: u32, b: u32, [pa, pb]: [Vec3; 2], s: &MetricScratch) -> f32 {
        let pairs = m.uv_pairs(a, b);
        let mut worst = 0f32;
        for (v, p, first) in [(a, pa, true), (b, pb, false)] {
            let mut seen: smallvec::SmallVec<[Uv; 4]> = Default::default();
            for &f in &m.verts[v as usize].faces {
                let f = &m.faces[f as usize];
                let uv = f.corners[f.index_of(v).unwrap()].uv;
                if seen.contains(&uv) {
                    continue;
                }
                seen.push(uv);
                let pair = pairs.iter().find(|q| if first { q.0 == uv } else { q.1 == uv });
                let after = v2(pair.map_or(uv, |q| midpoint(q.0, q.1)));
                let mut best = (f32::INFINITY, 0f32);
                for t in s.new.iter().filter(|t| t.uv.contains(&after)) {
                    let w = closest_barycentric(p, &t.p);
                    let d = (t.p[0] * w[0] + t.p[1] * w[1] + t.p[2] * w[2]).distance_squared(p);
                    if d < best.0 {
                        best = (d, (t.uv[0] * w[0] + t.uv[1] * w[1] + t.uv[2] * w[2]).distance(v2(uv)));
                    }
                }
                let slide = if best.0.is_finite() { best.1 * self.uv_scale } else { 0.0 };
                // The region also has to cover the place it covered before.
                let gap = if best.0.is_finite() { best.0.sqrt() } else { pa.distance(pb) * 0.5 };
                worst = worst.max(slide).max(gap);
            }
        }
        worst
    }
}
