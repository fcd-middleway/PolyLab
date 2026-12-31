//! Losslessness of the wave codec on every kind of surface mesh.

use super::mesh::*;
use super::metrics::*;
use super::simplify::*;
use super::wave_codec::*;
use crate::entropy::binary::*;
use polylab_core::poly_mesh::PolyMesh;
use rand::{rngs::StdRng, Rng, SeedableRng};

/// Simplifies, codes each wave, decodes it, and compares every level of detail.
/// Returns the compressed size of the waves, in bits.
pub fn check_lossless(name: &str, input: &PolyMesh, merge: bool, link: bool, kind: MetricKind, size: WaveSize) -> usize {
    let (full, _, _) = CodecMesh::build(input, 12, 12, merge, link).unwrap();
    full.validate().unwrap_or_else(|e| panic!("{name}: input: {e}"));
    let has_uv = input.has_uvs();
    let mut metric = Metric::new(kind, 0.5, &full);
    let mut m = full.clone();
    let waves = decimate(&mut m, &mut metric, size, &mut |_| {});
    m.validate().unwrap_or_else(|e| panic!("{name}: base: {e}"));

    // Base mesh in the decoder's numbering.
    let shape = Shape { has_uv, num_materials: 1 + full.faces.iter().map(|f| f.material as u32).max().unwrap_or(0), uv_bits: 12, old: false };
    let mut base = CodecMesh::default();
    let mut t = Truth {
        source: &m,
        vert_to_source: vec![],
        vert_from_source: vec![NONE; m.verts.len()],
        face_to_source: vec![],
        wave: None,
        record_of: vec![NONE; m.verts.len()],
    };
    for (i, v) in m.verts.iter().enumerate().filter(|(_, v)| v.alive) {
        t.vert_from_source[i] = base.add_vertex(v.pos);
        t.vert_to_source.push(i as u32);
    }
    for (i, v) in m.verts.iter().enumerate().filter(|(_, v)| v.alive) {
        for &w in v.nbrs.iter().filter(|&&w| w > i as u32) {
            base.add_edge(t.vert_from_source[i], t.vert_from_source[w as usize]);
        }
    }
    for (i, f) in m.faces.iter().enumerate().filter(|(_, f)| f.alive) {
        base.add_face(f.corners.iter().map(|c| Corner { v: t.vert_from_source[c.v as usize], uv: c.uv }).collect(), f.material);
        t.face_to_source.push(i as u32);
    }
    let seeds = base.num_verts;
    let mut dec = base.clone();
    let (mut em, mut dm) = (Model::default(), Model::default());
    let (mut es, mut ds) = (WaveScratch::default(), WaveScratch::default());
    let mut bits = 0;
    for wave in waves.iter().rev() {
        t.start(wave);
        let mut e = BinaryEncoder::new();
        let n = code_wave(&mut e, &mut base, &mut em, shape, seeds, Some(&mut t), &mut es).unwrap();
        assert_eq!(n, wave.len(), "{name}");
        let bytes = e.finish();
        bits += bytes.len() * 8;
        let k = code_wave(&mut BinaryDecoder::new(&bytes), &mut dec, &mut dm, shape, seeds, None, &mut ds).unwrap();
        assert_eq!(k, n);
        if dec.verts.len() < 3000 {
            dec.validate().unwrap_or_else(|e| panic!("{name}: decoded: {e}"));
        }
    }
    dec.validate().unwrap();
    assert!(dec.canonical() == full.canonical(), "{name}: decoded mesh differs from the original");
    bits
}

pub fn asset(path: &str) -> PolyMesh {
    let p = format!("{}/../../../test-assets/{path}", env!("CARGO_MANIFEST_DIR"));
    PolyMesh::from_obj(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))).unwrap()
}

