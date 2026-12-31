//! Visual quality of a level of detail: renders of a few views, compared with MS-SSIM.
//! Used to decide whether the next packet should refine the mesh or the texture.

use super::render_mesh::RenderMesh;
use glam::{Mat3, Vec3};

pub const SIZE: usize = 256;
const BACKGROUND: f32 = 0.5;

/// What each pixel of the views shows, before texturing.
pub struct ViewBuffer {
    /// Material (`u16::MAX` = background), shading, texture coordinates.
    pixels: Vec<(u16, f32, [f32; 2])>,
}

/// Brightness of a texture.
pub struct Luma {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Luma {
    pub fn from_rgba((w, h, px): (u32, u32, Vec<u8>)) -> Self {
        let data = px.chunks_exact(4).map(|p| (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) / 255.0).collect();
        Self { width: w as usize, height: h as usize, data }
    }
    fn at(&self, uv: [f32; 2]) -> f32 {
        let i = |t: f32, n: usize| (((t - t.floor()) * n as f32) as usize).min(n - 1);
        self.data[i(uv[1], self.height) * self.width + i(uv[0], self.width)]
    }
}

pub struct Cameras {
    views: Vec<Mat3>,
    centre: Vec3,
    scale: f32,
}

impl Cameras {
    /// `n` directions spread evenly over the sphere (golden spiral), framed on the full mesh.
    pub fn around(m: &RenderMesh, n: usize) -> Self {
        let (lo, hi) = m.positions.chunks_exact(3).map(Vec3::from_slice)
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p)));
        let centre = if m.positions.is_empty() { Vec3::ZERO } else { (lo + hi) * 0.5 };
        let radius = m.positions.chunks_exact(3).map(|p| Vec3::from_slice(p).distance(centre)).fold(1e-12, f32::max);
        let views: Vec<Mat3> = (0..n).map(|i| {
            let y = 1.0 - (2 * i + 1) as f32 / n as f32;
            let (sin, cos) = (i as f32 * 2.399_963_2).sin_cos();
            let r = (1.0 - y * y).sqrt();
            let z = Vec3::new(r * cos, y, r * sin);
            let x = Vec3::Y.cross(z).try_normalize().unwrap_or(Vec3::X);
            Mat3::from_cols(x, z.cross(x), z).transpose()
        }).collect();
        Self { views, centre, scale: SIZE as f32 * 0.49 / radius }
    }

    pub fn rasterize(&self, m: &RenderMesh) -> Vec<ViewBuffer> {
        self.views.iter().map(|v| self.rasterize_view(m, v)).collect()
    }

    fn rasterize_view(&self, m: &RenderMesh, view: &Mat3) -> ViewBuffer {
        let half = SIZE as f32 * 0.5;
        let p: Vec<Vec3> = m.positions.chunks_exact(3)
            .map(|p| {
                let q = *view * (Vec3::from_slice(p) - self.centre) * self.scale;
                Vec3::new(q.x + half, half - q.y, q.z)
            })
            .collect();
        // From above and to the left of the viewer.
        let light = view.transpose() * Vec3::new(-0.4, 0.5, 0.77);
        let shade: Vec<f32> = m.normals.chunks_exact(3).map(|n| 0.25 + 0.75 * Vec3::from_slice(n).dot(light).abs()).collect();
        let mut depth = vec![f32::NEG_INFINITY; SIZE * SIZE];
        let mut pixels = vec![(u16::MAX, 0.0, [0.0; 2]); SIZE * SIZE];
        for &(mat, first, count) in &m.groups {
            for t in m.indices[first as usize..(first + count) as usize].chunks_exact(3) {
                let [a, b, c] = [p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]];
                let area = (b - a).truncate().perp_dot((c - a).truncate());
                if area.abs() < 1e-9 {
                    continue;
                }
                let lo = a.min(b).min(c);
                let hi = a.max(b).max(c);
                let range = |l: f32, h: f32| (l - 0.5).ceil().max(0.0) as usize..((h - 0.5).floor() + 1.0).clamp(0.0, SIZE as f32) as usize;
                let inv = 1.0 / area;
                for y in range(lo.y, hi.y) {
                    for x in range(lo.x, hi.x) {
                        let q = glam::Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                        let w1 = (q - a.truncate()).perp_dot((c - a).truncate()) * inv;
                        let w2 = (b - a).truncate().perp_dot(q - a.truncate()) * inv;
                        let w0 = 1.0 - w1 - w2;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let z = w0 * a.z + w1 * b.z + w2 * c.z;
                        let i = y * SIZE + x;
                        if z > depth[i] {
                            depth[i] = z;
                            let s = w0 * shade[t[0] as usize] + w1 * shade[t[1] as usize] + w2 * shade[t[2] as usize];
                            let uv = m.uv(t[0]) * w0 + m.uv(t[1]) * w1 + m.uv(t[2]) * w2;
                            pixels[i] = (mat, s, uv.to_array());
                        }
                    }
                }
            }
        }
        ViewBuffer { pixels }
    }
}

