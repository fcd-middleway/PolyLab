//! Compressed file: layout, encoder and incremental decoder. See `docs/COMPRESSION/FORMAT.md`.
//!
//! ```text
//! "PLYC" version  header_len  header  packet*
//! packet = varint(length * 2 + type)  payload      type: 0 = mesh wave, 1 = texture
//! ```

use super::exact::{code_final, Exact};
use super::mesh::*;
use super::metrics::{Metric, MetricKind};
use super::perceptual::{self, Cameras, Luma, Reference};
use super::render_mesh::RenderMesh;
use super::simplify::{decimate, WaveSize};
use super::texture::{TextureInfo, TextureState};
use super::wave_codec::*;
use crate::entropy::binary::{BinaryDecoder, BinaryEncoder, DecoderState, PARTS};
use polylab_core::PolyMesh;
use smallvec::SmallVec;
use std::sync::Arc;

pub const MAGIC: &[u8; 4] = b"PLYC";
pub const VERSION: u8 = 3;

/// How much each level of detail grows the part of the file read so far.
const LEVEL_GROWTH: f32 = 1.5;

#[derive(Clone, Debug)]
pub struct Options {
    /// Bits per coordinate (`QG`).
    pub position_bits: u32,
    /// Bits per texture coordinate (`QT`).
    pub uv_bits: u32,
    pub metric: MetricKind,
    /// Share of geometry in the combined metric.
    pub alpha: f32,
    pub wave: WaveSize,
    pub merge_vertices: bool,
    pub link_components: bool,
    /// Restores the original coordinates exactly, not only their quantized values.
    pub lossless: bool,
    /// Lowest texture priority kept; 0 is lossless.
    pub texture_floor: u8,
    pub multiplex: Multiplex,
}

/// How mesh and texture packets are interleaved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Multiplex {
    /// Section 3.8 of the thesis: at each step, the packet with the largest MS-SSIM score per
    /// byte, averaged over `views` directions (42 in the thesis).
    Thesis { views: usize },
    /// The packets with the largest *gain* in score per byte, looking several texture packets
    /// ahead. Not in the thesis.
    Gain { views: usize },
    /// The same fraction of both at any time, without looking at the result.
    Proportional,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            position_bits: 12,
            uv_bits: 12,
            metric: MetricKind::Combined,
            alpha: 0.5,
            wave: WaveSize::Dynamic(1.0),
            merge_vertices: true,
            link_components: false,
            lossless: false,
            texture_floor: 4,
            // Fewer views than the 42 of the thesis: the order is the same, 4 times faster.
            multiplex: Multiplex::Thesis { views: 12 },
        }
    }
}

/// An image and the materials that use it.
pub struct InputTexture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub materials: Vec<u16>,
}

#[derive(Clone, Debug, Default)]
pub struct CompressionReport {
    pub vertices: usize,
    pub faces: usize,
    pub edges: usize,
    pub waves: usize,
    /// Levels of detail, each made of one or more packets.
    pub levels: usize,
    pub packets: usize,
    pub header_bytes: usize,
    pub mesh_bytes: usize,
    /// Bits spent on the choice of the vertices to split, on positions, on edges and faces, and
    /// on texture coordinates.
    pub parts: [f64; PARTS],
    pub texture_bytes: usize,
    pub total_bytes: usize,
    pub preprocess: PreprocessReport,
}

struct Writer(Vec<u8>);
impl Writer {
    fn varint(&mut self, mut v: u64) {
        while v >= 128 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    fn f32(&mut self, v: f32) {
        self.0.extend(v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.varint(s.len() as u64);
        self.0.extend(s.as_bytes());
    }
}

struct Reader<'a>(&'a [u8]);
const BAD_HEADER: &str = "Corrupt compressed file (invalid header)";
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.0.len() {
            return Err(BAD_HEADER.into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn varint(&mut self) -> Result<u64, String> {
        match varint(self.0) {
            Ok(Some((v, n))) => {
                self.0 = &self.0[n..];
                Ok(v)
            }
            _ => Err(BAD_HEADER.into()),
        }
    }
    fn size(&mut self) -> Result<usize, String> {
        usize::try_from(self.varint()?).ok().filter(|&v| v < 1 << 31).ok_or_else(|| BAD_HEADER.into())
    }
    fn f32(&mut self) -> Result<f32, String> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().unwrap());
        if v.is_finite() { Ok(v) } else { Err(BAD_HEADER.into()) }
    }
    fn str(&mut self) -> Result<String, String> {
        let n = self.size()?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| BAD_HEADER.into())
    }
}

/// `Ok(None)` when more bytes are needed.
fn varint(b: &[u8]) -> Result<Option<(u64, usize)>, String> {
    let mut v = 0u64;
    for (i, &x) in b.iter().enumerate().take(9) {
        v |= ((x & 127) as u64) << (7 * i);
        if x < 128 {
            return Ok(Some((v, i + 1)));
        }
    }
    if b.len() >= 9 { Err("Corrupt compressed file (invalid length)".into()) } else { Ok(None) }
}

