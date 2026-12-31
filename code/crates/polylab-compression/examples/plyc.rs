//! Command-line codec, used for measurements and by scripts.
//!
//! ```text
//! plyc compress in.obj out.plyc [--bits N] [--metric NAME] [--floor N] [--no-perceptual] [--link]
//! plyc info in.plyc            size and error of each level of detail
//! ```
use polylab_compression::progressive::*;
use polylab_core::poly_mesh::{parse_mtl_diffuse, PolyMesh};
use std::{path::Path, time::Instant};

fn load_textures(obj: &Path, m: &PolyMesh) -> Vec<InputTexture> {
    let dir = obj.parent().unwrap();
    let mut out: Vec<InputTexture> = vec![];
    for lib in &m.material_libs {
        let Ok(mtl) = std::fs::read_to_string(dir.join(lib)).or_else(|_| std::fs::read_to_string(obj.with_extension("mtl"))) else { continue };
        for (mat, file) in parse_mtl_diffuse(&mtl) {
            let Some(id) = m.materials.iter().position(|x| *x == mat) else { continue };
            if let Some(t) = out.iter_mut().find(|t| t.name == file) {
                t.materials.push(id as u16);
                continue;
            }
            let Ok(img) = image::open(dir.join(&file)) else { eprintln!("missing texture {file}"); continue };
            let img = img.to_rgba8();
            out.push(InputTexture { name: file, width: img.width(), height: img.height(), rgba: img.into_raw(), materials: vec![id as u16] });
        }
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |n: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1));
    match a.first().map(|s| s.as_str()) {
        Some("compress") => {
            let path = Path::new(&a[1]);
            let m = PolyMesh::from_obj(&std::fs::read_to_string(path).unwrap()).unwrap();
            let tex = load_textures(path, &m);
            let mut o = Options::default();
            if let Some(b) = opt("--bits") { o.position_bits = b.parse().unwrap() }
            if let Some(b) = opt("--floor") { o.texture_floor = b.parse().unwrap() }
            if let Some(k) = opt("--metric") { o.metric = MetricKind::from_name(k).unwrap() }
            o.perceptual = !a.iter().any(|x| x == "--no-perceptual");
            o.link_components = a.iter().any(|x| x == "--link");
            let t = Instant::now();
            let mut stage = (String::new(), Instant::now());
            let (bytes, r) = compress(&m, &tex, &o, &mut |s, _| {
                if s != stage.0 {
                    if !stage.0.is_empty() { println!("  {}: {:?}", stage.0, stage.1.elapsed()) }
                    stage = (s.into(), Instant::now());
                }
            }).unwrap();
            println!("compressed in {:?}\n{r:#?}", t.elapsed());
            println!("mesh: {:.2} bits/vertex", r.mesh_bytes as f64 * 8.0 / r.vertices as f64);
            std::fs::write(&a[2], bytes).unwrap();
        }
        Some("info") => {
            let data = std::fs::read(&a[1]).unwrap();
            let mut full = Decoder::new();
            full.push(&data);
            let t = Instant::now();
            while full.step().unwrap().is_some() {}
            println!("decoded in {:?}, finished={}", t.elapsed(), full.finished());
            let reference = full.render_mesh().unwrap();
            let mut d = Decoder::new();
            d.push(&data);
            while let Some(e) = d.step().unwrap() {
                let err = if e == Event::Mesh { geometric_error(&reference, &d.render_mesh().unwrap()) } else { None };
                println!("{:9} B {:5.1}%  {e:?} v={} f={} {}", d.consumed(), d.consumed() as f64 * 100.0 / data.len() as f64,
                    d.mesh().unwrap().num_verts, d.mesh().unwrap().num_faces,
                    err.map_or(String::new(), |e| format!("rms={:.5} max={:.5}", e.rms, e.max)));
            }
        }
        _ => println!("usage: plyc compress in.obj out.plyc | plyc info in.plyc"),
    }
}