/// Applies the textures (`texture_of[material]`) to the views.
pub fn shade(views: &[ViewBuffer], textures: &[Luma], texture_of: &[Option<usize>]) -> Vec<Vec<f32>> {
    views.iter()
        .map(|v| {
            v.pixels.iter()
                .map(|&(mat, s, uv)| match mat {
                    u16::MAX => BACKGROUND,
                    _ => s * texture_of.get(mat as usize).copied().flatten().map_or(0.8, |t| textures[t].at(uv)),
                })
                .collect()
        })
        .collect()
}

const WEIGHTS: [f32; 5] = [0.0448, 0.2856, 0.3001, 0.2363, 0.1333];

const RADIUS: usize = 5;
const KERNEL: [f32; RADIUS + 1] = [0.2660, 0.2130, 0.1095, 0.0361, 0.0076, 0.0010];

/// `out = Σ KERNEL[k] * (row(-k) + row(k))`, in a form that compilers turn into SIMD.
fn convolve<'a>(out: &mut [f32], row: impl Fn(isize) -> &'a [f32]) {
    let n = out.len();
    let at = |k: isize| &row(k)[..n];
    let (c, a1, b1, a2, b2) = (at(0), at(-1), at(1), at(-2), at(2));
    let (a3, b3, a4, b4, a5, b5) = (at(-3), at(3), at(-4), at(4), at(-5), at(5));
    for x in 0..n {
        out[x] = KERNEL[0] * c[x]
            + KERNEL[1] * (a1[x] + b1[x])
            + KERNEL[2] * (a2[x] + b2[x])
            + KERNEL[3] * (a3[x] + b3[x])
            + KERNEL[4] * (a4[x] + b4[x])
            + KERNEL[5] * (a5[x] + b5[x]);
    }
}

fn blur(src: &[f32], n: usize) -> Vec<f32> {
    let mut tmp = vec![0.0; n * n];
    let mut out = vec![0.0; n * n];
    let mut padded = vec![0.0; n + 2 * RADIUS];
    for (row, t) in src.chunks_exact(n).zip(tmp.chunks_exact_mut(n)) {
        padded[..RADIUS].fill(row[0]);
        padded[RADIUS..RADIUS + n].copy_from_slice(row);
        padded[RADIUS + n..].fill(row[n - 1]);
        convolve(t, |k| &padded[(RADIUS as isize + k) as usize..]);
    }
    for (y, o) in out.chunks_exact_mut(n).enumerate() {
        convolve(o, |k| &tmp[(y as isize + k).clamp(0, n as isize - 1) as usize * n..]);
    }
    out
}

