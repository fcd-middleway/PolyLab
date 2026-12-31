//! Progressive codec for textured surface meshes, after the PhD thesis
//! *Compression progressive de maillages surfaciques texturés* (F. Caillaud, 2017).
//!
//! `mesh` holds the working mesh, `metrics` and `simplify` choose and perform the edge
//! contractions, `wave_codec` codes them, `texture` codes images, `perceptual` orders the
//! packets, and `stream` puts everything together: [`compress`] and [`Decoder`].

mod fan;
pub mod error;
pub mod exact;
pub mod mesh;
pub mod metrics;
pub mod perceptual;
pub mod render_mesh;
pub mod simplify;
pub mod stream;
pub mod texture;
pub mod topology;
pub mod wave_codec;
#[cfg(all(target_arch = "wasm32", feature = "wasm"))]
pub mod wasm;

pub use error::{geometric_error, GeometricError};
pub use metrics::MetricKind;
pub use render_mesh::RenderMesh;
pub use simplify::WaveSize;
pub use stream::{compress, CompressionReport, Decoder, Event, InputTexture, Multiplex, Options};

#[cfg(test)]
mod tests;
