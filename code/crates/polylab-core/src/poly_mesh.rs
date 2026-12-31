//! General polygonal mesh with per-corner texture coordinates and materials.
//!
//! [`crate::Mesh`] is triangle-only and stores attributes per vertex, which is what the
//! viewer needs. Compression needs the mesh as authored: polygons of any degree, texture
//! seams (one vertex, several UVs), isolated vertices and edges, and any non-manifold
//! connectivity. `PolyMesh` keeps all of that, in flat arrays.

use std::collections::HashMap;

/// Marks a corner without texture coordinates.
pub const NO_UV: u32 = u32::MAX;

#[derive(Debug, Clone, Default)]
pub struct PolyMesh {
    pub positions: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Face `f` owns corners `face_offsets[f]..face_offsets[f + 1]`.
    pub face_offsets: Vec<u32>,
    pub corner_vertices: Vec<u32>,
    /// Same length as `corner_vertices`; `NO_UV` when the corner has none.
    pub corner_uvs: Vec<u32>,
    pub face_materials: Vec<u16>,
    /// Edges that belong to no face (OBJ `l` elements).
    pub lines: Vec<[u32; 2]>,
    pub materials: Vec<String>,
    pub material_libs: Vec<String>,
}

impl PolyMesh {
    pub fn new() -> Self {
        Self { face_offsets: vec![0], ..Default::default() }
    }

    pub fn num_faces(&self) -> usize {
        self.face_offsets.len().saturating_sub(1)
    }

    pub fn has_uvs(&self) -> bool {
        self.corner_uvs.iter().any(|&u| u != NO_UV)
    }

    pub fn face(&self, f: usize) -> std::ops::Range<usize> {
        self.face_offsets[f] as usize..self.face_offsets[f + 1] as usize
    }

    /// Appends a face. `uvs` must be empty or as long as `vertices`.
    pub fn push_face(&mut self, vertices: &[u32], uvs: &[u32], material: u16) {
        if self.face_offsets.is_empty() {
            self.face_offsets.push(0);
        }
        self.corner_vertices.extend_from_slice(vertices);
        if uvs.len() == vertices.len() {
            self.corner_uvs.extend_from_slice(uvs);
        } else {
            self.corner_uvs.extend(vertices.iter().map(|_| NO_UV));
        }
        self.face_offsets.push(self.corner_vertices.len() as u32);
        self.face_materials.push(material);
    }

    /// Parses a Wavefront OBJ file, keeping polygons, UVs, materials and lines.
    pub fn from_obj(content: &str) -> Result<PolyMesh, String> {
        let mut m = PolyMesh::new();
        let mut material_ids: HashMap<String, u16> = HashMap::new();
        let mut current = 0u16;
        let (mut fv, mut fu): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());

        for (i, raw) in content.lines().enumerate() {
            let line = raw.trim();
            let (key, rest) = match line.split_once(char::is_whitespace) {
                Some((k, r)) => (k, r.trim()),
                None => continue,
            };
            let err = |what: &str| format!("Line {}: {} ('{}')", i + 1, what, line);
            match key {
                "v" => {
                    let mut it = rest.split_ascii_whitespace();
                    let mut p = [0f32; 3];
                    for c in &mut p {
                        *c = it.next().and_then(|s| s.parse().ok()).filter(|v: &f32| v.is_finite())
                            .ok_or_else(|| err("invalid vertex"))?;
                    }
                    m.positions.push(p);
                }
                "vt" => {
                    let mut it = rest.split_ascii_whitespace();
                    let u: f32 = it.next().and_then(|s| s.parse().ok()).ok_or_else(|| err("invalid texture coordinate"))?;
                    let v: f32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                    if !u.is_finite() || !v.is_finite() {
                        return Err(err("invalid texture coordinate"));
                    }
                    m.uvs.push([u, v]);
                }
                "f" => {
                    fv.clear();
                    fu.clear();
                    for tok in rest.split_ascii_whitespace() {
                        if tok.starts_with('#') {
                            break;
                        }
                        let mut parts = tok.split('/');
                        fv.push(resolve(parts.next(), m.positions.len()).ok_or_else(|| err("invalid vertex index"))?);
                        match parts.next() {
                            Some(t) if !t.is_empty() => {
                                fu.push(resolve(Some(t), m.uvs.len()).ok_or_else(|| err("invalid texture index"))?)
                            }
                            _ => {}
                        }
                    }
                    if fv.len() < 3 {
                        return Err(err("a face needs at least 3 vertices"));
                    }
                    m.push_face(&fv, &fu, current);
                }
                "l" => {
                    let mut prev = None;
                    for tok in rest.split_ascii_whitespace() {
                        let v = resolve(tok.split('/').next(), m.positions.len()).ok_or_else(|| err("invalid vertex index"))?;
                        if let Some(p) = prev {
                            m.lines.push([p, v]);
                        }
                        prev = Some(v);
                    }
                }
                "usemtl" => {
                    current = match material_ids.get(rest) {
                        Some(&id) => id,
                        None => {
                            // Faces listed before any `usemtl` keep their own unnamed material.
                            if m.materials.is_empty() && m.num_faces() > 0 {
                                m.materials.push(String::new());
                            }
                            let id = u16::try_from(m.materials.len()).map_err(|_| err("too many materials"))?;
                            m.materials.push(rest.to_string());
                            material_ids.insert(rest.to_string(), id);
                            id
                        }
                    };
                }
                "mtllib" => m.material_libs.push(rest.to_string()),
                _ => {}
            }
        }
        if m.positions.is_empty() {
            return Err("No geometry found in this OBJ file".into());
        }
        if m.materials.is_empty() {
            m.materials.push(String::new());
        }
        Ok(m)
    }

    /// Writes the mesh back as OBJ.
    pub fn to_obj(&self) -> String {
        use std::fmt::Write;
        let mut s = String::with_capacity(self.positions.len() * 32 + self.corner_vertices.len() * 12);
        s.push_str("# PolyLab OBJ Export\n");
        for l in &self.material_libs {
            let _ = writeln!(s, "mtllib {l}");
        }
        for p in &self.positions {
            let _ = writeln!(s, "v {} {} {}", p[0], p[1], p[2]);
        }
        for t in &self.uvs {
            let _ = writeln!(s, "vt {} {}", t[0], t[1]);
        }
        let mut mat = None;
        for f in 0..self.num_faces() {
            let fm = self.face_materials[f];
            if mat != Some(fm) {
                mat = Some(fm);
                if let Some(name) = self.materials.get(fm as usize).filter(|n| !n.is_empty()) {
                    let _ = writeln!(s, "usemtl {name}");
                }
            }
            s.push('f');
            for c in self.face(f) {
                let _ = write!(s, " {}", self.corner_vertices[c] + 1);
                if self.corner_uvs[c] != NO_UV {
                    let _ = write!(s, "/{}", self.corner_uvs[c] + 1);
                }
            }
            s.push('\n');
        }
        for l in &self.lines {
            let _ = writeln!(s, "l {} {}", l[0] + 1, l[1] + 1);
        }
        s
    }
}

