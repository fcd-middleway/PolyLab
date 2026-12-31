//! Fast evaluation of contraction weights where both end points only have triangles around
//! them, which is nearly always the case. Same definitions as [`super::metrics`], which
//! handles everything else; the tests check that both agree.

use super::mesh::*;
use super::metrics::{Metric, MetricKind};
use super::simplify::midpoint;
use glam::{Vec3, Vec4};

fn v3(p: Pos) -> Vec3 {
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}

/// Triangles around a vertex, each seen as the edge `u w` opposite to it.
#[derive(Default)]
pub struct Fan {
    centre: Vec3,
    pos: Pos,
    opposite: Vec<[u32; 2]>,
    ends: Vec<[Vec3; 2]>,
    uvs: Vec<Uv>,
}

impl Fan {
    /// Returns false if some face around `v` is not a triangle.
    pub fn load(&mut self, m: &CodecMesh, v: u32) -> bool {
        let vertex = &m.verts[v as usize];
        self.pos = vertex.pos;
        self.centre = v3(vertex.pos);
        self.opposite.clear();
        self.ends.clear();
        self.uvs.clear();
        for &f in &vertex.faces {
            let &[c0, c1, c2] = m.faces[f as usize].corners.as_slice() else { return false };
            let (c, u, w) = if c0.v == v { (c0, c1.v, c2.v) } else if c1.v == v { (c1, c2.v, c0.v) } else { (c2, c0.v, c1.v) };
            self.opposite.push([u, w]);
            self.ends.push([v3(m.verts[u as usize].pos), v3(m.verts[w as usize].pos)]);
            self.uvs.push(c.uv);
        }
        true
    }

    fn count(&self, w: u32) -> usize {
        self.opposite.iter().filter(|o| o[0] == w || o[1] == w).count()
    }
}

/// Points, four at a time.
#[derive(Clone, Copy)]
struct Vec3x4 {
    x: Vec4,
    y: Vec4,
    z: Vec4,
}

impl Vec3x4 {
    fn splat(p: Vec3) -> Self {
        Self { x: Vec4::splat(p.x), y: Vec4::splat(p.y), z: Vec4::splat(p.z) }
    }
    fn gather(p: [Vec3; 4]) -> Self {
        Self {
            x: Vec4::new(p[0].x, p[1].x, p[2].x, p[3].x),
            y: Vec4::new(p[0].y, p[1].y, p[2].y, p[3].y),
            z: Vec4::new(p[0].z, p[1].z, p[2].z, p[3].z),
        }
    }
    fn sub(self, o: Self) -> Self {
        Self { x: self.x - o.x, y: self.y - o.y, z: self.z - o.z }
    }
    fn dot(self, o: Self) -> Vec4 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    fn cross(self, o: Self) -> Self {
        Self { x: self.y * o.z - self.z * o.y, y: self.z * o.x - self.x * o.z, z: self.x * o.y - self.y * o.x }
    }
}

/// Squared distance from `p` to the segments starting at `a` with direction `d`.
fn to_segments(p: Vec3x4, a: Vec3x4, d: Vec3x4) -> Vec4 {
    let ap = p.sub(a);
    let t = (ap.dot(d) / d.dot(d).max(Vec4::splat(f32::MIN_POSITIVE))).clamp(Vec4::ZERO, Vec4::ONE);
    let r = Vec3x4 { x: ap.x - d.x * t, y: ap.y - d.y * t, z: ap.z - d.z * t };
    r.dot(r)
}

/// Squared distances from `p` to the triangles `c, ends[0], ends[1]`.
fn to_triangles(p: Vec3x4, c: Vec3x4, [u, w]: [Vec3x4; 2]) -> Vec4 {
    let (cu, uw, wc) = (u.sub(c), w.sub(u), c.sub(w));
    let edges = to_segments(p, c, cu).min(to_segments(p, u, uw)).min(to_segments(p, w, wc));
    let n = cu.cross(uw);
    let (pc, pu, pw) = (p.sub(c), p.sub(u), p.sub(w));
    let inside = cu.cross(pc).dot(n).min(uw.cross(pu).dot(n)).min(wc.cross(pw).dot(n));
    let nn = n.dot(n);
    let h = pc.dot(n);
    let plane = h * h / nn.max(Vec4::splat(f32::MIN_POSITIVE));
    let over = inside.cmpge(Vec4::ZERO) & nn.cmpgt(Vec4::ZERO);
    Vec4::select(over, plane.min(edges), edges)
}