/// Random polygon soup on few vertices: complex edges, pinched vertices, duplicated and
/// contradictory faces, isolated edges, random seams. Nothing about it is manifold.
fn soup(rng: &mut StdRng) -> PolyMesh {
    let nv = rng.gen_range(1..30u32);
    let mut m = PolyMesh::new();
    let side = rng.gen_range(1..12);
    for _ in 0..nv {
        m.positions.push(std::array::from_fn(|_| rng.gen_range(0..=side) as f32));
    }
    for _ in 0..rng.gen_range(1..12) {
        m.uvs.push(std::array::from_fn(|_| rng.gen_range(0..5) as f32));
    }
    for _ in 0..rng.gen_range(0..50) {
        let k = rng.gen_range(3..8);
        let v: Vec<u32> = (0..k).map(|_| rng.gen_range(0..nv)).collect();
        let u: Vec<u32> = (0..k).map(|_| rng.gen_range(0..m.uvs.len() as u32)).collect();
        m.push_face(&v, if rng.gen_bool(0.9) { &u } else { &[] }, rng.gen_range(0..3));
    }
    for _ in 0..rng.gen_range(0..5) {
        m.lines.push([rng.gen_range(0..nv), rng.gen_range(0..nv)]);
    }
    m.materials = vec!["a".into(), "b".into(), "c".into()];
    m
}

/// Grid of `n * n` quads with mixed polygons, a seam and a bump.
pub fn grid(n: u32, seed: u64) -> PolyMesh {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut m = PolyMesh::new();
    for y in 0..=n {
        for x in 0..=n {
            let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
            m.positions.push([u, v, 0.2 * (u * 6.0).sin() * (v * 5.0).cos()]);
            m.uvs.push([u * 0.45, v]);
        }
    }
    let right = m.uvs.len() as u32;
    for i in 0..right as usize {
        let t = m.uvs[i];
        m.uvs.push([t[0] + 0.55, t[1]]);
    }
    for y in 0..n {
        for x in 0..n {
            let a = y * (n + 1) + x;
            let q = [a, a + 1, a + n + 2, a + n + 1];
            let o = if x >= n / 2 { right } else { 0 };
            let t = q.map(|i| i + o);
            if rng.gen_bool(0.5) {
                m.push_face(&q, &t, 0);
            } else {
                m.push_face(&[q[0], q[1], q[2]], &[t[0], t[1], t[2]], 0);
                m.push_face(&[q[0], q[2], q[3]], &[t[0], t[2], t[3]], 0);
            }
        }
    }
    m.materials = vec!["a".into()];
    m
}

#[test]
fn random_soups_are_lossless() {
    for seed in 0..if cfg!(debug_assertions) { 600 } else { 3000 } {
        let mut rng = StdRng::seed_from_u64(seed);
        let m = soup(&mut rng);
        let kind = [MetricKind::EdgeLength, MetricKind::Geometry, MetricKind::Texture, MetricKind::Combined][seed as usize % 4];
        let size = if seed % 3 == 0 { WaveSize::Maximal } else { WaveSize::Dynamic(1.0) };
        check_lossless(&format!("soup {seed}"), &m, rng.gen(), rng.gen(), kind, size);
    }
}

#[test]
fn test_assets_are_lossless() {
    let root = format!("{}/../../../test-assets/compression", env!("CARGO_MANIFEST_DIR"));
    let mut n = 0;
    for dir in std::fs::read_dir(root).unwrap().flatten().filter(|d| d.path().is_dir()) {
        for f in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let name = f.file_name().into_string().unwrap();
            let m = PolyMesh::from_obj(&std::fs::read_to_string(f.path()).unwrap()).unwrap();
            for (merge, link) in [(true, false), (true, true), (false, false)] {
                check_lossless(&name, &m, merge, link, MetricKind::Combined, WaveSize::Dynamic(1.0));
            }
            n += 1;
        }
    }
    assert!(n >= 18);
}

