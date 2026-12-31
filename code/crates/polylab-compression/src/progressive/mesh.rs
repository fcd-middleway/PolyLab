//! Working mesh of the codec: an AIF (vertices, edges, faces and their incidences) with
//! dense integer ids and quantized attributes.
//!
//! It accepts any surface mesh: polygons, borders, edges shared by more than two faces,
//! pinched vertices, isolated edges and vertices. An edge is stored as the presence of each
//! end point in the other's `nbrs` list, so there is at most one edge between two vertices.
//! Texture coordinates live on face corners, which is what makes texture seams representable.

use polylab_core::poly_mesh::{PolyMesh, NO_UV};
use smallvec::SmallVec;
use std::collections::HashMap;

pub type Pos = [i32; 3];
pub type Uv = [i32; 2];
pub type Corners = SmallVec<[Corner; 4]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Corner {
    pub v: u32,
    pub uv: Uv,
}

#[derive(Clone, Debug)]
pub struct Face {
    pub corners: Corners,
    pub material: u16,
    pub alive: bool,
}

#[derive(Clone, Debug)]
pub struct Vertex {
    pub pos: Pos,
    pub nbrs: SmallVec<[u32; 8]>,
    pub faces: SmallVec<[u32; 8]>,
    pub alive: bool,
}

/// Maps quantized integers back to floats. One step for the three axes, as the thesis
/// requires, so that directions and distances keep their meaning after quantization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quantizer {
    pub pos_min: [f32; 3],
    pub pos_step: f32,
    pub uv_min: [f32; 2],
    pub uv_step: f32,
}

impl Quantizer {
    pub fn position(&self, p: Pos) -> [f32; 3] {
        std::array::from_fn(|k| self.pos_min[k] + p[k] as f32 * self.pos_step)
    }
    pub fn uv(&self, t: Uv) -> [f32; 2] {
        std::array::from_fn(|k| self.uv_min[k] + t[k] as f32 * self.uv_step)
    }
}

#[derive(Clone, Debug, Default)]
pub struct CodecMesh {
    pub verts: Vec<Vertex>,
    pub faces: Vec<Face>,
    pub num_verts: usize,
    pub num_faces: usize,
    pub num_edges: usize,
}

/// Which vertices become one before coding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Merge {
    Never,
    /// Those with the same quantized position, as in the thesis.
    SamePlace,
    /// Only those with the same exact position, for lossless files.
    SameValue,
}

/// Coordinates before quantization, by vertex and by face.
#[derive(Clone, Debug, Default)]
pub struct Original {
    pub positions: Vec<[f32; 3]>,
    pub uvs: Vec<SmallVec<[(u32, [f32; 2]); 4]>>,
}

pub struct Prepared {
    pub mesh: CodecMesh,
    pub quantizer: Quantizer,
    pub report: PreprocessReport,
    pub original: Original,
    /// Edges added between components.
    pub links: Vec<[u32; 2]>,
}

/// What preprocessing did to the input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreprocessReport {
    pub merged_vertices: usize,
    pub removed_faces: usize,
    pub split_faces: usize,
    pub components: usize,
    pub linked_components: usize,
    pub complex_edges: usize,
    pub border_edges: usize,
    pub isolated_edges: usize,
}

pub fn add3(a: Pos, b: Pos) -> Pos {
    std::array::from_fn(|k| a[k] + b[k])
}
pub fn sub3(a: Pos, b: Pos) -> Pos {
    std::array::from_fn(|k| a[k] - b[k])
}