fn halve(src: &[f32], n: usize) -> Vec<f32> {
    let h = n / 2;
    (0..h * h)
        .map(|i| {
            let j = i / h * 2 * n + i % h * 2;
            (src[j] + src[j + 1] + src[j + n] + src[j + n + 1]) * 0.25
        })
        .collect()
}

/// Reference image with the statistics that every comparison needs.
pub struct Reference {
    scales: Vec<(usize, Vec<f32>, Vec<f32>, Vec<f32>)>, // size, image, mean, variance
}

impl Reference {
    pub fn new(img: Vec<f32>) -> Self {
        let mut scales = Vec::new();
        let (mut img, mut n) = (img, SIZE);
        for _ in WEIGHTS {
            let mean = blur(&img, n);
            let sq: Vec<f32> = img.iter().map(|v| v * v).collect();
            let var = blur(&sq, n).iter().zip(&mean).map(|(s, m)| s - m * m).collect();
            let next = halve(&img, n);
            scales.push((n, img, mean, var));
            img = next;
            n /= 2;
        }
        Self { scales }
    }

    /// Multi-scale structural similarity, 1 for identical images.
    pub fn ms_ssim(&self, other: &[f32]) -> f32 {
        const C1: f32 = 0.0001;
        const C2: f32 = 0.0009;
        let mut img = other.to_vec();
        let mut score = 1.0;
        for (k, (n, a, ma, va)) in self.scales.iter().enumerate() {
            let mb = blur(&img, *n);
            let bb = blur(&img.iter().map(|v| v * v).collect::<Vec<_>>(), *n);
            let ab = blur(&img.iter().zip(a).map(|(x, y)| x * y).collect::<Vec<_>>(), *n);
            let (mut cs, mut full) = (0f64, 0f64);
            for i in (0..n * n).step_by(8) {
                // Eight pixels at a time. Every scale has a multiple of 8 pixels.
                let of = |v: &[f32]| -> [f32; 8] { v[i..i + 8].try_into().unwrap() };
                let (ma, mb, va, bb, ab) = (of(ma), of(&mb), of(va), of(&bb), of(&ab));
                let c: [f32; 8] = std::array::from_fn(|k| (2.0 * (ab[k] - ma[k] * mb[k]) + C2) / (va[k] + bb[k] - mb[k] * mb[k] + C2));
                let f: [f32; 8] = std::array::from_fn(|k| c[k] * (2.0 * ma[k] * mb[k] + C1) / (ma[k] * ma[k] + mb[k] * mb[k] + C1));
                cs += c.iter().sum::<f32>() as f64;
                full += f.iter().sum::<f32>() as f64;
            }
            let v = if k == WEIGHTS.len() - 1 { full } else { cs } / (n * n) as f64;
            score *= (v.max(0.0) as f32).powf(WEIGHTS[k]);
            img = halve(&img, *n);
        }
        score
    }
}

pub fn score(refs: &[Reference], images: &[Vec<f32>]) -> f32 {
    refs.iter().zip(images).map(|(r, i)| r.ms_ssim(i)).sum::<f32>() / refs.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_ssim_ranks_distortions() {
        let img: Vec<f32> = (0..SIZE * SIZE).map(|i| 0.5 + 0.4 * ((i % SIZE) as f32 * 0.2).sin() * ((i / SIZE) as f32 * 0.13).cos()).collect();
        let noisy = |a: f32| -> Vec<f32> { img.iter().enumerate().map(|(i, v)| v + a * (((i * 7919) % 101) as f32 / 50.0 - 1.0)).collect() };
        let r = Reference::new(img.clone());
        assert!((r.ms_ssim(&img) - 1.0).abs() < 1e-4);
        let (a, b, c) = (r.ms_ssim(&noisy(0.02)), r.ms_ssim(&noisy(0.1)), r.ms_ssim(&vec![0.5; SIZE * SIZE]));
        assert!(1.0 > a && a > b && b > c, "{a} {b} {c}");
    }
}