#[test]
fn textured_grid_with_a_seam_is_lossless_and_small() {
    let m = grid(60, 1);
    let bits = check_lossless("grid", &m, true, false, MetricKind::Combined, WaveSize::Dynamic(1.0));
    let bpv = bits as f64 / m.positions.len() as f64;
    eprintln!("grid: {bpv:.1} bits per vertex");
    assert!(bpv < 40.0);
}

// ---------------------------------------------------------------------------------------
// Whole files
// ---------------------------------------------------------------------------------------

use super::stream::*;

fn checker(w: u32, h: u32) -> Vec<u8> {
    (0..w * h).flat_map(|i| {
        let (x, y) = (i % w, i / w);
        if (x / 8 + y / 8) % 2 == 0 { [230, (x * 2 % 256) as u8, 40, 255] } else { [20, 60, (y * 2 % 256) as u8, 255] }
    }).collect()
}

fn textured_file(opt: &Options) -> (PolyMesh, Vec<u8>) {
    let m = grid(16, 2);
    let tex = [InputTexture { name: "checker.png".into(), width: 96, height: 64, rgba: checker(96, 64), materials: vec![0] }];
    let (bytes, r) = compress(&m, &tex, opt, &mut |_, _| {}).unwrap();
    assert_eq!(r.total_bytes, bytes.len());
    assert_eq!(r.total_bytes, r.header_bytes + r.mesh_bytes + r.texture_bytes);
    // Each packet also holds its size and its last partial byte.
    let bits: f64 = r.parts.iter().sum();
    let rest = r.mesh_bytes as f64 * 8.0 - bits;
    // The exact coordinates of a lossless file are counted apart.
    assert!(rest > 0.0 && (opt.lossless || rest < 40.0 * r.waves as f64), "{bits} {r:?}");
    (m, bytes)
}

#[test]
fn file_round_trip_with_texture() {
    for multiplex in [Multiplex::Proportional, Multiplex::Thesis { views: 3 }, Multiplex::Gain { views: 3 }] {
        let opt = Options { texture_floor: 0, multiplex, ..Default::default() };
        let (m, bytes) = textured_file(&opt);
        let (full, q, _) = CodecMesh::build(&m, opt.position_bits, opt.uv_bits, true, false).unwrap();
        // Fed in uneven pieces, as from a network.
        let mut d = Decoder::new();
        let (mut last, mut packets) = (0, 0);
        for piece in bytes.chunks(37) {
            d.push(piece);
            while d.step().unwrap().is_some() {
                packets += 1;
                let n = d.mesh().unwrap().num_verts;
                assert!(n >= last, "a level of detail lost vertices");
                last = n;
                d.render_mesh().unwrap();
            }
        }
        assert!(d.finished());
        assert_eq!(d.consumed(), bytes.len());
        let h = d.header().unwrap();
        assert_eq!(packets, 1 + h.mesh_packets + h.texture_packets);
        assert_eq!(h.quantizer, q);
        assert!(d.mesh().unwrap().canonical() == full.canonical());
        assert_eq!(d.texture(0).unwrap().to_rgba(4096), (96, 64, checker(96, 64)));
        assert_eq!(h.materials, [("a".to_string(), Some(0))]);
        let max = (0..3).map(|k| full.verts.iter().map(|v| v.pos[k]).max().unwrap() as u32).collect::<Vec<_>>();
        assert_eq!(h.extent.to_vec(), max);
        // The same level, through an OBJ file.
        let obj = PolyMesh::from_obj(&d.to_poly_mesh().unwrap().to_obj()).unwrap();
        let (again, ..) = CodecMesh::build(&obj, opt.position_bits, opt.uv_bits, true, false).unwrap();
        assert!(again.canonical() == full.canonical());
    }
}

#[test]
fn quantized_positions_stay_within_half_a_step() {
    let m = grid(16, 2);
    let (c, q, _) = CodecMesh::build(&m, 10, 10, false, false).unwrap();
    for (a, b) in m.positions.iter().zip(&c.verts) {
        for (x, y) in a.iter().zip(q.position(b.pos)) {
            assert!((x - y).abs() <= q.pos_step * 0.501);
        }
    }
}

