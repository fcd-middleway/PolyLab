//! Conversion of a codec mesh to triangle buffers, for the viewer and for measurements.

use super::exact::Exact;
use super::mesh::*;
use glam::{Vec2, Vec3};
use polylab_core::poly_mesh::{PolyMesh, NO_UV};
use std::collections::HashMap;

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

    /// A lighter version of a large mesh, for display: vertices in the same cell of a grid
    /// become one. `cells` is the number of cells along the largest side.
    pub fn preview(m: &PolyMesh, cells: u32) -> Self {
        let all = || m.positions.iter().map(|p| Vec3::from_array(*p));
        let lo = all().fold(Vec3::INFINITY, Vec3::min);
        let size = all().fold(0f32, |s, p| s.max((p - lo).max_element())).max(f32::MIN_POSITIVE);
        let mut cell_of: HashMap<[u32; 3], u32> = HashMap::new();
        let mut sums: Vec<(Vec3, f32)> = vec![];
        let place: Vec<u32> = all().map(|p| {
            let key = ((p - lo) / size * cells as f32).to_array().map(|v| v as u32);
            let id = *cell_of.entry(key).or_insert(sums.len() as u32);
            if id as usize == sums.len() {
                sums.push((Vec3::ZERO, 0.0));
            }
            let s = &mut sums[id as usize];
            // From the corner, to keep precision.
            s.0 += p - lo;
            s.1 += 1.0;
            id
        }).collect();
        drop(cell_of);
        let points: Vec<Vec3> = sums.into_iter().map(|(s, n)| s / n).collect();
        let mut normals = vec![Vec3::ZERO; points.len()];
        let mut uvs = vec![[0f32; 2]; points.len()];
        let mut by_material: Vec<Vec<u32>> = vec![Vec::new(); m.materials.len().max(1)];
        for f in 0..m.num_faces() {
            let c = m.face(f);
            for i in c.start + 1..c.end - 1 {
                let t = [c.start, i, i + 1];
                let [a, b, d] = t.map(|k| place[m.corner_vertices[k] as usize]);
                if a == b || b == d || a == d {
                    continue;
                }
                let n = (points[b as usize] - points[a as usize]).cross(points[d as usize] - points[a as usize]);
                for (k, v) in t.into_iter().zip([a, b, d]) {
                    normals[v as usize] += n;
                    if m.corner_uvs[k] != NO_UV {
                        let uv = m.uvs[m.corner_uvs[k] as usize];
                        uvs[v as usize] = [uv[0], 1.0 - uv[1]];
                    }
                }
                by_material[m.face_materials[f] as usize].extend([a, b, d]);
            }
        }
        let mut r = RenderMesh {
            positions: points.iter().flat_map(|p| (*p + lo).to_array()).collect(),
            normals: normals.iter().flat_map(|n| n.try_normalize().unwrap_or(Vec3::Y).to_array()).collect(),
            uvs: uvs.into_iter().flatten().collect(),
            ..Default::default()
        };
        for (mat, idx) in by_material.into_iter().enumerate().filter(|(_, i)| !i.is_empty()) {
            r.groups.push((mat as u16, r.indices.len() as u32, idx.len() as u32));
            r.indices.extend(idx);
        }
        r
    }

    /// What has no face, made visible: a small octahedron for each isolated vertex and a thin
    /// prism for each edge without face. A base mesh is often made only of these.
    /// `thickness` is relative to the diagonal of `frame`, a box in model units.
    pub fn skeleton(m: &CodecMesh, q: &Quantizer, frame: [[f32; 3]; 2], thickness: f32) -> Self {
        let at = |v: usize| Vec3::from_array(q.position(m.verts[v].pos));
        let r = Vec3::from_array(frame[0]).distance(Vec3::from_array(frame[1])) * thickness;
        let mut out = RenderMesh::default();
        for (v, _) in m.verts.iter().enumerate().filter(|(_, x)| x.alive && x.faces.is_empty()) {
            let p = at(v);
            let axes = [Vec3::X, Vec3::Y, Vec3::Z];
            let base = out.positions.len() as u32 / 3;
            for (a, s) in axes.iter().flat_map(|a| [(a, 1.0), (a, -1.0)]) {
                out.push(p + *a * s * r * 2.0, *a * s);
            }
            for i in 0..8u32 {
                let (x, y, z) = (base + (i & 1), base + 2 + (i >> 1 & 1), base + 4 + (i >> 2));
                out.indices.extend(if i.count_ones() % 2 == 0 { [x, y, z] } else { [x, z, y] });
            }
        }
        for (v, vert) in m.verts.iter().enumerate().filter(|(_, x)| x.alive) {
            for &w in vert.nbrs.iter().filter(|&&w| w as usize > v && m.edge_face_count(v as u32, w) == 0) {
                let (a, b) = (at(v), at(w as usize));
                let Some(dir) = (b - a).try_normalize() else { continue };
                let (s, t) = dir.any_orthonormal_pair();
                let base = out.positions.len() as u32 / 3;
                for i in 0..3u32 {
                    let (sin, cos) = (i as f32 * std::f32::consts::TAU / 3.0).sin_cos();
                    let n = s * cos + t * sin;
                    out.push(a + n * r, n);
                    out.push(b + n * r, n);
                    let (c, d) = (base + 2 * i, base + 2 * ((i + 1) % 3));
                    out.indices.extend([c, d, c + 1, d, d + 1, c + 1]);
                }
            }
        }
        out.groups.push((0, 0, out.indices.len() as u32));
        out
    }

    fn push(&mut self, position: Vec3, normal: Vec3) {
        self.positions.extend(position.to_array());
        self.normals.extend(normal.to_array());
        self.uvs.extend([0.0; 2]);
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
    fn preview_keeps_the_shape() {
        let m = crate::progressive::tests::grid(60, 1);
        let r = RenderMesh::preview(&m, 20);
        assert!(r.positions.len() < m.positions.len() * 3 / 4 && !r.indices.is_empty());
        assert!(r.indices.iter().all(|&i| (i as usize) < r.positions.len() / 3));
        let (c, q, _) = CodecMesh::build(&m, 12, 12, true, false).unwrap();
        let e = crate::progressive::error::geometric_error(&RenderMesh::new(&c, &q), &r).unwrap();
        assert!(e.max < 0.06, "{e:?}");
    }

    #[test]
    fn skeleton_shows_only_what_has_no_face() {
        let obj = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nv 1 1 1\nf 1 2 3\nl 1 4\n";
        let m = polylab_core::poly_mesh::PolyMesh::from_obj(obj).unwrap();
        let (c, q, _) = CodecMesh::build(&m, 12, 12, true, false).unwrap();
        let s = RenderMesh::skeleton(&c, &q, [[0.0; 3], [1.0; 3]], 0.01);
        // At most the free end of the wire and the lone vertex are points (8 triangles each),
        // and the wire is an edge (6).
        assert_eq!(s.indices.len(), (2 * 8 + 6) * 3);
        assert!(s.indices.iter().all(|&i| (i as usize) < s.positions.len() / 3));
    }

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