fn range_of<const N: usize>(it: impl Iterator<Item = [f32; N]>) -> ([f32; N], f32) {
    let (mut lo, mut hi) = ([f32::INFINITY; N], [f32::NEG_INFINITY; N]);
    for p in it {
        for k in 0..N {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if lo[0] > hi[0] {
        return ([0.0; N], 0.0);
    }
    (lo, (0..N).map(|k| hi[k] - lo[k]).fold(0.0, f32::max))
}

impl CodecMesh {
    pub fn add_vertex(&mut self, pos: Pos) -> u32 {
        self.verts.push(Vertex { pos, nbrs: SmallVec::new(), faces: SmallVec::new(), alive: true });
        self.num_verts += 1;
        self.verts.len() as u32 - 1
    }

    pub fn has_edge(&self, a: u32, b: u32) -> bool {
        let (a, b) = if self.verts[a as usize].nbrs.len() <= self.verts[b as usize].nbrs.len() { (a, b) } else { (b, a) };
        self.verts[a as usize].nbrs.contains(&b)
    }

    pub fn add_edge(&mut self, a: u32, b: u32) {
        if a != b && !self.has_edge(a, b) {
            self.verts[a as usize].nbrs.push(b);
            self.verts[b as usize].nbrs.push(a);
            self.num_edges += 1;
        }
    }

    /// Adds a face and registers it on its vertices. Its edges must be added separately.
    pub fn add_face(&mut self, corners: Corners, material: u16) -> u32 {
        let id = self.faces.len() as u32;
        for c in &corners {
            self.verts[c.v as usize].faces.push(id);
        }
        self.faces.push(Face { corners, material, alive: true });
        self.num_faces += 1;
        id
    }

    /// Number of faces that use the edge `ab`.
    pub fn edge_face_count(&self, a: u32, b: u32) -> usize {
        self.verts[a as usize].faces.iter().filter(|&&f| self.faces[f as usize].uses_edge(a, b)).count()
    }

    /// Quantizes and cleans a mesh, see [`CodecMesh::prepare`].
    pub fn build(m: &PolyMesh, qg: u32, qt: u32, merge: bool, link: bool) -> Result<(CodecMesh, Quantizer, PreprocessReport), String> {
        let p = Self::prepare(m, qg, qt, if merge { Merge::SamePlace } else { Merge::Never }, link, false)?;
        Ok((p.mesh, p.quantizer, p.report))
    }

    /// Quantizes and cleans a mesh.
    ///
    /// With `link`, components are joined by isolated edges so that they can be simplified
    /// together (section 3.3.3). The decoder removes these edges at the end. `exact` keeps the
    /// original coordinates.
    pub fn prepare(m: &PolyMesh, qg: u32, qt: u32, merge: Merge, link: bool, exact: bool) -> Result<Prepared, String> {
        if m.positions.iter().flatten().chain(m.uvs.iter().flatten()).any(|v| !v.is_finite()) {
            return Err("The mesh contains invalid coordinates".into());
        }
        let mut rep = PreprocessReport::default();
        let (pos_min, extent) = range_of(m.positions.iter().copied());
        let used_uv = m.corner_uvs.iter().filter(|&&u| u != NO_UV).map(|&u| m.uvs[u as usize]);
        let (uv_min, uv_extent) = range_of(used_uv);
        if !extent.is_finite() || !uv_extent.is_finite() {
            return Err("The mesh is too large to be quantized".into());
        }
        let step = |ext: f32, bits: u32| if ext > 0.0 { ext / ((1u32 << bits) - 1) as f32 } else { 1.0 };
        let q = Quantizer { pos_min, pos_step: step(extent, qg), uv_min, uv_step: step(uv_extent, qt) };
        let quant = |v: f32, lo: f32, st: f32, bits: u32| (((v - lo) / st).round() as i32).clamp(0, (1 << bits) - 1);

        let mut out = CodecMesh::default();
        out.verts.reserve_exact(m.positions.len());
        out.faces.reserve_exact(m.num_faces());
        let mut by_pos: HashMap<[u32; 3], u32> = HashMap::with_capacity(if merge == Merge::Never { 0 } else { m.positions.len() });
        let mut original = exact.then(Original::default);
        let mut remap = Vec::with_capacity(m.positions.len());
        for p in &m.positions {
            let qp: Pos = std::array::from_fn(|k| quant(p[k], pos_min[k], q.pos_step, qg));
            // Adding 0 turns -0 into 0.
            let exact = p.map(|v| v + 0.0);
            let id = match merge {
                Merge::Never => out.add_vertex(qp),
                Merge::SamePlace => *by_pos.entry(qp.map(|v| v as u32)).or_insert_with(|| out.add_vertex(qp)),
                Merge::SameValue => *by_pos.entry(exact.map(f32::to_bits)).or_insert_with(|| out.add_vertex(qp)),
            };
            if let Some(o) = original.as_mut().filter(|o| id as usize == o.positions.len()) {
                o.positions.push(exact);
            }
            remap.push(id);
        }
        rep.merged_vertices = m.positions.len() - out.verts.len();
        drop(by_pos);

        let mut poly: Vec<(Corner, [f32; 2])> = Vec::new();
        for f in 0..m.num_faces() {
            poly.clear();
            for c in m.face(f) {
                let (uv, exact) = match m.corner_uvs[c] {
                    NO_UV => ([0, 0], uv_min),
                    u => {
                        let t = m.uvs[u as usize];
                        (std::array::from_fn(|k| quant(t[k], uv_min[k], q.uv_step, qt)), t.map(|v| v + 0.0))
                    }
                };
                let v = remap[m.corner_vertices[c] as usize];
                if poly.last().map_or(true, |l| l.0.v != v) {
                    poly.push((Corner { v, uv }, exact));
                }
            }
            while poly.len() > 1 && poly[0].0.v == poly[poly.len() - 1].0.v {
                poly.pop();
            }
            if poly.len() < 3 {
                rep.removed_faces += 1;
                // The collapsed face still says that its vertices are connected.
                if poly.len() == 2 {
                    out.add_edge(poly[0].0.v, poly[1].0.v);
                }
                continue;
            }
            let mat = m.face_materials[f];
            let repeats = (1..poly.len()).any(|i| poly[..i].iter().any(|c| c.0.v == poly[i].0.v));
            if !repeats {
                out.insert_polygon(&poly, mat, original.as_mut());
                continue;
            }
            // A polygon that visits a vertex twice is cut into simple loops at that vertex.
            rep.split_faces += 1;
            let mut stack: Vec<(Corner, [f32; 2])> = Vec::new();
            for &c in &poly {
                if let Some(i) = stack.iter().position(|s| s.0.v == c.0.v) {
                    let lp: Vec<_> = stack.drain(i..).collect();
                    if lp.len() >= 3 {
                        out.insert_polygon(&lp, mat, original.as_mut());
                    } else if lp.len() == 2 {
                        out.add_edge(lp[0].0.v, lp[1].0.v);
                    }
                }
                stack.push(c);
            }
            if stack.len() >= 3 {
                out.insert_polygon(&stack, mat, original.as_mut());
            } else if stack.len() == 2 {
                out.add_edge(stack[0].0.v, stack[1].0.v);
            }
        }
        for l in &m.lines {
            out.add_edge(remap[l[0] as usize], remap[l[1] as usize]);
        }

        let comp = out.components();
        rep.components = comp.iter().map(|&c| c as usize + 1).max().unwrap_or(0);
        for a in 0..out.verts.len() as u32 {
            for &b in out.verts[a as usize].nbrs.iter().filter(|&&b| b > a) {
                match out.edge_face_count(a, b) {
                    0 => rep.isolated_edges += 1,
                    1 => rep.border_edges += 1,
                    2 => {}
                    _ => rep.complex_edges += 1,
                }
            }
        }
        let mut links = Vec::new();
        if link && rep.components > 1 {
            links = out.link_components(&comp, rep.components);
            rep.linked_components = rep.components;
        }
        Ok(Prepared { mesh: out, quantizer: q, report: rep, original: original.unwrap_or_default(), links })
    }

    fn insert_polygon(&mut self, poly: &[(Corner, [f32; 2])], material: u16, original: Option<&mut Original>) {
        for i in 0..poly.len() {
            self.add_edge(poly[i].0.v, poly[(i + 1) % poly.len()].0.v);
        }
        self.add_face(poly.iter().map(|c| c.0).collect(), material);
        if let Some(o) = original {
            o.uvs.push(poly.iter().map(|c| (c.0.v, c.1)).collect());
        }
    }

    /// Component number of each vertex, following edges.
    pub fn components(&self) -> Vec<u32> {
        let mut comp = vec![u32::MAX; self.verts.len()];
        let mut stack = Vec::new();
        let mut n = 0;
        for s in 0..self.verts.len() {
            if comp[s] != u32::MAX || !self.verts[s].alive {
                continue;
            }
            comp[s] = n;
            stack.push(s as u32);
            while let Some(v) = stack.pop() {
                for &w in &self.verts[v as usize].nbrs {
                    if comp[w as usize] == u32::MAX {
                        comp[w as usize] = n;
                        stack.push(w);
                    }
                }
            }
            n += 1;
        }
        comp
    }

    /// Joins the components whose barycentres are closest, until everything is connected.
    /// Each edge links the closest vertices of its two components. Returns these edges.
    fn link_components(&mut self, comp: &[u32], n: usize) -> Vec<[u32; 2]> {
        let mut members: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut centre = vec![[0f64; 3]; n];
        for (v, &c) in comp.iter().enumerate() {
            members[c as usize].push(v as u32);
            for k in 0..3 {
                centre[c as usize][k] += self.verts[v].pos[k] as f64;
            }
        }
        for (c, m) in centre.iter_mut().zip(&members) {
            c.iter_mut().for_each(|x| *x /= m.len() as f64);
        }
        let d2 = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>();
        let at = |v: u32| self.verts[v as usize].pos.map(f64::from);
        let nearest = |c: usize, to: [f64; 3]| *members[c].iter().min_by(|&&a, &&b| d2(at(a), to).total_cmp(&d2(at(b), to))).unwrap();
        let closest = |a: usize, b: usize| {
            let (ma, mb) = (&members[a], &members[b]);
            if ma.len() * mb.len() <= 1 << 20 {
                let pairs = ma.iter().flat_map(|&x| mb.iter().map(move |&y| [x, y]));
                return pairs.min_by(|p, q| d2(at(p[0]), at(p[1])).total_cmp(&d2(at(q[0]), at(q[1])))).unwrap();
            }
            // Large components: alternate projections, which settle on close vertices.
            let mut x = nearest(a, centre[b]);
            let mut y = nearest(b, at(x));
            for _ in 0..8 {
                let next = nearest(a, at(y));
                if next == x {
                    break;
                }
                x = next;
                y = nearest(b, at(x));
            }
            [x, y]
        };
        let mut pairs = Vec::with_capacity(n - 1);
        if n <= 4000 {
            // Prim's algorithm: minimum spanning tree of the barycentres.
            let mut best = vec![(f64::INFINITY, 0usize); n];
            let mut done = vec![false; n];
            let mut cur = 0;
            for _ in 1..n {
                done[cur] = true;
                let mut next = (f64::INFINITY, usize::MAX);
                for c in 0..n {
                    if done[c] {
                        continue;
                    }
                    let d = d2(centre[c], centre[cur]);
                    if d < best[c].0 {
                        best[c] = (d, cur);
                    }
                    if best[c].0 < next.0 || next.1 == usize::MAX {
                        next = (best[c].0, c);
                    }
                }
                cur = next.1;
                pairs.push((best[cur].1, cur));
            }
        } else {
            // Too many for a quadratic search: chain them along a Z-order curve.
            let key = |c: usize| {
                (0..21).fold(0u64, |k, b| (0..3).fold(k, |k, a| k | ((centre[c][a] as u64 >> b) & 1) << (3 * b + a)))
            };
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by_cached_key(|&c| key(c));
            pairs.extend(order.windows(2).map(|w| (w[0], w[1])));
        }
        let links: Vec<[u32; 2]> = pairs.into_iter().map(|(a, b)| closest(a, b)).collect();
        links.iter().for_each(|l| self.add_edge(l[0], l[1]));
        links
    }

    /// Removes an edge that no face uses. Returns false if there is none.
    pub fn remove_isolated_edge(&mut self, a: u32, b: u32) -> bool {
        let n = self.verts.len();
        if a as usize >= n || b as usize >= n || a == b || !self.has_edge(a, b) || self.edge_face_count(a, b) > 0 {
            return false;
        }
        self.verts[a as usize].nbrs.retain(|x| *x != b);
        self.verts[b as usize].nbrs.retain(|x| *x != a);
        self.num_edges -= 1;
        true
    }

    /// Checks every incidence. Used by the tests after each operation.
    pub fn validate(&self) -> Result<(), String> {
        let (mut nv, mut nf, mut half) = (0, 0, 0);
        for (i, v) in self.verts.iter().enumerate().filter(|(_, v)| v.alive) {
            nv += 1;
            half += v.nbrs.len();
            for (k, &w) in v.nbrs.iter().enumerate() {
                let wv = &self.verts[w as usize];
                if w as usize == i || !wv.alive || !wv.nbrs.contains(&(i as u32)) || v.nbrs[..k].contains(&w) {
                    return Err(format!("bad edge {i}-{w}"));
                }
            }
            for &f in &v.faces {
                let f = &self.faces[f as usize];
                if !f.alive || !f.corners.iter().any(|c| c.v as usize == i) {
                    return Err(format!("vertex {i} lists a face that does not use it"));
                }
            }
        }
        for (i, f) in self.faces.iter().enumerate().filter(|(_, f)| f.alive) {
            nf += 1;
            let n = f.corners.len();
            if n < 3 {
                return Err(format!("face {i} has {n} corners"));
            }
            for k in 0..n {
                let (a, b) = (f.corners[k].v, f.corners[(k + 1) % n].v);
                if !self.verts[a as usize].alive || !self.has_edge(a, b)
                    || self.verts[a as usize].faces.iter().filter(|&&g| g as usize == i).count() != 1
                {
                    return Err(format!("face {i} is not consistent with its vertices"));
                }
            }
        }
        if (nv, nf, half) != (self.num_verts, self.num_faces, 2 * self.num_edges) {
            return Err("element counts are wrong".into());
        }
        Ok(())
    }

    /// Description of the mesh that does not depend on ids, to compare two meshes exactly.
    #[allow(clippy::type_complexity)]
    pub fn canonical(&self) -> (Vec<Pos>, Vec<[Pos; 2]>, Vec<(u16, Vec<(Pos, Uv)>)>) {
        let mut v: Vec<Pos> = self.verts.iter().filter(|v| v.alive).map(|v| v.pos).collect();
        v.sort_unstable();
        let mut e = Vec::with_capacity(self.num_edges);
        for a in self.verts.iter().filter(|v| v.alive) {
            for &b in &a.nbrs {
                let b = self.verts[b as usize].pos;
                if a.pos <= b {
                    e.push([a.pos, b]);
                }
            }
        }
        e.sort_unstable();
        let mut f: Vec<_> = self.faces.iter().filter(|f| f.alive)
            .map(|f| {
                let c: Vec<(Pos, Uv)> = f.corners.iter().map(|c| (self.verts[c.v as usize].pos, c.uv)).collect();
                let best = (0..c.len())
                    .map(|r| c[r..].iter().chain(&c[..r]).copied().collect::<Vec<_>>())
                    .min()
                    .unwrap();
                (f.material, best)
            })
            .collect();
        f.sort_unstable();
        (v, e, f)
    }
}

impl Face {
    pub fn index_of(&self, v: u32) -> Option<usize> {
        self.corners.iter().position(|c| c.v == v)
    }
    pub fn uses_edge(&self, a: u32, b: u32) -> bool {
        let n = self.corners.len();
        self.index_of(a).is_some_and(|i| self.corners[(i + 1) % n].v == b || self.corners[(i + n - 1) % n].v == b)
    }
}