#[test]
fn tiny_and_empty_meshes() {
    for obj in ["v 1 2 3\n", "v 0 0 0\nv 0 0 0\n", "v 0 0 0\nv 1 0 0\nl 1 2\n", "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"] {
        let m = PolyMesh::from_obj(obj).unwrap();
        let (bytes, _) = compress(&m, &[], &Options::default(), &mut |_, _| {}).unwrap();
        let mut d = Decoder::new();
        d.push(&bytes);
        while d.step().unwrap().is_some() {}
        assert!(d.finished(), "{obj}");
    }
}

/// Everything a mesh holds, with exact coordinates and whatever the order.
fn exact_content(m: &PolyMesh) -> (Vec<[u32; 3]>, Vec<(u16, Vec<([u32; 3], [u32; 2])>)>, Vec<[[u32; 3]; 2]>) {
    let bits = |v: f32| (v + 0.0).to_bits();
    let p = |v: u32| m.positions[v as usize].map(bits);
    let mut positions: Vec<_> = (0..m.positions.len() as u32).map(p).collect();
    positions.sort();
    positions.dedup();
    let mut faces: Vec<_> = (0..m.num_faces())
        .map(|f| {
            let mut c: Vec<_> = m.face(f).map(|c| (p(m.corner_vertices[c]), m.uvs.get(m.corner_uvs[c] as usize).map_or([0; 2], |t| t.map(bits)))).collect();
            let first = (0..c.len()).min_by_key(|&i| c[i]).unwrap();
            c.rotate_left(first);
            (m.face_materials[f], c)
        })
        .collect();
    faces.sort();
    let mut lines: Vec<_> = m.lines.iter().map(|l| { let mut e = l.map(p); e.sort(); e }).collect();
    lines.sort();
    (positions, faces, lines)
}

#[test]
fn lossless_files_restore_every_bit() {
    let mut rng = StdRng::seed_from_u64(3);
    let mut noisy = grid(14, 4);
    noisy.positions.iter_mut().flatten().for_each(|v| *v += rng.gen_range(-0.01..0.01));
    noisy.uvs.iter_mut().flatten().for_each(|v| *v = -*v * 1.3e-7);
    // Vertices far closer to each other than the quantization step.
    let mut dense = grid(14, 5);
    dense.positions.iter_mut().for_each(|p| *p = p.map(|v| v * 1e-4));
    dense.positions.push([1.0; 3]);
    // Few decimals, as in text files.
    let mut rounded = grid(14, 6);
    rounded.positions.iter_mut().chain([&mut [0.0; 3]]).flatten().for_each(|v| *v = (*v as f64 * 1e4).round() as f32 / 1e4);
    for (name, m) in [("noisy", noisy), ("dense", dense), ("rounded", rounded), ("wall-e", asset("wall-e/walle with textures.obj"))] {
        for link in [false, true] {
            let o = Options { lossless: true, link_components: link, ..Default::default() };
            let (bytes, _) = compress(&m, &[], &o, &mut |_, _| {}).unwrap();
            let mut d = Decoder::new();
            d.push(&bytes);
            while d.step().unwrap().is_some() {}
            assert!(d.finished());
            let out = d.to_poly_mesh().unwrap();
            assert!(exact_content(&out) == exact_content(&m), "{name}, link {link}");
            d.mesh().unwrap().validate().unwrap();
            d.render_mesh().unwrap();
        }
    }
}

