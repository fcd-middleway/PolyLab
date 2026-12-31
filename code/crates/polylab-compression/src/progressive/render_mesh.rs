//! Conversion of a codec mesh to triangle buffers, for the viewer and for measurements.

use super::exact::Exact;
use super::mesh::*;
use glam::{Vec2, Vec3};

/// Indexed triangles. A vertex on a texture seam appears once per texture value.
#[derive(Clone, Debug, Default)]
pub struct RenderMesh {
    pub positions: Vec<f32>,
    pub normals: Vec<f32>,
    /// Origin at the top left of the image, unlike OBJ.
    pub uvs: Vec<f32>,
    pub indices: Vec<u32>,
    /// `(material, first index, index count)`.
    pub groups: Vec<(u16, u32, u32)>,
}

/// Cuts a polygon into triangles of positions in `0..p.len()`. Handles concave polygons by
/// ear clipping in the plane of the polygon's mean normal.
pub fn triangulate(p: &[Vec3], out: &mut Vec<[u8; 3]>) {
    let n = p.len();
    if n == 3 || n > 255 {
        out.extend((1..n.min(255) - 1).map(|i| [0, i as u8, i as u8 + 1]));
        return;
    }
    let normal: Vec3 = (0..n).map(|i| (p[i] - p[0]).cross(p[(i + 1) % n] - p[0])).sum();
    let axis = if normal.x.abs() > normal.y.abs() && normal.x.abs() > normal.z.abs() {
        0
    } else if normal.y.abs() > normal.z.abs() {
        1
    } else {
        2
    };
    let flat = |v: Vec3| match axis {
        0 => Vec2::new(v.y, v.z) * Vec2::new(normal.x.signum(), 1.0),
        1 => Vec2::new(v.z, v.x) * Vec2::new(normal.y.signum(), 1.0),
        _ => Vec2::new(v.x, v.y) * Vec2::new(normal.z.signum(), 1.0),
    };
    let q: smallvec::SmallVec<[Vec2; 8]> = p.iter().map(|&v| flat(v)).collect();
    let mut ring: smallvec::SmallVec<[u8; 8]> = (0..n as u8).collect();
    let turn = |a: u8, b: u8, c: u8| (q[b as usize] - q[a as usize]).perp_dot(q[c as usize] - q[a as usize]);
    while ring.len() > 3 {
        let k = ring.len();
        // Among the valid ears, take the one with the shortest diagonal.
        let mut best = (f32::INFINITY, 0);
        for i in 0..k {
            let (a, b, c) = (ring[(i + k - 1) % k], ring[i], ring[(i + 1) % k]);
            if turn(a, b, c) <= 0.0 {
                continue;
            }
            let inside = ring.iter().any(|&r| {
                r != a && r != b && r != c && turn(a, b, r) >= 0.0 && turn(b, c, r) >= 0.0 && turn(c, a, r) >= 0.0
            });
            let d = p[a as usize].distance_squared(p[c as usize]);
            if !inside && d < best.0 {
                best = (d, i);
            }
        }
        // Degenerate polygons may have no ear left: cut anywhere.
        let i = if best.0.is_finite() { best.1 } else { 1 };
        out.push([ring[(i + k - 1) % k], ring[i], ring[(i + 1) % k]]);
        ring.remove(i);
    }
    out.push([ring[0], ring[1], ring[2]]);
}

impl RenderMesh {
    pub fn new(m: &CodecMesh, q: &Quantizer) -> Self {
        let shape = |v: usize| Vec3::from_array(m.verts[v].pos.map(|x| x as f32));
        Self::build(m, |v| q.position(m.verts[v].pos), shape, |_, uv| q.uv(uv))
    }

    /// With the original coordinates.
    pub fn exact(m: &CodecMesh, e: &Exact) -> Self {
        let all = || e.positions.iter().map(|p| Vec3::from_array(*p));
        let lo = all().fold(Vec3::INFINITY, Vec3::min);
        let size = all().fold(0f32, |s, p| s.max((p - lo).max_element())).max(f32::MIN_POSITIVE);
        let shape = |v: usize| (Vec3::from_array(e.positions[v]) - lo) / size * 4096.0;
        Self::build(m, |v| e.positions[v], shape, |corner, _| e.uvs.get(corner).copied().unwrap_or_default())
    }

