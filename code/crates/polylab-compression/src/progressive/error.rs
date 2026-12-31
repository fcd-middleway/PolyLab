//! Geometric distance between two triangle meshes.

use super::metrics::point_triangle_dist2;
use super::render_mesh::RenderMesh;
use glam::Vec3;

/// Symmetric distances, as fractions of the diagonal of the reference.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GeometricError {
    pub rms: f32,
    /// Hausdorff distance, measured from the vertices of both meshes.
    pub max: f32,
}

struct Grid<'a> {
    mesh: &'a RenderMesh,
    lo: Vec3,
    cell: f32,
    n: [i32; 3],
    start: Vec<u32>,
    items: Vec<u32>,
}

impl<'a> Grid<'a> {
    fn new(mesh: &'a RenderMesh, lo: Vec3, hi: Vec3) -> Self {
        let size = (hi - lo).max(Vec3::splat((hi - lo).max_element() * 1e-3 + 1e-12));
        let tris = mesh.indices.len() / 3;
        let cell = (size.max_element() / ((tris as f32).sqrt() * 0.7).clamp(1.0, 128.0)).max(1e-12);
        let n = [size.x, size.y, size.z].map(|s| ((s / cell).ceil() as i32).max(1));
        let mut g = Grid { mesh, lo, cell, n, start: vec![0; (n[0] * n[1] * n[2]) as usize + 1], items: vec![] };
        for pass in 0..2 {
            for t in 0..tris {
                let p = g.tri(t as u32);
                let a = g.cell_of(p[0].min(p[1]).min(p[2]));
                let b = g.cell_of(p[0].max(p[1]).max(p[2]));
                for z in a[2]..=b[2] {
                    for y in a[1]..=b[1] {
                        for x in a[0]..=b[0] {
                            let c = g.index([x, y, z]);
                            if pass == 0 {
                                g.start[c + 1] += 1;
                            } else {
                                g.start[c] -= 1;
                                g.items[g.start[c] as usize] = t as u32;
                            }
                        }
                    }
                }
            }
            if pass == 0 {
                for i in 1..g.start.len() {
                    g.start[i] += g.start[i - 1];
                }
                g.items = vec![0; *g.start.last().unwrap() as usize];
                // Turn starts into ends; the second pass walks them back.
                g.start.rotate_left(1);
                let total = g.items.len() as u32;
                *g.start.last_mut().unwrap() = total;
            }
        }
        g
    }
    fn tri(&self, t: u32) -> [Vec3; 3] {
        std::array::from_fn(|k| self.mesh.point(self.mesh.indices[t as usize * 3 + k]))
    }
    fn cell_of(&self, p: Vec3) -> [i32; 3] {
        let q = (p - self.lo) / self.cell;
        std::array::from_fn(|k| (q[k].floor() as i32).clamp(0, self.n[k] - 1))
    }
    fn index(&self, c: [i32; 3]) -> usize {
        ((c[2] * self.n[1] + c[1]) * self.n[0] + c[0]) as usize
    }
    fn distance(&self, p: Vec3) -> f32 {
        self.nearest(p).0
    }
    /// Distance to the mesh, and the triangle it is reached on.
    fn nearest(&self, p: Vec3) -> (f32, u32) {
        let c = self.cell_of(p);
        let (mut best, mut on) = (f32::INFINITY, 0);
        let reach = *self.n.iter().max().unwrap();
        for r in 0..=reach {
            // Everything beyond ring r - 1 is at least (r - 1) cells away.
            if best.sqrt() <= (r - 1).max(0) as f32 * self.cell && r > 0 {
                break;
            }
            for z in (c[2] - r).max(0)..=(c[2] + r).min(self.n[2] - 1) {
                for y in (c[1] - r).max(0)..=(c[1] + r).min(self.n[1] - 1) {
                    let shell = (z - c[2]).abs() == r || (y - c[1]).abs() == r;
                    let step = if shell || r == 0 { 1 } else { 2 * r };
                    let mut x = c[0] - r;
                    while x <= c[0] + r {
                        if x >= 0 && x < self.n[0] {
                            let i = self.index([x, y, z]);
                            for &t in &self.items[self.start[i] as usize..self.start[i + 1] as usize] {
                                let d = point_triangle_dist2(p, &self.tri(t));
                                if d < best {
                                    (best, on) = (d, t);
                                }
                            }
                        }
                        x += step;
                    }
                }
            }
        }
        (best.sqrt(), on)
    }
}

