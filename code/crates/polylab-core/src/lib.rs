//! PolyLab Core
//! 
//! 3D data structures, format parsers, and compression algorithms.

pub mod mesh;
pub mod obj_parser;
pub mod scene;

// Re-export main types
pub use mesh::{Mesh, Vertex, Face};
pub use obj_parser::{parse_obj, ObjParseError};
pub use scene::{Scene, Camera, Light, MeshEntry};

pub mod poly_mesh;
pub use poly_mesh::PolyMesh;
