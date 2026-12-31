//! Command-line codec, used for measurements and by scripts.
//!
//! ```text
//! plyc compress in.obj out.plyc [--bits N] [--metric NAME] [--floor N] [--lossless]
//!      [--keep] [--link] [--order thesis|gain|proportional] [--views N]
//! plyc info in.plyc            size and error of each level of detail
//! plyc rate in.obj [...]       size, times, error (1e-4 of the diagonal) and share of the area seen from behind at the rates of the
//!                              thesis (table 4.2), without textures
//! plyc quality in.plyc         MS-SSIM after 1, 2, 5, 10, 20, 40, 80, 160 and 320 KB
//! ```
use polylab_compression::progressive::*;
use polylab_core::poly_mesh::{parse_mtl_diffuse, ObjReader, PolyMesh};
use std::{io::Read, path::Path, time::Instant};

fn read_obj(path: &Path) -> PolyMesh {
    let (mut file, mut reader, mut piece) = (std::fs::File::open(path).unwrap(), ObjReader::default(), vec![0; 1 << 20]);
    loop {
        match file.read(&mut piece).unwrap() {
            0 => return reader.finish().unwrap(),
            n => reader.push(&piece[..n]).unwrap(),
        }
    }
}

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
            let m = read_obj(path);
            let tex = load_textures(path, &m);
            let mut o = Options::default();
            if let Some(b) = opt("--bits") { o.position_bits = b.parse().unwrap() }
            if let Some(b) = opt("--floor") { o.texture_floor = b.parse().unwrap() }
            if let Some(k) = opt("--metric") { o.metric = MetricKind::from_name(k).unwrap() }
            let views = opt("--views").map_or(42, |v| v.parse().unwrap());
            match opt("--order").map(|s| s.as_str()) {
                Some("gain") => o.multiplex = Multiplex::Gain { views },
                Some("proportional") => o.multiplex = Multiplex::Proportional,
                _ => o.multiplex = Multiplex::Thesis { views },
            }
            o.lossless = a.iter().any(|x| x == "--lossless");
            o.merge_vertices = !a.iter().any(|x| x == "--keep");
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
        Some("rate") => {
            let m = read_obj(Path::new(&a[1]));
            let mut o = Options::default();
            if let Some(k) = opt("--metric") { o.metric = MetricKind::from_name(k).unwrap() }
            if let Some(k) = opt("--wave") { o.wave = WaveSize::Dynamic(k.parse().unwrap()) }
            if let Some(b) = opt("--bits") { o.position_bits = b.parse().unwrap() }
            let t = Instant::now();
            let (data, r) = compress(&m, &[], &o, &mut |_, _| {}).unwrap();
            let (tc, t) = (t.elapsed(), Instant::now());
            let mut full = Decoder::new();
            full.push(&data);
            while full.step().unwrap().is_some() {}
            assert!(full.finished());
            let part = r.parts.map(|b| b / r.vertices as f64);
            print!("[split {:.1} pos {:.1} conn {:.1} uv {:.1}] ", part[0], part[1], part[2], part[3]);
            print!("{} v={} waves={} levels={} bpv={:.2} comp={tc:.2?} dec={:.2?} |", a[1], r.vertices, r.waves, r.levels, data.len() as f64 * 8.0 / r.vertices as f64, t.elapsed());
            let reference = full.render_mesh().unwrap();
            let mut d = Decoder::new();
            d.push(&data);
            let mut last = None;
            let mut rates = vec![0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 12.0, 16.0].into_iter().peekable();
            while d.step().unwrap().is_some() {
                let bpv = d.consumed() as f64 * 8.0 / r.vertices as f64;
                while rates.next_if(|x| *x < bpv).is_some() {
                    let e: Option<GeometricError> = last.as_ref().and_then(|l| geometric_error(&reference, l));
                    print!(" {:.1}/{:.1}%", e.map_or(f32::NAN, |e| e.rms * 1e4), last.as_ref().map_or(0.0, |l| error::turned_area(&reference, l) * 100.0));
                }
                last = d.render_mesh();
            }
            println!();
        }
        Some("quality") => {
            use perceptual::*;
            let data = std::fs::read(&a[1]).unwrap();
            let mut full = Decoder::new();
            full.push(&data);
            while full.step().unwrap().is_some() {}
            let h = full.header().unwrap().clone();
            let texture_of: Vec<Option<usize>> = h.materials.iter().map(|m| m.1).collect();
            let lumas = |d: &Decoder| -> Vec<Luma> { (0..h.texture_names.len()).map(|i| Luma::from_rgba(d.texture(i).unwrap().to_rgba(512))).collect() };
            let reference = full.render_mesh().unwrap();
            let cams = Cameras::around(&reference, 12);
            let image = |d: &Decoder| shade(&cams.rasterize(&d.render_mesh().unwrap()), &lumas(d), &texture_of);
            let refs: Vec<Reference> = image(&full).into_iter().map(Reference::new).collect();
            let mut out = a[1].clone();
            for kb in [1, 2, 5, 10, 20, 40, 80, 160, 320] {
                let mut d = Decoder::new();
                d.push(&data[..(kb * 1000).min(data.len())]);
                while d.step().unwrap().is_some() {}
                out += &format!(" {:.4}", score(&refs, &image(&d)));
            }
            println!("{out}");
        }
        _ => println!("usage: plyc compress in.obj out.plyc | plyc info in.plyc"),
    }
}