fn write_base(w: &mut Writer, m: &CodecMesh) {
    w.varint(m.verts.len() as u64);
    w.varint(m.num_edges as u64);
    w.varint(m.faces.len() as u64);
    let zig = |v: i32| ((v << 1) ^ (v >> 31)) as u32 as u64;
    let mut prev = [0; 3];
    for v in &m.verts {
        for k in 0..3 {
            w.varint(zig(v.pos[k] - prev[k]));
        }
        prev = v.pos;
    }
    for (i, v) in m.verts.iter().enumerate() {
        for &n in v.nbrs.iter().filter(|&&n| n as usize > i) {
            w.varint(i as u64);
            w.varint(n as u64);
        }
    }
    for f in &m.faces {
        w.varint(f.corners.len() as u64);
        w.varint(f.material as u64);
        for c in &f.corners {
            w.varint(c.v as u64);
            w.varint(zig(c.uv[0]));
            w.varint(zig(c.uv[1]));
        }
    }
}

fn read_base(r: &mut Reader, materials: u32) -> Result<CodecMesh, String> {
    let bad = || BAD_HEADER.to_string();
    let (nv, ne, nf) = (r.size()?, r.size()?, r.size()?);
    if nv > r.0.len() || ne > r.0.len() || nf > r.0.len() {
        return Err(bad());
    }
    let zag = |v: u64| ((v as u32 >> 1) as i32) ^ -((v & 1) as i32);
    let mut m = CodecMesh::default();
    let mut prev = [0i32; 3];
    for _ in 0..nv {
        for p in &mut prev {
            *p = p.wrapping_add(zag(r.varint()?));
            if p.unsigned_abs() > 1 << 24 {
                return Err(bad());
            }
        }
        m.add_vertex(prev);
    }
    for _ in 0..ne {
        let (a, b) = (r.size()?, r.size()?);
        if a >= nv || b >= nv || a == b || m.has_edge(a as u32, b as u32) {
            return Err(bad());
        }
        m.add_edge(a as u32, b as u32);
    }
    for _ in 0..nf {
        let n = r.size()?;
        let mat = r.size()?;
        if !(3..=r.0.len()).contains(&n) || mat >= materials as usize {
            return Err(bad());
        }
        let mut c: Corners = SmallVec::new();
        for _ in 0..n {
            let v = r.size()? as u32;
            let uv = [zag(r.varint()?), zag(r.varint()?)];
            if v as usize >= nv || uv.iter().any(|t| t.unsigned_abs() > 1 << 24) || c.iter().any(|x: &Corner| x.v == v) {
                return Err(bad());
            }
            c.push(Corner { v, uv });
        }
        if (0..n).any(|i| !m.has_edge(c[i].v, c[(i + 1) % n].v)) {
            return Err(bad());
        }
        m.add_face(c, mat as u16);
    }
    Ok(m)
}

/// Position along a space-filling curve (Morton order) of a point with 21-bit coordinates.
fn morton(p: [u32; 3]) -> u64 {
    (0..21).fold(0u64, |k, b| (0..3).fold(k, |k, a| k | ((p[a] as u64 >> b) & 1) << (3 * b + a)))
}

/// The same mesh with neighbouring vertices and faces close in memory: on large meshes, the
/// simplification mostly waits for memory.
fn along_space(m: &PolyMesh) -> PolyMesh {
    let (lo, hi) = m.positions.iter().fold(([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]), |(lo, hi), p| {
        (std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k])))
    });
    let size = (0..3).map(|k| hi[k] - lo[k]).fold(f32::MIN_POSITIVE, f32::max);
    // Casts saturate, and turn NaN into 0.
    let key = |p: &[f32; 3]| morton(std::array::from_fn(|k| (((p[k] - lo[k]) / size * 1023.0) as u32).min(1023)));
    let mut order: Vec<u32> = (0..m.positions.len() as u32).collect();
    order.sort_by_cached_key(|&v| key(&m.positions[v as usize]));
    let mut place = vec![0u32; order.len()];
    order.iter().enumerate().for_each(|(i, &v)| place[v as usize] = i as u32);
    let mut faces: Vec<usize> = (0..m.num_faces()).collect();
    faces.sort_by_cached_key(|&f| m.corner_vertices[m.face(f)].iter().map(|&v| place[v as usize]).min());

    let mut out = PolyMesh::new();
    out.positions = order.iter().map(|&v| m.positions[v as usize]).collect();
    out.uvs = m.uvs.clone();
    out.materials = m.materials.clone();
    let mut corners = Vec::new();
    for f in faces {
        let c = m.face(f);
        corners.clear();
        corners.extend(m.corner_vertices[c.clone()].iter().map(|&v| place[v as usize]));
        out.push_face(&corners, &m.corner_uvs[c], m.face_materials[f]);
    }
    out.lines = m.lines.iter().map(|l| l.map(|v| place[v as usize])).collect();
    out
}