/// Signatures of the vertices and faces, whatever their order. Each round takes in one more ring
/// of neighbours, which tells apart vertices at the same place but connected differently.
fn signatures(m: &PolyMesh) -> (Vec<u64>, Vec<u64>) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let hash = |f: &dyn Fn(&mut DefaultHasher)| {
        let mut h = DefaultHasher::new();
        f(&mut h);
        h.finish()
    };
    let bits = |v: &[f32], h: &mut DefaultHasher| v.iter().for_each(|&x| (x + 0.0).to_bits().hash(h));
    let mut verts: Vec<u64> = m.positions.iter().map(|p| hash(&|h| bits(p, h))).collect();
    let mut faces = vec![];
    for _ in 0..8 {
        let mut next: Vec<u64> = verts.iter().map(|v| hash(&|h| v.hash(h))).collect();
        faces = (0..m.num_faces()).map(|f| {
            let corners = m.face(f);
            corners.clone().map(|first| {
                let seen = hash(&|h| {
                    m.face_materials[f].hash(h);
                    for c in (first..corners.end).chain(corners.start..first) {
                        verts[m.corner_vertices[c] as usize].hash(h);
                        if let Some(uv) = m.uvs.get(m.corner_uvs[c] as usize) {
                            bits(uv, h);
                        }
                    }
                });
                let v = &mut next[m.corner_vertices[first] as usize];
                *v = v.wrapping_add(seen);
                seen
            }).fold(0, u64::wrapping_add)
        }).collect();
        verts = next;
    }
    verts.sort_unstable();
    faces.sort_unstable();
    (verts, faces)
}

#[test]
fn exported_obj_has_the_connectivity_of_the_input() {
    // The first one has thousands of vertices at the same place as others.
    for path in ["wall-e/walle with textures.obj", "examples/dragon-23k.obj", "compression/non_manifold/t_junction.obj"] {
        let m = asset(path);
        for link in [false, true] {
            let o = Options { lossless: true, merge_vertices: false, link_components: link, ..Default::default() };
            let (bytes, _) = compress(&m, &[], &o, &mut |_, _| {}).unwrap();
            let mut d = Decoder::new();
            d.push(&bytes);
            while d.step().unwrap().is_some() {}
            let out = PolyMesh::from_obj(&d.to_poly_mesh().unwrap().to_obj()).unwrap();
            assert!(signatures(&out) == signatures(&m), "{path}, link {link}");
        }
    }
}

#[test]
fn linked_components_reduce_to_one_point_and_come_back_separate() {
    let m = asset("wall-e/walle with textures.obj");
    let o = Options { link_components: true, ..Default::default() };
    let (bytes, r) = compress(&m, &[], &o, &mut |_, _| {}).unwrap();
    assert_eq!(r.preprocess.linked_components, 119);
    let (full, ..) = CodecMesh::build(&m, 12, 12, true, false).unwrap();
    let mut d = Decoder::new();
    d.push(&bytes);
    d.step().unwrap();
    assert_eq!(d.mesh().unwrap().num_verts, 1);
    while d.step().unwrap().is_some() {}
    assert!(d.finished() && d.mesh().unwrap().canonical() == full.canonical());
}

#[test]
fn vertices_can_be_split_one_by_one() {
    let (_, bytes) = textured_file(&Options::default());
    let mut whole = Decoder::new();
    whole.push(&bytes);
    let mut levels = vec![];
    while whole.step().unwrap().is_some() {
        levels.push(whole.mesh().unwrap().canonical());
    }
    for n in [1, 7] {
        let mut d = Decoder::new();
        d.push(&bytes);
        let (mut at, mut count) = (0, 0);
        while let Some(e) = d.expand(n).unwrap() {
            let v = d.mesh().unwrap().num_verts;
            assert!(v <= count + n || e == Event::Header);
            count = v;
            d.mesh().unwrap().validate().unwrap();
            if d.wave_progress().is_none() {
                assert!(d.mesh().unwrap().canonical() == levels[at]);
                at += 1;
            } else {
                // A copy made in the middle of a wave goes on by itself.
                let mut copy = d.clone();
                copy.step().unwrap();
                assert!(copy.mesh().unwrap().canonical() == levels[at]);
            }
        }
        assert_eq!(at, levels.len());
        assert!(d.finished());
    }
}

