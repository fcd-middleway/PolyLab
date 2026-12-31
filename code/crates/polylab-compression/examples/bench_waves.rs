//! Times and sizes the wave codec: `cargo run --release --example bench_waves -- file.obj [metric] [bits]`
use polylab_compression::progressive::{mesh::*, metrics::*, simplify::*};
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = polylab_core::PolyMesh::from_obj(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let bits = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(12);
    let kind = MetricKind::from_name(a.get(2).map_or("Combined", |s| s)).unwrap();
    let t = Instant::now();
    let (mut c, _, rep) = CodecMesh::build(&m, bits, 12, true, false).unwrap();
    println!("build {:?} v={} f={} e={} {rep:?}", t.elapsed(), c.num_verts, c.num_faces, c.num_edges);
    let t = Instant::now();
    let metric = Metric::new(kind, 0.5, &c, m.has_uvs());
    let w = decimate(&mut c, &metric, WaveSize::Dynamic(1.0), &mut |_| {});
    println!("decimate {:?} waves={} base v={} e={} f={}", t.elapsed(), w.len(), c.num_verts, c.num_edges, c.num_faces);
    println!("{:?}", w.iter().map(|w| w.len()).collect::<Vec<_>>());
}
