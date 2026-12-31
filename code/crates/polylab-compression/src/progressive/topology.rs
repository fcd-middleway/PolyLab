//! Topology analysis: the connected components of a mesh, seen as separate sub-meshes, and
//! what kind of surface each of them is.

use super::mesh::*;
use serde::Serialize;
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// 2-manifold without border.
    Closed,
    /// 2-manifold with borders.
    Bordered,
    /// Some edge has more than two faces, or some vertex joins several sheets or wires.
    NonManifold,
    /// Edges or points without any face.
    Wire,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Component {
    pub kind: Kind,
    pub vertices: usize,
    pub edges: usize,
    pub faces: usize,
    /// Closed loops of border edges.
    pub holes: usize,
    pub complex_edges: usize,
    pub complex_vertices: usize,
    /// Number of handles, when the component is an orientable 2-manifold.
    pub genus: Option<usize>,
    /// Neighbouring faces that face opposite ways.
    pub flipped_edges: usize,
    pub min: [i32; 3],
    pub max: [i32; 3],
}

/// Union-find that also tracks whether an element is turned over relative to its root.
struct Sheets {
    parent: Vec<(u32, bool)>,
}
impl Sheets {
    fn find(&mut self, i: u32) -> (u32, bool) {
        let (mut root, mut turned) = (i, false);
        while self.parent[root as usize].0 != root {
            turned ^= self.parent[root as usize].1;
            root = self.parent[root as usize].0;
        }
        // Path compression.
        let (mut j, mut t) = (i, turned);
        while self.parent[j as usize].0 != root && j != root {
            let (next, d) = self.parent[j as usize];
            self.parent[j as usize] = (root, t);
            t ^= d;
            j = next;
        }
        (root, turned)
    }
    /// Returns false if this contradicts what is known (a one-sided surface).
    fn join(&mut self, a: u32, b: u32, turned: bool) -> bool {
        let ((ra, ta), (rb, tb)) = (self.find(a), self.find(b));
        if ra == rb {
            return ta ^ tb == turned;
        }
        self.parent[rb as usize] = (ra, ta ^ tb ^ turned);
        true
    }
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        parent[i as usize] = parent[parent[i as usize] as usize];
        i = parent[i as usize];
    }
    i
}

