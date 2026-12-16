//! Developer tools that are not part of the generic engine (engine separation M2, MIG-01).
//!
//! Each tool takes the registry it should run against from its caller; none of them chooses
//! a gameplay profile itself.
pub mod animation_demo;
pub mod benchmark;
pub mod rts_stress;