#[test]
fn damaged_files_give_errors_not_crashes() {
    for complete in [false, true] {
        damage(&textured_file(&Options { lossless: complete, link_components: complete, ..Default::default() }).1);
    }
}

fn damage(bytes: &[u8]) {
    let run = |b: &[u8]| {
        let mut d = Decoder::new();
        d.push(b);
        while let Ok(Some(_)) = d.step() {
            d.mesh().unwrap().validate().unwrap();
        }
        d.finished()
    };
    assert!(run(bytes));
    for n in (0..bytes.len()).step_by(41) {
        assert!(!run(&bytes[..n]), "truncated at {n}");
    }
    let mut rng = StdRng::seed_from_u64(9);
    for _ in 0..if cfg!(debug_assertions) { 300 } else { 3000 } {
        let mut b = bytes.to_vec();
        for _ in 0..rng.gen_range(1..4) {
            let i = rng.gen_range(0..b.len());
            b[i] = rng.gen();
        }
        run(&b);
    }
}

#[test]
fn wall_e_is_lossless() {
    let m = asset("wall-e/walle with textures.obj");
    let opt = Options::default();
    let (bytes, r) = compress(&m, &[], &opt, &mut |_, _| {}).unwrap();
    let (full, _, _) = CodecMesh::build(&m, 12, 12, true, false).unwrap();
    let mut d = Decoder::new();
    d.push(&bytes);
    while d.step().unwrap().is_some() {}
    assert!(d.finished() && d.mesh().unwrap().canonical() == full.canonical());
    // Every component ends up as a single point, as in the thesis.
    assert_eq!(r.preprocess.components, 119);
    assert!(bytes.len() < 75_000, "{} bytes", bytes.len());
}

#[test]
fn fast_weights_match_the_general_ones() {
    let rng = &mut StdRng::seed_from_u64(5);
    let mut seen = 0;
    let mut check = |input: &PolyMesh| {
        let (mut m, _, _) = CodecMesh::build(input, 12, 12, true, false).unwrap();
        for kind in [MetricKind::Geometry, MetricKind::Texture, MetricKind::Combined] {
            let metric = Metric::new(kind, 0.5, &m);
            // At several stages of the simplification.
            for _ in 0..3 {
                let (mut weigher, mut scratch, mut out) = (Weigher::default(), MetricScratch::default(), vec![]);
                for a in (0..m.verts.len() as u32).filter(|&a| m.verts[a as usize].alive) {
                    weigher.weigh(&metric, &m, a, |_| true, &mut out);
                }
                for &(a, b, w) in &out {
                    let slow = metric.full_weight(&m, a, b, &mut scratch);
                    // Rounding may turn a flat triangle into a flipped one, or not.
                    let flat = slow >= 2.0 * metric.diagonal * 0.5 || w >= 2.0 * metric.diagonal * 0.5;
                    let near = (w - slow).abs() <= 1e-2 + 1e-3 * slow;
                    assert!(w == slow || near || (flat && metric.kind != MetricKind::Texture && w.is_finite() && slow.is_finite()), "{a} {b}: {w} instead of {slow}");
                    seen += (w.is_finite() && near) as usize;
                }
                out.retain(|e| e.2.is_finite());
                out.sort_by(|x, y| x.2.total_cmp(&y.2));
                for (a, b, _) in out.into_iter().take(m.num_verts / 5) {
                    if m.verts[a as usize].alive && m.verts[b as usize].alive && m.has_edge(a, b) && m.can_contract(a, b) {
                        m.contract(a, b);
                    }
                }
            }
        }
    };
    (0..30).for_each(|_| check(&soup(rng)));
    let grid = textured_file(&Options::default()).0;
    check(&grid);
    assert!(seen > 1000, "{seen}");
}