/// Describes each component, the largest first, and gives the component of each vertex.
pub fn analyse(m: &CodecMesh) -> (Vec<Component>, Vec<u32>) {
    let mut comp = m.components();
    let n = comp.iter().filter(|&&c| c != u32::MAX).map(|&c| c as usize + 1).max().unwrap_or(0);
    let mut out = vec![
        Component {
            kind: Kind::Wire, vertices: 0, edges: 0, faces: 0, holes: 0, complex_edges: 0, complex_vertices: 0,
            genus: None, flipped_edges: 0, min: [i32::MAX; 3], max: [i32::MIN; 3],
        };
        n
    ];
    let mut one_sided = vec![false; n];
    let mut borders = vec![0usize; n];
    let mut sheets = Sheets { parent: (0..m.faces.len() as u32).map(|i| (i, false)).collect() };
    // Border vertices joined by border edges: one tree per hole.
    let mut rim: Vec<u32> = (0..m.verts.len() as u32).collect();

    for (a, v) in m.verts.iter().enumerate().filter(|(_, v)| v.alive) {
        let c = &mut out[comp[a] as usize];
        c.vertices += 1;
        for k in 0..3 {
            c.min[k] = c.min[k].min(v.pos[k]);
            c.max[k] = c.max[k].max(v.pos[k]);
        }
        let mut wires = 0;
        for &b in &v.nbrs {
            // Faces on the edge, and whether they run from `a` to `b`.
            let mut on: SmallVec<[(u32, bool); 4]> = SmallVec::new();
            for &f in &v.faces {
                let face = &m.faces[f as usize].corners;
                let i = face.iter().position(|x| x.v as usize == a).unwrap();
                if face[(i + 1) % face.len()].v == b {
                    on.push((f, true));
                } else if face[(i + face.len() - 1) % face.len()].v == b {
                    on.push((f, false));
                }
            }
            wires += on.is_empty() as usize;
            if (b as usize) < a {
                continue;
            }
            c.edges += 1;
            match on.len() {
                0 => {}
                1 => {
                    borders[comp[a] as usize] += 1;
                    let (x, y) = (find(&mut rim, a as u32), find(&mut rim, b));
                    rim[x as usize] = y;
                }
                2 => {
                    let turned = on[0].1 == on[1].1;
                    c.flipped_edges += turned as usize;
                    one_sided[comp[a] as usize] |= !sheets.join(on[0].0, on[1].0, turned);
                }
                _ => c.complex_edges += 1,
            }
        }
        // Number of separate fans of faces around the vertex.
        let mut fan: SmallVec<[u32; 16]> = (0..v.nbrs.len() as u32).collect();
        for &f in &v.faces {
            let face = &m.faces[f as usize].corners;
            let i = face.iter().position(|x| x.v as usize == a).unwrap();
            let at = |w: u32| v.nbrs.iter().position(|&x| x == w).unwrap() as u32;
            let (x, y) = (at(face[(i + 1) % face.len()].v), at(face[(i + face.len() - 1) % face.len()].v));
            let (x, y) = (find(&mut fan, x), find(&mut fan, y));
            fan[x as usize] = y;
        }
        let fans = (0..fan.len()).filter(|&i| fan[i] == i as u32).count() - wires;
        c.complex_vertices += (fans + wires.min(1) > 1) as usize;
    }
    for f in m.faces.iter().filter(|f| f.alive) {
        out[comp[f.corners[0].v as usize] as usize].faces += 1;
    }
    let mut on_rim = vec![false; m.verts.len()];
    for (a, v) in m.verts.iter().enumerate().filter(|(_, v)| v.alive) {
        on_rim[a] = v.nbrs.iter().any(|&b| m.edge_face_count(a as u32, b) == 1);
    }
    for a in (0..m.verts.len()).filter(|&a| on_rim[a] && rim[a] == a as u32) {
        out[comp[a] as usize].holes += 1;
    }
    for (i, c) in out.iter_mut().enumerate() {
        c.kind = if c.faces == 0 {
            Kind::Wire
        } else if c.complex_edges + c.complex_vertices > 0 {
            Kind::NonManifold
        } else if borders[i] > 0 {
            Kind::Bordered
        } else {
            Kind::Closed
        };
        if matches!(c.kind, Kind::Closed | Kind::Bordered) && !one_sided[i] {
            let euler = c.vertices as i64 - c.edges as i64 + c.faces as i64;
            c.genus = Some(((2 - euler - c.holes as i64) / 2).max(0) as usize);
        }
    }

    let mut order: Vec<u32> = (0..n as u32).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse((out[i as usize].faces, out[i as usize].vertices)), i));
    let mut rank = vec![0; n];
    order.iter().enumerate().for_each(|(r, &i)| rank[i as usize] = r as u32);
    comp.iter_mut().filter(|c| **c != u32::MAX).for_each(|c| *c = rank[*c as usize]);
    (order.iter().map(|&i| out[i as usize].clone()).collect(), comp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progressive::tests::{asset, grid};
    use polylab_core::poly_mesh::PolyMesh;

    fn of(m: &PolyMesh) -> Vec<Component> {
        analyse(&CodecMesh::build(m, 12, 12, true, false).unwrap().0).0
    }

    /// Grid of `n * k` quads closed in both directions; `twist` mirrors one of the seams.
    fn torus(n: u32, k: u32, twist: bool) -> PolyMesh {
        let mut m = PolyMesh::new();
        for i in 0..n {
            for j in 0..k {
                let (a, b) = (i as f32 / n as f32 * 6.2831855, j as f32 / k as f32 * 6.2831855);
                m.positions.push([(3.0 + b.cos()) * a.cos(), (3.0 + b.cos()) * a.sin(), b.sin()]);
            }
        }
        let id = |i: u32, j: u32| if i == n && twist { (k - j % k) % k } else { (i % n) * k + j % k };
        for i in 0..n {
            for j in 0..k {
                m.push_face(&[id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)], &[], 0);
            }
        }
        m
    }

    #[test]
    fn recognises_surfaces() {
        let cube = &of(&asset("compression/manifold_simple/cube_quads.obj"))[0];
        assert_eq!((cube.kind, cube.genus, cube.holes, cube.flipped_edges), (Kind::Closed, Some(0), 0, 0));
        let sheet = &of(&grid(8, 1))[0];
        assert_eq!((sheet.kind, sheet.genus, sheet.holes), (Kind::Bordered, Some(0), 1));
        let t = &of(&torus(12, 8, false))[0];
        assert_eq!((t.kind, t.genus, t.holes), (Kind::Closed, Some(1), 0));
        let klein = &of(&torus(12, 8, true))[0];
        assert_eq!((klein.kind, klein.genus), (Kind::Closed, None));
        // Three triangles on one edge.
        let wing = &of(&PolyMesh::from_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nv 0 -1 0\nf 1 2 3\nf 2 1 4\nf 1 2 5\n").unwrap())[0];
        assert_eq!((wing.kind, wing.complex_edges), (Kind::NonManifold, 1));
        // Two triangles that touch at a point.
        let pinch = &of(&PolyMesh::from_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nv -1 0 0\nv 0 -1 0\nf 1 2 3\nf 1 4 5\n").unwrap())[0];
        assert_eq!((pinch.kind, pinch.complex_vertices, pinch.complex_edges), (Kind::NonManifold, 1, 0));
    }

    #[test]
    fn separates_components() {
        let c = of(&PolyMesh::from_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nv 5 0 0\nv 6 0 0\nv 9 9 9\nl 4 5\nf 1 2 3\n").unwrap());
        assert_eq!(c.iter().map(|c| (c.kind, c.vertices)).collect::<Vec<_>>(), [(Kind::Bordered, 3), (Kind::Wire, 2), (Kind::Wire, 1)]);
        let w = of(&asset("wall-e/walle with textures.obj"));
        assert_eq!(w.len(), 119);
        assert!(w.windows(2).all(|p| p[0].faces >= p[1].faces));
        assert_eq!(w.iter().map(|c| c.vertices).sum::<usize>(), 9693);
    }
}
