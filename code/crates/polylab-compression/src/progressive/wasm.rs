//! JavaScript API of the progressive codec. Meant to run in a Web Worker, since compressing
//! takes from a fraction of a second to a minute.

use super::*;
use crate::progressive::{mesh::CodecMesh, topology::{analyse, Component}};
use polylab_core::poly_mesh::{parse_mtl_diffuse, ObjReader, PolyMesh};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

type Js<T> = Result<T, JsValue>;
fn js_err(e: impl ToString) -> JsValue {
    js_sys::Error::new(&e.to_string()).into()
}
fn to_js<T: Serialize>(v: &T) -> Js<JsValue> {
    // Maps and flattened structures become plain objects.
    v.serialize(&serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true)).map_err(js_err)
}

/// Triangle buffers ready for the GPU.
#[wasm_bindgen]
pub struct MeshBuffers(RenderMesh);

#[wasm_bindgen]
impl MeshBuffers {
    #[wasm_bindgen(getter)]
    pub fn positions(&self) -> Vec<f32> {
        self.0.positions.clone()
    }
    #[wasm_bindgen(getter)]
    pub fn normals(&self) -> Vec<f32> {
        self.0.normals.clone()
    }
    #[wasm_bindgen(getter)]
    pub fn uvs(&self) -> Vec<f32> {
        self.0.uvs.clone()
    }
    #[wasm_bindgen(getter)]
    pub fn indices(&self) -> Vec<u32> {
        self.0.indices.clone()
    }
    /// Flattened `(material, first index, index count)`.
    #[wasm_bindgen(getter)]
    pub fn groups(&self) -> Vec<u32> {
        self.0.groups.iter().flat_map(|g| [g.0 as u32, g.1, g.2]).collect()
    }
}

#[wasm_bindgen]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    rgba: Vec<u8>,
}

#[wasm_bindgen]
impl Pixels {
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.rgba)
    }
}

