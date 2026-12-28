//! EldenRingGTAO — standalone visibility-bitmask GTAO replacement extracted from
//! Elden Ring PC Remaster (FSS v0.25) and reimplemented in Rust.
//!
//! Only the AO replacement is kept: no DLSS/Streamline, no menu, no POM/gloss/LOD
//! patches. Builds `d3d12.dll`, a DirectX 12 proxy that swaps the game's four
//! `ScreenSpaceAO2*` pixel shaders for the bitmask GTAO DXIL twins at PSO creation.

mod config;
mod logger;
mod twins;

#[cfg(target_os = "windows")]
mod exports;
#[cfg(target_os = "windows")]
mod hook;
