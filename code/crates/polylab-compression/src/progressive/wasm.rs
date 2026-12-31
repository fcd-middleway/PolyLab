//! JavaScript API of the progressive codec. Meant to run in a Web Worker, since compressing
//! takes from a fraction of a second to a minute.

use super::*;
use crate::progressive::mesh::CodecMesh;
use polylab_core::poly_mesh::{parse_mtl_diffuse, PolyMesh};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

type Js<T> = Result<T, JsValue>;
fn js_err(e: impl ToString) -> JsValue {
    js_sys::Error::new(&e.to_string()).into()
}
fn to_js<T: Serialize>(v: &T) -> Js<JsValue> {
    serde_wasm_bindgen::to_value(v).map_err(js_err)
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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsOptions {
    position_bits: u32,
    uv_bits: u32,
    metric: String,
    alpha: f32,
    texture_floor: u8,
    link_components: bool,
    perceptual: bool,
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
            link_components: false,
            perceptual: true,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsReport {
    vertices: usize,
    faces: usize,
    waves: usize,
    packets: usize,
    header_bytes: usize,
    mesh_bytes: usize,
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

#[wasm_bindgen]
impl CompressionSource {
    #[wasm_bindgen(constructor)]
    pub fn new(obj: &str) -> Js<CompressionSource> {
        console_error_panic_hook::set_once();
        Ok(Self { mesh: PolyMesh::from_obj(obj).map_err(js_err)?, textures: vec![], result: None, reference: Default::default() })
    }

    /// Topology report, as computed by the preprocessing.
    pub fn info(&self) -> Js<JsValue> {
        let (c, _, r) = CodecMesh::build(&self.mesh, 20, 20, true, false).map_err(js_err)?;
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
        self.reference().map(|r| MeshBuffers(r.clone()))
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
            link_components: o.link_components,
            perceptual: o.perceptual,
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
            packets: r.packets,
            header_bytes: r.header_bytes,
            mesh_bytes: r.mesh_bytes,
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
        Ok(match self.0.step().map_err(js_err)? {
            None => -3,
            Some(Event::Header) => -2,
            Some(Event::Mesh) => -1,
            Some(Event::Texture(t)) => t as i32,
        })
    }
    pub fn header(&self) -> Js<JsValue> {
        let Some(h) = self.0.header() else { return Ok(JsValue::NULL) };
        to_js(&JsHeader {
            vertices: h.vertices,
            faces: h.faces,
            mesh_packets: h.mesh_packets,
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