/// Part of the area of `other` that shows its back where the reference shows its front.
/// Meant for surfaces with consistent faces.
pub fn turned_area(reference: &RenderMesh, other: &RenderMesh) -> f32 {
    if reference.indices.is_empty() {
        return 0.0;
    }
    let all = || reference.positions.chunks_exact(3).map(Vec3::from_slice);
    let grid = Grid::new(reference, all().fold(Vec3::INFINITY, Vec3::min), all().fold(Vec3::NEG_INFINITY, Vec3::max));
    let (mut turned, mut total) = (0f64, 0f64);
    for t in other.indices.chunks_exact(3) {
        let [a, b, c] = [other.point(t[0]), other.point(t[1]), other.point(t[2])];
        let n = (b - a).cross(c - a);
        let on = grid.nearest((a + b + c) / 3.0).1 as usize * 3;
        let front: Vec3 = reference.indices[on..on + 3].iter().map(|&i| Vec3::from_slice(&reference.normals[i as usize * 3..])).sum();
        total += n.length() as f64;
        turned += if n.dot(front) < 0.0 { n.length() as f64 } else { 0.0 };
    }
    (turned / total.max(f64::MIN_POSITIVE)) as f32
}

/// `None` when either mesh has no face.
pub fn geometric_error(reference: &RenderMesh, other: &RenderMesh) -> Option<GeometricError> {
    if reference.indices.is_empty() || other.indices.is_empty() {
        return None;
    }
    let bounds = |m: &RenderMesh| {
        m.positions.chunks_exact(3).map(Vec3::from_slice).fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p)))
    };
    let (ra, rb) = bounds(reference);
    let (oa, ob) = bounds(other);
    let diagonal = ra.distance(rb).max(f32::MIN_POSITIVE);
    let (mut max, mut rms) = (0f32, 0f32);
    for (a, b) in [(reference, other), (other, reference)] {
        let grid = Grid::new(b, ra.min(oa), rb.max(ob));
        let mut sum = 0f64;
        for p in a.positions.chunks_exact(3) {
            let d = grid.distance(Vec3::from_slice(p));
            max = max.max(d);
            sum += (d as f64).powi(2);
        }
        rms = rms.max((sum / (a.positions.len() / 3) as f64).sqrt() as f32);
    }
    Some(GeometricError { rms: rms / diagonal, max: max / diagonal })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progressive::{mesh::CodecMesh, tests::grid};
    use rand::{rngs::StdRng, Rng, SeedableRng};

    #[test]
    fn grid_search_matches_brute_force() {
        let (m, q, _) = CodecMesh::build(&grid(12, 5), 12, 12, true, false).unwrap();
        let r = RenderMesh::new(&m, &q);
        let g = Grid::new(&r, Vec3::splat(-0.5), Vec3::splat(1.5));
        let mut rng = StdRng::seed_from_u64(1);
        for _ in 0..500 {
            let p = Vec3::from_array(std::array::from_fn(|_| rng.gen_range(-0.5..1.5)));
            let brute = (0..r.indices.len() as u32 / 3).map(|t| point_triangle_dist2(p, &g.tri(t))).fold(f32::INFINITY, f32::min).sqrt();
            assert!((g.distance(p) - brute).abs() < 1e-5);
        }
        assert_eq!(geometric_error(&r, &r).unwrap().max, 0.0);
    }
}