/// Compresses a mesh and its textures. `progress` receives a stage name and a fraction.
pub fn compress(
    input: &PolyMesh,
    textures: &[InputTexture],
    opt: &Options,
    progress: &mut dyn FnMut(&str, f32),
) -> Result<(Vec<u8>, CompressionReport), String> {
    if !(4..=20).contains(&opt.position_bits) || !(4..=20).contains(&opt.uv_bits) {
        return Err("Quantization must use between 4 and 20 bits".into());
    }
    if textures.len() > 255 {
        return Err("Too many textures (255 at most)".into());
    }
    progress("preprocess", 0.0);
    let merge = match (opt.merge_vertices, opt.lossless) {
        (false, _) => Merge::Never,
        (true, false) => Merge::SamePlace,
        (true, true) => Merge::SameValue,
    };
    let Prepared { mesh: mut m, quantizer: q, report: pre, original, links } =
        CodecMesh::prepare(&along_space(input), opt.position_bits, opt.uv_bits, merge, opt.link_components, opt.lossless)?;
    let (nv, nf, ne) = (m.num_verts, m.num_faces, m.num_edges - links.len());
    let extent: [u32; 3] = std::array::from_fn(|k| m.verts.iter().map(|v| v.pos[k]).max().unwrap_or(0) as u32);
    let has_uv = input.has_uvs();
    let shape = Shape { has_uv, num_materials: input.materials.len().max(1) as u32, uv_bits: opt.uv_bits, old: false };
    if m.faces.iter().any(|f| f.material as u32 >= shape.num_materials) {
        return Err("A face refers to an unknown material".into());
    }

    progress("simplify", 0.0);
    let mut metric = Metric::new(opt.metric, opt.alpha, &m);
    let waves = decimate(&mut m, &mut metric, opt.wave, &mut |f| progress("simplify", f));

    // Base mesh, renumbered.
    let mut base = CodecMesh::default();
    let mut truth = Truth {
        source: &m,
        vert_to_source: Vec::with_capacity(nv),
        vert_from_source: vec![NONE; m.verts.len()],
        face_to_source: Vec::with_capacity(nf),
        wave: None,
        record_of: vec![NONE; m.verts.len()],
    };
    let alive = || m.verts.iter().enumerate().filter(|(_, v)| v.alive);
    // Along a coarse space-filling order, so that position differences stay small.
    let mut order: Vec<usize> = alive().map(|(i, _)| i).collect();
    order.sort_by_cached_key(|&i| morton(m.verts[i].pos.map(|v| v as u32)));
    for &i in &order {
        truth.vert_from_source[i] = base.add_vertex(m.verts[i].pos);
        truth.vert_to_source.push(i as u32);
    }
    for (i, v) in alive() {
        for &w in v.nbrs.iter().filter(|&&w| w > i as u32) {
            base.add_edge(truth.vert_from_source[i], truth.vert_from_source[w as usize]);
        }
    }
    for (i, f) in m.faces.iter().enumerate().filter(|(_, f)| f.alive) {
        let c = f.corners.iter().map(|c| Corner { v: truth.vert_from_source[c.v as usize], uv: c.uv }).collect();
        base.add_face(c, f.material);
        truth.face_to_source.push(i as u32);
    }
    // The decoder reads the edges in this order: neighbour lists must match exactly.
    let mut header_mesh = Writer(vec![]);
    write_base(&mut header_mesh, &base);
    let mut replica = read_base(&mut Reader(&header_mesh.0), shape.num_materials)?;

    progress("encode", 0.0);
    // Growing these lists would need twice their size for a moment.
    replica.verts.reserve_exact(nv - replica.verts.len());
    replica.faces.reserve_exact(nf - replica.faces.len());
    let seeds = replica.num_verts;
    let mut model = Model::default();
    let mut scratch = WaveScratch::default();
    let mut parts = [0.0; PARTS];
    let mut mesh_packets = Vec::with_capacity(waves.len());
    for (k, wave) in waves.iter().rev().enumerate() {
        truth.start(wave);
        let mut e = BinaryEncoder::new();
        let n = code_wave(&mut e, &mut replica, &mut model, shape, seeds, Some(&mut truth), &mut scratch)?;
        debug_assert_eq!(n, wave.len());
        parts.iter_mut().zip(e.spent()).for_each(|(p, s)| *p += s);
        mesh_packets.push(e.finish());
        progress("encode", (k + 1) as f32 / waves.len() as f32);
    }
    debug_assert_eq!(truth.vert_to_source.len(), nv);
    if opt.lossless || opt.link_components {
        let mut e = BinaryEncoder::new();
        code_final(&mut e, &mut replica, &q, has_uv, opt.lossless, Some((&truth, &original, &links)))?;
        mesh_packets.push(e.finish());
    }
    drop((original, links, truth));
    let num_waves = waves.len();
    drop((waves, m));

    let mut infos = Vec::new();
    let mut tex_packets: Vec<Vec<Vec<u8>>> = Vec::new();
    for (i, t) in textures.iter().enumerate() {
        progress("texture", i as f32 / textures.len() as f32);
        let s = TextureState::from_rgba(t.width, t.height, &t.rgba, opt.texture_floor)?;
        infos.push(s.info);
        tex_packets.push(TextureState::encode(&s));
    }
    // Several textures advance together, each at its own proportional pace.
    let mut tex_order: Vec<(usize, usize)> = tex_packets.iter().enumerate().flat_map(|(t, p)| (0..p.len()).map(move |k| (t, k))).collect();
    tex_order.sort_by(|a, b| {
        let f = |x: &(usize, usize)| x.1 as f32 / tex_packets[x.0].len() as f32;
        f(a).total_cmp(&f(b)).then(a.cmp(b))
    });

    let mut texture_of = vec![None; shape.num_materials as usize];
    for (i, t) in textures.iter().enumerate() {
        for &mat in &t.materials {
            *texture_of.get_mut(mat as usize).ok_or("A texture refers to an unknown material")? = Some(i);
        }
    }

    // Header.
    let mut h = Writer(vec![]);
    h.0.push(has_uv as u8 | (opt.link_components as u8) << 1 | (opt.lossless as u8) << 2);
    h.0.push(opt.position_bits as u8);
    h.0.push(opt.uv_bits as u8);
    q.pos_min.iter().for_each(|&v| h.f32(v));
    h.f32(q.pos_step);
    extent.iter().for_each(|&v| h.varint(v as u64));
    if has_uv {
        q.uv_min.iter().for_each(|&v| h.f32(v));
        h.f32(q.uv_step);
    }
    [nv, nf, ne, mesh_packets.len(), tex_order.len()].iter().for_each(|&v| h.varint(v as u64));
    h.varint(infos.len() as u64);
    for (i, t) in infos.iter().zip(textures) {
        h.str(&t.name);
        h.varint(i.width as u64);
        h.varint(i.height as u64);
        h.0.extend([i.planes, i.levels, i.top, i.floor]);
    }
    h.varint(shape.num_materials as u64);
    for i in 0..shape.num_materials as usize {
        h.str(input.materials.get(i).map_or("", |s| s));
        h.varint(texture_of[i].map_or(0, |t| t as u64 + 1));
    }
    h.0.extend(&header_mesh.0);

    let mut report = CompressionReport {
        vertices: nv,
        faces: nf,
        edges: ne,
        parts,
        waves: num_waves,
        packets: mesh_packets.len() + tex_order.len(),
        preprocess: pre,
        ..Default::default()
    };

    let tex_cost: Vec<usize> = tex_order.iter().map(|&(t, k)| tex_packets[t][k].len()).collect();
    let final_packet = if opt.lossless || opt.link_components { mesh_packets.pop() } else { None };
    let mut plan: Vec<bool> = if tex_order.is_empty() || mesh_packets.is_empty() {
        vec![false; mesh_packets.len()].into_iter().chain(vec![true; tex_order.len()]).collect()
    } else if opt.multiplex != Multiplex::Proportional {
        progress("multiplex", 0.0);
        multiplex(opt.multiplex, &replica, &q, &header_mesh.0, shape, &mesh_packets, &tex_packets, &tex_order, &infos, textures, &texture_of, &mut |f| {
            progress("multiplex", f)
        })?
    } else {
        // Same fraction of the bytes on both sides at any time.
        let (mt, tt) = (mesh_packets.iter().map(Vec::len).sum::<usize>() as f64, tex_cost.iter().sum::<usize>() as f64);
        let (mut i, mut j, mut mb, mut tb) = (0, 0, 0usize, 0usize);
        let mut plan = Vec::new();
        while i < mesh_packets.len() || j < tex_order.len() {
            let tex = i == mesh_packets.len() || (j < tex_order.len() && (tb as f64) / tt < mb as f64 / mt);
            if tex { tb += tex_cost[j]; j += 1 } else { mb += mesh_packets[i].len(); i += 1 }
            plan.push(tex);
        }
        plan
    };
    let (mut i, mut j) = (0, 0);
    let sizes: Vec<usize> = plan.iter().map(|&tex| {
        let n = if tex { &mut j } else { &mut i };
        *n += 1;
        if tex { tex_cost[*n - 1] } else { mesh_packets[*n - 1].len() }
    }).collect();
    let mut levels = group_levels(h.0.len(), &sizes);
    // It changes nothing visible, so it comes last.
    if let Some(p) = final_packet {
        // Lossless data may outweigh everything before: it is a level of its own.
        if opt.lossless || levels.is_empty() {
            levels.push(plan.len());
        }
        *levels.last_mut().unwrap() = plan.len() + 1;
        mesh_packets.push(p);
        plan.push(false);
    }
    h.varint(levels.len() as u64);
    let mut from = 0;
    for &to in &levels {
        h.varint((to - from) as u64);
        from = to;
    }

    let mut out = Writer(MAGIC.to_vec());
    out.0.push(VERSION);
    out.varint(h.0.len() as u64);
    out.0.extend(&h.0);
    report.header_bytes = out.0.len();
    report.levels = levels.len();

    let (mut i, mut j) = (0, 0);
    for tex in plan {
        let before = out.0.len();
        if tex {
            let (t, k) = tex_order[j];
            j += 1;
            let p = &tex_packets[t][k];
            out.varint((p.len() as u64 + 1) * 2 + 1);
            out.0.push(t as u8);
            out.0.extend(p);
            report.texture_bytes += out.0.len() - before;
        } else {
            let p = &mesh_packets[i];
            i += 1;
            out.varint(p.len() as u64 * 2);
            out.0.extend(p);
            report.mesh_bytes += out.0.len() - before;
        }
    }
    report.total_bytes = out.0.len();
    progress("done", 1.0);
    Ok((out.0, report))
}