    /// `position` is given a vertex, as `shape`, which returns it in a unit that suits normals.
    /// `texcoord` is given a corner, counted over the live faces, and
    /// its quantized value.
    fn build(m: &CodecMesh, position: impl Fn(usize) -> [f32; 3], shape: impl Fn(usize) -> Vec3, texcoord: impl Fn(usize, Uv) -> [f32; 2]) -> Self {
        let mut corner = 0;
        let mut r = RenderMesh::default();
        let mut normals = vec![Vec3::ZERO; m.verts.len()];
        let mut first = vec![u32::MAX; m.verts.len()];
        let mut wedges: Vec<(u32, [f32; 2], u32)> = Vec::with_capacity(m.num_verts); // vertex, uv, next
        let materials = m.faces.iter().filter(|f| f.alive).map(|f| f.material as usize + 1).max().unwrap_or(0);
        let mut by_material: Vec<Vec<u32>> = vec![Vec::new(); materials];
        let (mut pts, mut tris): (Vec<Vec3>, Vec<[u8; 3]>) = (vec![], vec![]);
        let mut ids: Vec<u32> = vec![];
        for f in m.faces.iter().filter(|f| f.alive) {
            pts.clear();
            tris.clear();
            ids.clear();
            for c in &f.corners {
                pts.push(shape(c.v as usize));
                let uv = texcoord(corner, c.uv);
                corner += 1;
                let mut w = first[c.v as usize];
                while w != u32::MAX && wedges[w as usize].1 != uv {
                    w = wedges[w as usize].2;
                }
                if w == u32::MAX {
                    w = wedges.len() as u32;
                    wedges.push((c.v, uv, first[c.v as usize]));
                    first[c.v as usize] = w;
                }
                ids.push(w);
            }
            triangulate(&pts, &mut tris);
            let idx = &mut by_material[f.material as usize];
            for t in &tris {
                let [a, b, c] = t.map(|i| i as usize);
                let n = (pts[b] - pts[a]).cross(pts[c] - pts[a]);
                for i in [a, b, c] {
                    normals[f.corners[i].v as usize] += n;
                    idx.push(ids[i]);
                }
            }
        }
        r.positions.reserve(wedges.len() * 3);
        r.normals.reserve(wedges.len() * 3);
        r.uvs.reserve(wedges.len() * 2);
        for &(v, uv, _) in &wedges {
            r.positions.extend(position(v as usize));
            r.normals.extend(normals[v as usize].try_normalize().unwrap_or(Vec3::Y).to_array());
            r.uvs.extend([uv[0], 1.0 - uv[1]]);
        }
        for (mat, idx) in by_material.into_iter().enumerate().filter(|(_, i)| !i.is_empty()) {
            r.groups.push((mat as u16, r.indices.len() as u32, idx.len() as u32));
            r.indices.extend(idx);
        }
        r
    }

    pub fn point(&self, i: u32) -> Vec3 {
        Vec3::from_slice(&self.positions[i as usize * 3..])
    }
    pub fn uv(&self, i: u32) -> Vec2 {
        Vec2::from_slice(&self.uvs[i as usize * 2..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concave_polygons_keep_their_area() {
        // An L: a fan from the first vertex would spill outside.
        let p = [[2., 0.], [2., 1.], [1., 1.], [1., 2.], [0., 2.], [0., 0.]].map(|p: [f32; 2]| Vec3::new(p[0], p[1], 0.0));
        let mut t = vec![];
        triangulate(&p, &mut t);
        assert_eq!(t.len(), 4);
        let mut area = 0.0;
        for [a, b, c] in t.iter().map(|t| t.map(|i| p[i as usize])) {
            let z = (b - a).cross(c - a).z;
            assert!(z > 0.0);
            area += z / 2.0;
        }
        assert!((area - 3.0).abs() < 1e-5);
    }
}