#[derive(Serialize)]
struct TextureRequest {
    file: String,
    materials: Vec<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceInfo {
    vertices: usize,
    faces: usize,
    edges: usize,
    triangles: usize,
    quads: usize,
    polygons: usize,
    has_uvs: bool,
    materials: Vec<String>,
    material_libs: Vec<String>,
    components: usize,
    merged_vertices: usize,
    removed_faces: usize,
    split_faces: usize,
    border_edges: usize,
    complex_edges: usize,
    isolated_edges: usize,
    /// Connected components, the largest first (at most `MAX_LISTED`).
    parts: Vec<Part>,
    /// Number of components of each kind.
    kinds: std::collections::BTreeMap<String, usize>,
}

const MAX_LISTED: usize = 200;

#[derive(Serialize)]
struct Part {
    #[serde(flatten)]
    component: Component,
    /// Box in model units.
    from: [f32; 3],
    to: [f32; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsOptions {
    position_bits: u32,
    uv_bits: u32,
    metric: String,
    alpha: f32,
    texture_floor: u8,
    merge_vertices: bool,
    link_components: bool,
    lossless: bool,
    /// Thesis, Gain or Proportional.
    multiplex: String,
    views: usize,
}

impl Default for JsOptions {
    fn default() -> Self {
        let o = Options::default();
        Self {
            position_bits: o.position_bits,
            uv_bits: o.uv_bits,
            metric: "Combined".into(),
            alpha: o.alpha,
            texture_floor: o.texture_floor,
            merge_vertices: true,
            link_components: false,
            lossless: false,
            multiplex: "Thesis".into(),
            views: 12,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsReport {
    vertices: usize,
    faces: usize,
    waves: usize,
    levels: usize,
    packets: usize,
    header_bytes: usize,
    mesh_bytes: usize,
    /// Selection, geometry, connectivity, texture coordinates.
    parts: Vec<f64>,
    texture_bytes: usize,
    total_bytes: usize,
}

/// A mesh loaded for compression, with its textures.
#[wasm_bindgen]
pub struct CompressionSource {
    mesh: PolyMesh,
    textures: Vec<InputTexture>,
    result: Option<Vec<u8>>,
    reference: std::cell::OnceCell<RenderMesh>,
}

/// Reads an OBJ file piece by piece.
#[wasm_bindgen]
pub struct ObjLoader(ObjReader);

#[wasm_bindgen]
impl ObjLoader {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> ObjLoader {
        console_error_panic_hook::set_once();
        Self(ObjReader::default())
    }
    pub fn push(&mut self, bytes: &[u8]) -> Js<()> {
        self.0.push(bytes).map_err(js_err)
    }
    pub fn vertices(&self) -> usize {
        self.0.counts().0
    }
    pub fn finish(self) -> Js<CompressionSource> {
        Ok(CompressionSource { mesh: self.0.finish().map_err(js_err)?, textures: vec![], result: None, reference: Default::default() })
    }
}

/// Beyond this number of vertices, the original is shown as a lighter preview, and the error
/// of the decoded model is not measured: both would need as much memory as the codec itself.
const LARGE: usize = 1_000_000;
const PREVIEW_CELLS: u32 = 512;

#[wasm_bindgen]
impl CompressionSource {

    /// Topology report, as computed by the preprocessing.
    pub fn info(&self) -> Js<JsValue> {
        let (c, q, r) = CodecMesh::build(&self.mesh, 20, 20, true, false).map_err(js_err)?;
        let (components, _) = analyse(&c);
        let mut kinds = std::collections::BTreeMap::new();
        for k in &components {
            *kinds.entry(format!("{:?}", k.kind)).or_insert(0) += 1;
        }
        let mut degree = [0usize; 3];
        for f in 0..self.mesh.num_faces() {
            degree[self.mesh.face(f).len().min(5) - 3] += 1;
        }
        to_js(&SourceInfo {
            vertices: c.num_verts,
            faces: c.num_faces,
            edges: c.num_edges,
            triangles: degree[0],
            quads: degree[1],
            polygons: degree[2],
            has_uvs: self.mesh.has_uvs(),
            materials: self.mesh.materials.clone(),
            material_libs: self.mesh.material_libs.clone(),
            components: r.components,
            merged_vertices: r.merged_vertices,
            removed_faces: r.removed_faces,
            split_faces: r.split_faces,
            border_edges: r.border_edges,
            complex_edges: r.complex_edges,
            isolated_edges: r.isolated_edges,
            kinds,
            parts: components.into_iter().take(MAX_LISTED)
                .map(|c| Part { from: q.position(c.min), to: q.position(c.max), component: c })
                .collect(),
        })
    }

    /// Diffuse images that an MTL file asks for, with the materials of this mesh using them.
    pub fn texture_requests(&self, mtl: &str) -> Js<JsValue> {
        let mut out: Vec<TextureRequest> = vec![];
        for (mat, file) in parse_mtl_diffuse(mtl) {
            let Some(id) = self.mesh.materials.iter().position(|m| *m == mat) else { continue };
            match out.iter_mut().find(|t| t.file == file) {
                Some(t) => t.materials.push(id as u16),
                None => out.push(TextureRequest { file, materials: vec![id as u16] }),
            }
        }
        to_js(&out)
    }

    pub fn add_texture(&mut self, name: String, width: u32, height: u32, rgba: Vec<u8>, materials: Vec<u16>) {
        self.textures.push(InputTexture { name, width, height, rgba, materials });
    }

    /// The original, for display.
    pub fn buffers(&self) -> Js<MeshBuffers> {
        if self.is_large() {
            return Ok(MeshBuffers(RenderMesh::preview(&self.mesh, PREVIEW_CELLS)));
        }
        self.reference().map(|r| MeshBuffers(r.clone()))
    }

    pub fn is_large(&self) -> bool {
        self.mesh.positions.len() > LARGE
    }

    fn reference(&self) -> Js<&RenderMesh> {
        if let Some(r) = self.reference.get() {
            return Ok(r);
        }
        let (c, q, _) = CodecMesh::build(&self.mesh, 20, 20, true, false).map_err(js_err)?;
        Ok(self.reference.get_or_init(|| RenderMesh::new(&c, &q)))
    }

    /// Compresses and returns a report; the file is then given by `take_result`.
    /// `progress(stage, fraction)` is called along the way.
    pub fn compress(&mut self, options: JsValue, progress: &js_sys::Function) -> Js<JsValue> {
        let o: JsOptions = if options.is_undefined() { Default::default() } else { serde_wasm_bindgen::from_value(options).map_err(js_err)? };
        let opt = Options {
            position_bits: o.position_bits,
            uv_bits: o.uv_bits,
            metric: MetricKind::from_name(&o.metric).ok_or_else(|| js_err(format!("Unknown metric: {}", o.metric)))?,
            alpha: o.alpha.clamp(0.0, 1.0),
            texture_floor: o.texture_floor,
            merge_vertices: o.merge_vertices,
            link_components: o.link_components,
            lossless: o.lossless,
            multiplex: match o.multiplex.as_str() {
                "Thesis" => Multiplex::Thesis { views: o.views },
                "Gain" => Multiplex::Gain { views: o.views },
                "Proportional" => Multiplex::Proportional,
                other => return Err(js_err(format!("Unknown packet order: {other}"))),
            },
            ..Default::default()
        };
        let (bytes, r) = compress(&self.mesh, &self.textures, &opt, &mut |stage, f| {
            let _ = progress.call2(&JsValue::NULL, &stage.into(), &f.into());
        })
        .map_err(js_err)?;
        self.result = Some(bytes);
        to_js(&JsReport {
            vertices: r.vertices,
            faces: r.faces,
            waves: r.waves,
            levels: r.levels,
            packets: r.packets,
            header_bytes: r.header_bytes,
            mesh_bytes: r.mesh_bytes,
            parts: r.parts.to_vec(),
            texture_bytes: r.texture_bytes,
            total_bytes: r.total_bytes,
        })
    }

    pub fn take_result(&mut self) -> Vec<u8> {
        self.result.take().unwrap_or_default()
    }

    /// Geometric error of the decoder's current level: `[rms, max]` as fractions of the
    /// diagonal, or nothing while there is no face to compare.
    pub fn error_of(&self, decoder: &StreamDecoder) -> Js<Vec<f32>> {
        if self.is_large() {
            return Ok(vec![]);
        }
        let Some(m) = decoder.0.render_mesh() else { return Ok(vec![]) };
        Ok(geometric_error(self.reference()?, &m).map_or(vec![], |e| vec![e.rms, e.max]))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsHeader {
    vertices: usize,
    faces: usize,
    mesh_packets: usize,
    waves: usize,
    /// Packets applied at the end of each level of detail.
    levels: Vec<usize>,
    lossless: bool,
    texture_packets: usize,
    position_bits: u8,
    uv_bits: u8,
    has_uv: bool,
    /// Box of the full model.
    min: [f32; 3],
    max: [f32; 3],
    textures: Vec<String>,
    /// Texture of each material, or -1.
    material_textures: Vec<i32>,
}

/// Incremental decoder.
#[wasm_bindgen]
pub struct StreamDecoder(Decoder);

#[wasm_bindgen]
impl StreamDecoder {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> StreamDecoder {
        console_error_panic_hook::set_once();
        Self(Decoder::new())
    }
    pub fn push(&mut self, bytes: &[u8]) {
        self.0.push(bytes);
    }
    /// Applies one packet. Returns -3 if it has not arrived (or at the end), -2 for the
    /// header, -1 for a mesh refinement, or the number of the refined texture.
    pub fn step(&mut self) -> Js<i32> {
        self.expand(usize::MAX)
    }
    /// Same, but splits at most `max` vertices of a wave.
    pub fn expand(&mut self, max: usize) -> Js<i32> {
        Ok(match self.0.expand(max.max(1)).map_err(js_err)? {
            None => -3,
            Some(Event::Header) => -2,
            Some(Event::Mesh) => -1,
            Some(Event::Texture(t)) => t as i32,
        })
    }
    /// Vertices split and to split in the wave being applied, or nothing between two waves.
    pub fn wave_progress(&self) -> Vec<u32> {
        self.0.wave_progress().map_or(vec![], |(a, b)| vec![a as u32, b as u32])
    }
    /// Independent copy, to come back to this point later.
    pub fn snapshot(&self) -> StreamDecoder {
        Self(self.0.clone())
    }
    pub fn header(&self) -> Js<JsValue> {
        let Some(h) = self.0.header() else { return Ok(JsValue::NULL) };
        to_js(&JsHeader {
            vertices: h.vertices,
            faces: h.faces,
            mesh_packets: h.mesh_packets,
            waves: h.waves(),
            levels: h.levels.clone(),
            lossless: h.lossless,
            texture_packets: h.texture_packets,
            position_bits: h.position_bits,
            uv_bits: h.uv_bits,
            has_uv: h.has_uv,
            min: h.quantizer.pos_min,
            max: h.quantizer.position(h.extent.map(|v| v as i32)),
            textures: h.texture_names.clone(),
            material_textures: h.materials.iter().map(|m| m.1.map_or(-1, |t| t as i32)).collect(),
        })
    }
    #[wasm_bindgen(getter)]
    pub fn mesh_done(&self) -> usize {
        self.0.mesh_done
    }
    #[wasm_bindgen(getter)]
    pub fn texture_done(&self) -> usize {
        self.0.texture_done
    }
    #[wasm_bindgen(getter)]
    pub fn consumed(&self) -> usize {
        self.0.consumed()
    }
    #[wasm_bindgen(getter)]
    pub fn finished(&self) -> bool {
        self.0.finished()
    }
    #[wasm_bindgen(getter)]
    pub fn vertices(&self) -> usize {
        self.0.mesh().map_or(0, |m| m.num_verts)
    }
    #[wasm_bindgen(getter)]
    pub fn faces(&self) -> usize {
        self.0.mesh().map_or(0, |m| m.num_faces)
    }
    pub fn buffers(&self) -> Option<MeshBuffers> {
        self.0.render_mesh().map(MeshBuffers)
    }
    /// Isolated vertices and edges without face, as small solids.
    pub fn skeleton(&self, thickness: f32) -> Option<MeshBuffers> {
        let h = self.0.header()?;
        let frame = [h.quantizer.position([0; 3]), h.quantizer.position(h.extent.map(|v| v as i32))];
        Some(MeshBuffers(RenderMesh::skeleton(self.0.mesh()?, &h.quantizer, frame, thickness)))
    }
    /// The current level as OBJ text.
    pub fn to_obj(&self, material_lib: &str) -> String {
        let Some(mut m) = self.0.to_poly_mesh() else { return String::new() };
        if !material_lib.is_empty() {
            m.material_libs.push(material_lib.into());
        }
        m.to_obj()
    }
    pub fn texture(&self, index: usize, max_size: u32) -> Option<Pixels> {
        self.0.texture(index).map(|t| {
            let (width, height, rgba) = t.to_rgba(max_size);
            Pixels { width, height, rgba }
        })
    }
}