#[test]
fn levels_group_the_packets() {
    for lossless in [false, true] {
        let (_, bytes) = textured_file(&Options { lossless, ..Options::default() });
        let mut d = Decoder::new();
        d.push(&bytes);
        let (mut last, mut done) = (0, 0);
        d.step().unwrap();
        let h = d.header().unwrap().clone();
        assert_eq!(*h.levels.last().unwrap(), h.mesh_packets + h.texture_packets);
        assert!(h.levels.len() < h.mesh_packets + h.texture_packets);
        for &end in &h.levels {
            while done < end {
                assert!(d.step().unwrap().is_some());
                done += 1;
            }
            assert!(d.consumed() > last * 5 / 4, "a level should bring something");
            last = d.consumed();
        }
        assert!(d.finished());
    }
}

/// `v2-textured.plyc` was written by version 2 of the format, from the same model.
#[test]
fn older_files_still_open() {
    let read = |bytes: &[u8]| {
        let mut d = Decoder::new();
        d.push(bytes);
        while d.step().unwrap().is_some() {}
        assert!(d.finished());
        d
    };
    let now = read(&textured_file(&Options::default()).1);
    let bytes = include_bytes!("../../test-data/v2-textured.plyc");
    let second = read(bytes);
    // Version 1 is the same without its table of levels, at the end of the header.
    let (size, levels) = (bytes[5] as usize, 1 + second.header().unwrap().levels.len());
    assert!(size < 128, "both lengths fit in one byte");
    let first = read(&[&b"PLYC\x01"[..], &[(size - levels) as u8], &bytes[6..6 + size - levels], &bytes[6 + size..]].concat());
    for d in [&first, &second] {
        assert!(d.mesh().unwrap().canonical() == now.mesh().unwrap().canonical());
        assert!(d.texture(0).unwrap().to_rgba(4096) == now.texture(0).unwrap().to_rgba(4096));
    }
    let g = first.header().unwrap();
    assert_eq!(g.levels, (1..=g.mesh_packets + g.texture_packets).collect::<Vec<_>>());
}

/// Faces must not turn over, even little by little: the comparison is with the original.
#[test]
fn simplified_surfaces_keep_their_front() {
    use rand::{rngs::StdRng, Rng, SeedableRng};
    // A rough sphere, with thin triangles near its poles.
    let mut rng = StdRng::seed_from_u64(3);
    let (n, k) = (160, 80);
    let mut obj = String::new();
    for j in 0..=k {
        for i in 0..n {
            let (a, h) = (i as f32 / n as f32 * std::f32::consts::TAU, j as f32 / k as f32 * std::f32::consts::PI);
            let r = if j % k == 0 { 1.0 } else { 1.0 + rng.gen_range(0.0..0.01) };
            obj += &format!("v {} {} {}\n", r * h.sin() * a.cos(), r * h.cos(), r * h.sin() * a.sin());
        }
    }
    let id = |i: usize, j: usize| j * n + i % n + 1;
    for j in 0..k {
        for i in 0..n {
            obj += &format!("f {} {} {}\nf {} {} {}\n", id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j), id(i + 1, j + 1), id(i, j + 1));
        }
    }
    let m = PolyMesh::from_obj(&obj).unwrap();
    let (data, report) = compress(&m, &[], &Options::default(), &mut |_, _| {}).unwrap();
    let mut full = Decoder::new();
    full.push(&data);
    while full.step().unwrap().is_some() {}
    let reference = full.render_mesh().unwrap();
    let mut d = Decoder::new();
    d.push(&data);
    let mut seen = 0;
    while d.step().unwrap().is_some() {
        let vertices = d.mesh().unwrap().num_verts;
        if (100..report.vertices / 2).contains(&vertices) {
            let turned = crate::progressive::error::turned_area(&reference, &d.render_mesh().unwrap());
            assert!(turned < 0.005, "{turned} at {vertices} vertices");
            seen += 1;
        }
    }
    assert!(seen > 3);
}
