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
    let metric = Metric::new(kind, 0.5, &full, has_uv);
    let mut m = full.clone();
    let waves = decimate(&mut m, &metric, size, &mut |_| {});
    m.validate().unwrap_or_else(|e| panic!("{name}: base: {e}"));

    // Base mesh in the decoder's numbering.
    let shape = Shape { has_uv, num_materials: 1 + full.faces.iter().map(|f| f.material as u32).max().unwrap_or(0) };
    let mut base = CodecMesh::default();
    let mut t = Truth {
        source: &m,
        vert_to_source: vec![],
        vert_from_source: vec![NONE; m.verts.len()],
        face_to_source: vec![],
        wave: &[],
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
        t.record_of.fill(NONE);
        for (i, r) in wave.iter().enumerate() {
            t.record_of[r.s0 as usize] = i as u32;
        }
        t.wave = wave;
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
    for seed in 0..3000 {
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
