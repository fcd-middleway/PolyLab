//! Progressive codec for textured surface meshes, after the PhD thesis
//! *Compression progressive de maillages surfaciques texturés* (F. Caillaud, 2017).

pub mod mesh;
pub mod metrics;
pub mod simplify;
pub mod wave_codec;

#[cfg(test)]
mod tests;