#[derive(Default)]
pub struct FanScratch {
    /// Opposite edges of the triangles that remain after the contraction.
    kept: Vec<[Vec3; 2]>,
    /// Third vertices of the triangles on the edge.
    shared: Vec<u32>,
}

/// Smallest squared distances from the points to the triangles between `c` and `ends`.
fn nearest<const N: usize>(points: [Vec3; N], c: Vec3, ends: &[[Vec3; 2]]) -> [f32; N] {
    let mut best = [Vec4::INFINITY; N];
    let points = points.map(Vec3x4::splat);
    let c = Vec3x4::splat(c);
    for chunk in ends.chunks(4) {
        // The last group repeats its first triangle.
        let at = |i: usize| chunk[if i < chunk.len() { i } else { 0 }];
        let t = [at(0), at(1), at(2), at(3)];
        let e = [Vec3x4::gather(t.map(|t| t[0])), Vec3x4::gather(t.map(|t| t[1]))];
        for (b, &p) in best.iter_mut().zip(&points) {
            *b = b.min(to_triangles(p, c, e));
        }
    }
    best.map(|b| b.min_element())
}

/// Weight of the edge `a b`, including the cases where contracting it is a last resort.
pub fn weight(metric: &Metric, m: &CodecMesh, (a, fa): (u32, &Fan), (b, fb): (u32, &Fan), s: &mut FanScratch) -> f32 {
    s.shared.clear();
    s.kept.clear();
    let same = |x: [u32; 2], y: [u32; 2]| x == y || (x[0] == y[1] && x[1] == y[0]);
    let mid = v3(midpoint(fa.pos, fb.pos));
    let mut flipped = false;
    // A triangle keeps its side if both normals point the same way.
    let front = metric.front(a, Some(b));
    let turns = |c: Vec3, [u, w]: [Vec3; 2], o: [u32; 2]| {
        metric.avoid_flips && Metric::turns((u - c).cross(w - c), (u - mid).cross(w - mid), front + metric.front(o[0], None) + metric.front(o[1], None))
    };
    for (i, &o) in fa.opposite.iter().enumerate() {
        if o[0] == b || o[1] == b {
            s.shared.push(if o[0] == b { o[1] } else { o[0] });
            continue;
        }
        if fb.opposite.iter().any(|&p| same(o, p)) {
            return metric.last_resort();
        }
        flipped |= turns(fa.centre, fa.ends[i], o);
        s.kept.push(fa.ends[i]);
    }
    let kept_a = s.kept.len();
    for (i, &o) in fb.opposite.iter().enumerate() {
        if o[0] != a && o[1] != a {
            flipped |= turns(fb.centre, fb.ends[i], o);
            s.kept.push(fb.ends[i]);
        }
    }

    let len = fa.centre.distance(fb.centre);
    let text = || {
        let plain = |f: &Fan| f.uvs.iter().all(|&t| t == f.uvs[0]);
        // One region around both ends, seen by the faces of the edge: it moves as a whole.
        if !s.shared.is_empty() && plain(fa) && plain(fb) { 0.0 } else { len * 0.5 * m.displaced_borders(a, b) as f32 }
    };
    let haus = || {
        if s.shared.is_empty() {
            return metric.diagonal + len;
        }
        let dangling = s.shared.iter().any(|&x| fa.count(x) + fb.count(x) == 2 * s.shared.iter().filter(|&&y| y == x).count());
        if dangling {
            let area = |c: Vec3, e: &[[Vec3; 2]]| e.iter().map(|e| (e[0] - c).cross(e[1] - c).length() * 0.5).sum::<f32>();
            let old = area(fa.centre, &fa.ends) + area(fb.centre, &s.kept[kept_a..]);
            return 2.0 * metric.diagonal + (old - area(mid, &s.kept)).abs();
        }
        if flipped {
            return f32::MAX;
        }
        if s.kept.is_empty() {
            return len;
        }
        let [da, db] = nearest([fa.centre, fb.centre], mid, &s.kept);
        let [d0] = nearest([mid], fa.centre, &fa.ends);
        let [d1] = nearest([mid], fb.centre, &s.kept[kept_a..]);
        da.max(db).max(d0.min(d1)).sqrt()
    };
    let w = match metric.kind {
        MetricKind::EdgeLength => len,
        MetricKind::Geometry => haus(),
        MetricKind::Texture => text(),
        MetricKind::Combined => match haus() {
            f32::MAX => f32::MAX,
            h => metric.alpha * h + (1.0 - metric.alpha) * text(),
        },
    };
    if w == f32::MAX { metric.last_resort() } else { w }
}