/// Groups packets into levels of detail: number of packets applied at the end of each.
///
/// Waves are many and most of them change little. A level ends when the bytes read have grown
/// by [`LEVEL_GROWTH`] since the previous one, so that each is a visible step.
fn group_levels(header: usize, packets: &[usize]) -> Vec<usize> {
    let mut levels = Vec::new();
    let (mut size, mut last) = (header as f32, header as f32);
    for (i, &p) in packets.iter().enumerate() {
        size += p as f32;
        if size >= last * LEVEL_GROWTH {
            levels.push(i + 1);
            last = size;
        }
    }
    // What is left joins the last level.
    match levels.last_mut() {
        Some(l) => *l = packets.len(),
        None if packets.is_empty() => {}
        None => levels.push(packets.len()),
    }
    levels
}

/// Orders the packets from the quality of the renders they lead to.
#[allow(clippy::too_many_arguments)]
fn multiplex(
    rule: Multiplex,
    full: &CodecMesh,
    q: &Quantizer,
    base: &[u8],
    shape: Shape,
    mesh_packets: &[Vec<u8>],
    tex_packets: &[Vec<Vec<u8>>],
    tex_order: &[(usize, usize)],
    infos: &[TextureInfo],
    textures: &[InputTexture],
    texture_of: &[Option<usize>],
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<bool>, String> {
    // More pixels than the views can show would be wasted.
    const TEXTURE_SIZE: u32 = 2 * perceptual::SIZE as u32;
    // A single packet may show nothing by itself while the next ones do, so the gain of
    // several packets in a row is considered too, for the textures and for the mesh.
    let (jumps, waves, views): (&[usize], &[usize], usize) = match rule {
        Multiplex::Gain { views } => (&[1, 3, 6], &[1, 2, 4, 8], views),
        Multiplex::Thesis { views } => (&[1], &[1], views),
        Multiplex::Proportional => unreachable!(),
    };
    let full_render = RenderMesh::new(full, q);
    let cameras = Cameras::around(&full_render, views.max(1));
    let originals: Vec<Luma> = textures.iter()
        .map(|t| Ok(Luma::from_rgba(shrink(t.width, t.height, &t.rgba, TEXTURE_SIZE))))
        .collect::<Result<_, String>>()?;
    let refs: Vec<Reference> = perceptual::shade(&cameras.rasterize(&full_render), &originals, texture_of).into_iter().map(Reference::new).collect();
    drop((full_render, originals));

    let mut mesh = read_base(&mut Reader(base), shape.num_materials)?;
    let seeds = mesh.num_verts;
    let (mut model, mut scratch) = (Model::default(), WaveScratch::default());
    let mut step_mesh = |i: usize| -> Result<_, String> {
        code_wave(&mut BinaryDecoder::new(&mesh_packets[i]), &mut mesh, &mut model, shape, seeds, None, &mut scratch)?;
        Ok(cameras.rasterize(&RenderMesh::new(&mesh, q)))
    };
    let mut states: Vec<TextureState> = infos.iter().map(|&i| TextureState::decoder(i)).collect::<Result<_, _>>()?;
    let luma = |s: &TextureState| Luma::from_rgba(s.to_rgba(TEXTURE_SIZE));
    let mut now: Vec<Luma> = states.iter().map(luma).collect();

    let mut plan = Vec::with_capacity(mesh_packets.len() + tex_order.len());
    let (mut i, mut j) = (0, 0);
    // The base mesh is only points: nothing to see until the first wave.
    let mut views = step_mesh(0)?;
    plan.push(false);
    i += 1;
    // Renders of the mesh after each of the next waves.
    let mut coming: std::collections::VecDeque<_> = Default::default();
    // Textures as they will be after each of the next packets.
    let mut fetched = 0;
    let mut ahead: std::collections::VecDeque<(usize, Luma)> = Default::default();
    let value = |v: &[perceptual::ViewBuffer], l: &[Luma]| perceptual::score(&refs, &perceptual::shade(v, l, texture_of));
    let tex_cost = |j: usize| tex_packets[tex_order[j].0][tex_order[j].1].len() + 4;
    let mut current = value(&views, &now);
    while i < mesh_packets.len() && j < tex_order.len() {
        while coming.len() < *waves.last().unwrap() && i + coming.len() < mesh_packets.len() {
            coming.push_back(step_mesh(i + coming.len())?);
        }
        while ahead.len() < *jumps.last().unwrap() && fetched < tex_order.len() {
            let (t, k) = tex_order[fetched];
            states[t].decode_packet(&tex_packets[t][k], false)?;
            ahead.push_back((t, luma(&states[t])));
            fetched += 1;
        }
        let ratio = |s: f32, c: usize| match rule {
            Multiplex::Thesis { .. } => s / c as f32,
            // Invisible gains are floored so that the cheaper packet goes first.
            _ => (s - current).max(1e-6) / c as f32,
        };
        // Waves, texture packets, gain per byte, score.
        let mut best = (0, 0, f32::NEG_INFINITY, 0.0);
        for n in waves.iter().copied().filter(|&n| n <= coming.len()) {
            let s = value(&coming[n - 1], &now);
            let r = ratio(s, mesh_packets[i..i + n].iter().map(|p| p.len() + 2).sum());
            if r > best.2 {
                best = (n, 0, r, s);
            }
        }
        // The second packet is always a texture packet.
        if j == 0 && matches!(rule, Multiplex::Thesis { .. }) {
            best.2 = f32::NEG_INFINITY;
        }
        let reach = ahead.len();
        for n in jumps.iter().copied().filter(|&n| n <= reach) {
            // Swap the future textures in, look, and swap them back.
            (0..n).for_each(|k| std::mem::swap(&mut now[ahead[k].0], &mut ahead[k].1));
            let s = value(&views, &now);
            (0..n).rev().for_each(|k| std::mem::swap(&mut now[ahead[k].0], &mut ahead[k].1));
            let r = ratio(s, (j..j + n).map(tex_cost).sum());
            if r > best.2 {
                best = (0, n, r, s);
            }
        }
        current = best.3;
        for (t, l) in ahead.drain(..best.1) {
            now[t] = l;
            plan.push(true);
            j += 1;
        }
        if best.0 > 0 {
            views = coming.drain(..best.0).next_back().unwrap();
            plan.resize(plan.len() + best.0, false);
            i += best.0;
        }
        progress((i + j) as f32 / (mesh_packets.len() + tex_order.len()) as f32);
    }
    plan.resize(plan.len() + mesh_packets.len() - i, false);
    plan.resize(plan.len() + tex_order.len() - j, true);
    Ok(plan)
}

/// Box-filtered reduction by powers of two.
fn shrink(w: u32, h: u32, px: &[u8], max: u32) -> (u32, u32, Vec<u8>) {
    let mut k = 1;
    while w.max(h).div_ceil(k) > max {
        k *= 2;
    }
    if k == 1 {
        return (w, h, px.to_vec());
    }
    let (ow, oh) = (w.div_ceil(k), h.div_ceil(k));
    let mut out = Vec::with_capacity((ow * oh * 4) as usize);
    for y in 0..oh {
        for x in 0..ow {
            let (mut s, mut n) = ([0u32; 4], 0);
            for yy in y * k..((y + 1) * k).min(h) {
                for p in px[((yy * w + x * k) * 4) as usize..((yy * w + ((x + 1) * k).min(w)) * 4) as usize].chunks_exact(4) {
                    (0..4).for_each(|c| s[c] += p[c] as u32);
                    n += 1;
                }
            }
            out.extend(s.map(|v| (v / n) as u8));
        }
    }
    (ow, oh, out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The header was read: the base mesh is available.
    Header,
    Mesh,
    /// Texture number.
    Texture(usize),
}

impl Header {
    /// Mesh packets that add vertices. A last one may follow, see [`super::exact`].
    pub fn waves(&self) -> usize {
        self.mesh_packets - self.has_final_packet() as usize
    }
    fn has_final_packet(&self) -> bool {
        self.linked || self.lossless
    }
}

/// What the header announces.
#[derive(Clone, Debug)]
pub struct Header {
    pub has_uv: bool,
    pub linked: bool,
    pub lossless: bool,
    pub position_bits: u8,
    pub uv_bits: u8,
    pub quantizer: Quantizer,
    /// Largest quantized coordinates (the smallest are 0), to frame the model from the start.
    pub extent: [u32; 3],
    pub vertices: usize,
    pub faces: usize,
    pub edges: usize,
    pub mesh_packets: usize,
    pub texture_packets: usize,
    pub texture_names: Vec<String>,
    pub materials: Vec<(String, Option<usize>)>,
    /// Packets applied at the end of each level of detail, in increasing order.
    pub levels: Vec<usize>,
}

#[derive(Clone)]
struct Open {
    header: Header,
    mesh: CodecMesh,
    seeds: usize,
    model: Model,
    scratch: WaveScratch,
    textures: Vec<Arc<TextureState>>,
    shape: Shape,
    wave: Option<OpenWave>,
    exact: Option<Exact>,
}

/// A wave whose vertices are being split. Those left are `scratch.splits[next..]`.
#[derive(Clone)]
struct OpenWave {
    next: usize,
    coder: DecoderState,
}

/// Decoder fed with bytes as they arrive. Each [`Decoder::step`] applies one packet, and
/// [`Decoder::expand`] a few vertex splits only.
#[derive(Clone, Default)]
pub struct Decoder {
    pending: Vec<u8>,
    start: usize,
    consumed: usize,
    open: Option<Box<Open>>,
    pub mesh_done: usize,
    pub texture_done: usize,
    failed: bool,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.start > 1 << 16 && self.start * 2 > self.pending.len() {
            self.pending.drain(..self.start);
            self.start = 0;
        }
        self.pending.extend_from_slice(bytes);
    }

    pub fn header(&self) -> Option<&Header> {
        self.open.as_ref().map(|o| &o.header)
    }
    pub fn mesh(&self) -> Option<&CodecMesh> {
        self.open.as_ref().map(|o| &o.mesh)
    }
    pub fn texture(&self, i: usize) -> Option<&TextureState> {
        self.open.as_ref()?.textures.get(i).map(|t| &**t)
    }
    /// Bytes used by the packets applied so far.
    pub fn consumed(&self) -> usize {
        self.consumed
    }
    pub fn finished(&self) -> bool {
        self.header().is_some_and(|h| h.mesh_packets == self.mesh_done && h.texture_packets == self.texture_done)
    }
    pub fn render_mesh(&self) -> Option<RenderMesh> {
        self.open.as_ref().map(|o| match &o.exact {
            Some(e) => RenderMesh::exact(&o.mesh, e),
            None => RenderMesh::new(&o.mesh, &o.header.quantizer),
        })
    }
    /// Vertex splits done and total in the current wave, when it is only partly applied.
    pub fn wave_progress(&self) -> Option<(usize, usize)> {
        let o = self.open.as_ref()?;
        o.wave.as_ref().map(|w| (w.next, o.scratch.splits.len()))
    }

    /// The current level as an exchangeable polygon mesh.
    pub fn to_poly_mesh(&self) -> Option<PolyMesh> {
        let o = self.open.as_ref()?;
        let q = &o.header.quantizer;
        let mut out = PolyMesh::new();
        out.materials = o.header.materials.iter().map(|m| m.0.clone()).collect();
        let mut index = vec![u32::MAX; o.mesh.verts.len()];
        for (v, vert) in o.mesh.verts.iter().enumerate().filter(|(_, v)| v.alive) {
            index[v] = out.positions.len() as u32;
            out.positions.push(o.exact.as_ref().map_or_else(|| q.position(vert.pos), |e| e.positions[v]));
        }
        let mut uv_index = std::collections::HashMap::new();
        let mut corner = 0;
        for f in o.mesh.faces.iter().filter(|f| f.alive) {
            let vs: Vec<u32> = f.corners.iter().map(|c| index[c.v as usize]).collect();
            let mut uvs = vec![];
            if o.header.has_uv {
                for c in &f.corners {
                    let uv = o.exact.as_ref().map_or_else(|| q.uv(c.uv), |e| e.uvs[corner]);
                    corner += 1;
                    uvs.push(*uv_index.entry(uv.map(f32::to_bits)).or_insert_with(|| {
                        out.uvs.push(uv);
                        out.uvs.len() as u32 - 1
                    }));
                }
            }
            out.push_face(&vs, &uvs, f.material);
        }
        for (a, vert) in o.mesh.verts.iter().enumerate().filter(|(_, v)| v.alive) {
            for &b in vert.nbrs.iter().filter(|&&b| b > a as u32) {
                if o.mesh.edge_face_count(a as u32, b) == 0 {
                    out.lines.push([index[a], index[b as usize]]);
                }
            }
        }
        Some(out)
    }

    /// Applies the next packet, or returns `None` if it has not fully arrived (or at the end).
    pub fn step(&mut self) -> Result<Option<Event>, String> {
        self.expand(usize::MAX)
    }

    /// Same, but splits at most `max` vertices (`max > 0`). The next call goes on with the
    /// same wave; `mesh_done` grows once it is complete.
    pub fn expand(&mut self, max: usize) -> Result<Option<Event>, String> {
        if self.failed {
            return Err("Decoding stopped after an error in the file".into());
        }
        let r = self.try_step(max);
        self.failed = r.is_err();
        r
    }

    fn try_step(&mut self, max: usize) -> Result<Option<Event>, String> {
        let data = &self.pending[self.start..];
        let Some(o) = &mut self.open else {
            let n = data.len().min(4);
            if data[..n] != MAGIC[..n] {
                return Err("This is not a PolyLab compressed file".into());
            }
            if data.len() < 6 {
                return Ok(None);
            }
            if !(1..=VERSION).contains(&data[4]) {
                return Err(format!("Unsupported file version ({})", data[4]));
            }
            let Some((len, k)) = varint(&data[5..])? else { return Ok(None) };
            let end = (len as usize).saturating_add(5 + k);
            if data.len() < end {
                return Ok(None);
            }
            self.open = Some(Box::new(read_header(&data[5 + k..end], data[4])?));
            self.start += end;
            self.consumed += end;
            return Ok(Some(Event::Header));
        };
        if self.mesh_done == o.header.mesh_packets && self.texture_done == o.header.texture_packets {
            return Ok(None);
        }
        let Some((v, k)) = varint(data)? else { return Ok(None) };
        let end = ((v >> 1) as usize).saturating_add(k);
        if data.len() < end {
            return Ok(None);
        }
        let payload = &data[k..end];
        let event = if v & 1 == 0 {
            if self.mesh_done == o.header.mesh_packets {
                return Err("Corrupt compressed file (unexpected mesh packet)".into());
            }
            let bad = || "Corrupt compressed file (inconsistent mesh data)".to_string();
            let mut d = match &o.wave {
                Some(w) => BinaryDecoder::resume(payload, w.coder),
                None => BinaryDecoder::with_steady(payload, o.shape.old),
            };
            if self.mesh_done == o.header.waves() {
                o.exact = code_final(&mut d, &mut o.mesh, &o.header.quantizer, o.header.has_uv, o.header.lossless, None)?;
            } else {
                let start = match &o.wave {
                    Some(w) => w.next,
                    None => {
                        code_tree(&mut d, &o.mesh, &mut o.model, o.seeds, None, &mut o.scratch);
                        0
                    }
                };
                let end = o.scratch.splits.len().min(start.saturating_add(max));
                for i in start..end {
                    code_split(&mut d, &mut o.mesh, &mut o.model, o.shape, o.scratch.splits[i], None)?;
                }
                if end < o.scratch.splits.len() {
                    o.wave = Some(OpenWave { next: end, coder: d.state() });
                    return Ok(Some(Event::Mesh));
                }
                o.wave = None;
            }
            if d.overrun() || o.mesh.num_verts > o.header.vertices || o.mesh.num_faces > o.header.faces {
                return Err(bad());
            }
            self.mesh_done += 1;
            Event::Mesh
        } else {
            let (&t, rest) = payload.split_first().ok_or("Corrupt compressed file (empty packet)")?;
            let tex = o.textures.get_mut(t as usize).ok_or("Corrupt compressed file (unknown texture)")?;
            // Shared with the copies of this decoder, if any.
            Arc::make_mut(tex).decode_packet(rest, o.shape.old)?;
            self.texture_done += 1;
            Event::Texture(t as usize)
        };
        self.start += end;
        self.consumed += end;
        Ok(Some(event))
    }
}

fn read_header(data: &[u8], version: u8) -> Result<Open, String> {
    let mut r = Reader(data);
    let flags = r.u8()?;
    let has_uv = flags & 1 != 0;
    let (position_bits, uv_bits) = (r.u8()?, r.u8()?);
    if uv_bits > 20 {
        return Err("Corrupt compressed file (precision)".into());
    }
    let mut quantizer = Quantizer { pos_min: [0.0; 3], pos_step: 1.0, uv_min: [0.0; 2], uv_step: 1.0 };
    for v in &mut quantizer.pos_min {
        *v = r.f32()?;
    }
    quantizer.pos_step = r.f32()?;
    let extent = [r.size()? as u32, r.size()? as u32, r.size()? as u32];
    if has_uv {
        for v in &mut quantizer.uv_min {
            *v = r.f32()?;
        }
        quantizer.uv_step = r.f32()?;
    }
    let [vertices, faces, edges, mesh_packets, texture_packets] = [r.size()?, r.size()?, r.size()?, r.size()?, r.size()?];
    let nt = r.size()?;
    let (mut textures, mut texture_names) = (Vec::new(), Vec::new());
    let mut pixels = 0u64;
    for _ in 0..nt {
        texture_names.push(r.str()?);
        let (w, h) = (r.size()? as u32, r.size()? as u32);
        let info = TextureInfo { width: w, height: h, planes: r.u8()?, levels: r.u8()?, top: r.u8()?, floor: r.u8()? };
        pixels += w as u64 * h as u64;
        if pixels > 1 << 28 {
            return Err(BAD_HEADER.into());
        }
        textures.push(Arc::new(TextureState::decoder(info)?));
    }
    let nm = r.size()?;
    let mut materials = Vec::new();
    for _ in 0..nm {
        let name = r.str()?;
        let t = r.size()?;
        if t > nt {
            return Err(BAD_HEADER.into());
        }
        materials.push((name, t.checked_sub(1)));
    }
    let mesh = read_base(&mut r, nm as u32)?;
    let mut levels = Vec::new();
    let mut end = 0;
    // Version 1 had no levels: each packet is one.
    let count = if version == 1 { mesh_packets.saturating_add(texture_packets) } else { r.size()? };
    for _ in 0..count {
        let n = if version == 1 { 1 } else { r.size()? };
        end += n;
        if n == 0 || end > mesh_packets + texture_packets {
            return Err(BAD_HEADER.into());
        }
        levels.push(end);
    }
    if end != mesh_packets + texture_packets {
        return Err(BAD_HEADER.into());
    }
    let header = Header {
        has_uv, linked: flags & 2 != 0, lossless: flags & 4 != 0, position_bits, uv_bits, quantizer, extent, vertices, faces, edges,
        mesh_packets, texture_packets, texture_names, materials, levels,
    };
    if header.has_final_packet() && header.mesh_packets == 0 {
        return Err(BAD_HEADER.into());
    }
    Ok(Open {
        seeds: mesh.num_verts,
        mesh,
        model: Model::default(),
        scratch: WaveScratch::default(),
        textures,
        shape: Shape { has_uv, num_materials: nm as u32, uv_bits: uv_bits as u32, old: version < 3 },
        wave: None,
        exact: None,
        header,
    })
}