/// OBJ indices are 1-based, or negative to count back from the last element.
fn resolve(tok: Option<&str>, len: usize) -> Option<u32> {
    let i: i64 = tok?.parse().ok()?;
    let r = if i > 0 { i - 1 } else if i < 0 { len as i64 + i } else { return None };
    (r >= 0 && (r as usize) < len).then_some(r as u32)
}

/// Returns `(material name, diffuse texture file)` pairs from an MTL file.
pub fn parse_mtl_diffuse(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in content.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("newmtl ") {
            current = name.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("map_Kd ") {
            // Skip `-option value...` prefixes; file names may contain spaces.
            let mut rest = rest.trim();
            while rest.starts_with('-') {
                let mut it = rest.splitn(3, char::is_whitespace);
                let opt = it.next().unwrap_or("");
                let nargs = match opt { "-o" | "-s" | "-t" => 3, "-mm" => 2, _ => 1 };
                rest = rest[opt.len()..].trim_start();
                for _ in 0..nargs {
                    match rest.split_once(char::is_whitespace) {
                        Some((tok, r)) if opt == "-clamp" || opt == "-blendu" || opt == "-blendv" || opt == "-imfchan"
                            || tok.parse::<f32>().is_ok() => rest = r.trim_start(),
                        _ => break,
                    }
                }
            }
            out.push((current.clone(), rest.to_string()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_polygons_uvs_lines_and_negative_indices() {
        let m = PolyMesh::from_obj(
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl a b\nf -4/1 2/2 3/3/9 4/4\nl 1 3 4\n",
        ).unwrap();
        assert_eq!(m.num_faces(), 1);
        assert_eq!(m.corner_vertices, [0, 1, 2, 3]);
        assert_eq!(m.corner_uvs, [0, 1, 2, 3]);
        assert_eq!(m.lines, [[0, 2], [2, 3]]);
        assert_eq!(m.materials, ["a b"]);
        let again = PolyMesh::from_obj(&m.to_obj()).unwrap();
        assert_eq!(again.corner_vertices, m.corner_vertices);
        assert_eq!(again.corner_uvs, m.corner_uvs);
    }

    #[test]
    fn rejects_bad_indices() {
        assert!(PolyMesh::from_obj("v 0 0 0\nv 1 0 0\nf 1 2 3\n").is_err());
        assert!(PolyMesh::from_obj("v 0 0 0\nv 1 0 0\nv 1 1 0\nf 1 2 0\n").is_err());
        assert!(PolyMesh::from_obj("v nan 0 0\n").is_err());
    }

    #[test]
    fn mtl_diffuse_maps() {
        let r = parse_mtl_diffuse("newmtl A\nmap_Kd my tex.png\nnewmtl B\nmap_Kd -s 1 1 1 b.png\n");
        assert_eq!(r, [("A".into(), "my tex.png".into()), ("B".to_string(), "b.png".to_string())]);
    }
}
