//! Last packet of a mesh: what separates the quantized mesh from the original one.
//!
//! * the edges that preprocessing added between components, to remove them;
//! * for a lossless file, the difference between each original coordinate and its quantized
//!   value. If all values have few decimals, as in most text files, the difference counts
//!   steps of the last decimal; otherwise it counts representable floats.

use super::mesh::*;
use super::wave_codec::Truth;
use crate::entropy::binary::{Coder, IntModel, Prob};
use std::collections::HashMap;

/// Original coordinates of the full mesh, in the decoder's order.
#[derive(Clone, Debug, Default)]
pub struct Exact {
    pub positions: Vec<[f32; 3]>,
    /// One per corner, face after face.
    pub uvs: Vec<[f32; 2]>,
}

/// Unit of the differences: `10^-d`, or `FLOATS`.
const FLOATS: u8 = 255;
const MAX_DECIMALS: u8 = 9;

fn power(d: u8) -> f64 {
    [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9][d as usize]
}

/// Maps floats to integers in the same order, one apart for neighbouring floats.
fn rank(v: f32) -> i32 {
    let b = v.to_bits() as i32;
    if b < 0 { i32::MIN.wrapping_sub(b) } else { b }
}
fn unrank(r: i32) -> f32 {
    f32::from_bits(if r < 0 { i32::MIN.wrapping_sub(r) } else { r } as u32)
}

fn to_steps(v: f32, unit: u8) -> i32 {
    if unit == FLOATS { rank(v) } else { (v as f64 * power(unit)).round() as i32 }
}
fn from_steps(n: i32, unit: u8) -> f32 {
    if unit == FLOATS { unrank(n) } else { (n as f64 / power(unit)) as f32 }
}

/// Fewest decimals that represent every value exactly.
fn choose_unit(values: impl Iterator<Item = f32> + Clone) -> u8 {
    (0..=MAX_DECIMALS)
        .find(|&d| values.clone().all(|v| (v as f64 * power(d)).abs() < 1e9 && from_steps(to_steps(v, d), d) == v))
        .unwrap_or(FLOATS)
}

/// Codes one value given its quantized version.
fn value<C: Coder>(c: &mut C, model: &mut IntModel, unit: u8, near: f32, v: f32) -> f32 {
    let from = to_steps(near, unit);
    let diff = c.int(model, to_steps(v, unit).wrapping_sub(from));
    from_steps(from.wrapping_add(diff), unit)
}

/// Codes the packet. `source` is given by the encoder only.
pub fn code_final<C: Coder>(
    c: &mut C,
    m: &mut CodecMesh,
    q: &Quantizer,
    has_uv: bool,
    exact: bool,
    source: Option<(&Truth, &Original, &[[u32; 2]])>,
) -> Result<Option<Exact>, String> {
    let bad = || "Corrupt compressed file (inconsistent mesh data)".to_string();
    let mut ids = [IntModel::default(), IntModel::default()];
    let links = source.map_or(&[][..], |s| s.2);
    let n = c.uint(&mut ids[0], links.len() as u32) as usize;
    if n > m.num_edges {
        return Err(bad());
    }
    for i in 0..n {
        let ends = links.get(i).map_or([0; 2], |l| l.map(|v| source.unwrap().0.vert_from_source[v as usize]));
        let a = c.uint(&mut ids[1], ends[0]);
        let b = c.uint(&mut ids[1], ends[1]);
        if !m.remove_isolated_edge(a, b) {
            return Err(bad());
        }
    }
    if !exact {
        return Ok(None);
    }

    let mut out = Exact::default();
    let unit = source.map_or(0, |s| choose_unit(s.1.positions.iter().flatten().copied()));
    let unit = c.raw(unit as u32, 8) as u8;
    if unit > MAX_DECIMALS && unit != FLOATS {
        return Err(bad());
    }
    let mut models = [IntModel::default(), IntModel::default(), IntModel::default()];
    out.positions.reserve(m.verts.len());
    for (v, vert) in m.verts.iter().enumerate() {
        let near = q.position(vert.pos);
        let want = source.map_or([0.0; 3], |s| s.1.positions[s.0.vert_to_source[v] as usize]);
        out.positions.push(std::array::from_fn(|k| value(c, &mut models[k], unit, near[k], want[k])));
    }
    if has_uv {
        let unit = source.map_or(0, |s| choose_unit(s.1.uvs.iter().flatten().flat_map(|c| c.1)));
        let unit = c.raw(unit as u32, 8) as u8;
        if unit > MAX_DECIMALS && unit != FLOATS {
            return Err(bad());
        }
        let mut models = [IntModel::default(), IntModel::default()];
        let mut same = Prob::default();
        // Corners of a vertex with the same quantized value nearly always share the exact one.
        let mut known: HashMap<(u32, Uv), [f32; 2]> = HashMap::with_capacity(m.num_verts);
        for (f, face) in m.faces.iter().enumerate() {
            for corner in &face.corners {
                let want = source.map_or([0.0; 2], |(t, o, _)| {
                    let v = t.vert_to_source[corner.v as usize];
                    o.uvs[t.face_to_source[f] as usize].iter().find(|c| c.0 == v).unwrap().1
                });
                let before = known.get(&(corner.v, corner.uv)).copied();
                let uv = match before {
                    Some(b) if !c.bit(&mut same, b != want) => b,
                    _ => {
                        let near = q.uv(corner.uv);
                        std::array::from_fn(|k| value(c, &mut models[k], unit, near[k], want[k]))
                    }
                };
                known.insert((corner.v, corner.uv), uv);
                out.uvs.push(uv);
            }
        }
    }
    if out.positions.iter().flatten().chain(out.uvs.iter().flatten()).any(|v| !v.is_finite()) {
        return Err(bad());
    }
    Ok(Some(out))
}
