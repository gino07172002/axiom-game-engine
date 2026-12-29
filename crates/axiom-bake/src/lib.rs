//! Bakes the light of a content package into its lightmaps, on the CPU. A tool: the engine does
//! not depend on it. The result is the same for the same input, however many threads work.
pub mod bvh;
pub mod hdr;
pub mod raster;
