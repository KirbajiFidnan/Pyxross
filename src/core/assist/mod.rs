//! Pixel-art constructive geometry, scene perception, 2.5D shading, linting,
//! constrained editing, surgical component transforms, and declarative sprite compilation.
//!
//! Pure core module: no UI crates, no filesystem I/O, deterministic and headless-testable.

pub mod color_ramp;
pub mod constraints;
pub mod lint;
pub mod perception;
pub mod primitives;
pub mod recipe;
pub mod shading;
pub mod voxel;
pub mod warp;
pub mod workflow;
