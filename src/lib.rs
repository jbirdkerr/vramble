//! vramble: NVIDIA GPU telemetry through NVML.
//!
//! All GPU access goes through [`backend::Backend`]. The binary in `main.rs` only
//! parses arguments and dispatches to [`commands`].

#![forbid(unsafe_code)]

pub mod backend;
pub mod cli;
pub mod commands;
pub mod config;
pub mod duration;
pub mod error;
pub mod logging;
pub mod model;
pub mod procs;
pub mod query;
pub mod render;
pub mod sampler;
pub mod sinks;

pub use error::{Error, Result};

/// Process exit codes.
pub mod exit {
    pub const OK: u8 = 0;
    pub const RUNTIME: u8 = 1;
    pub const USAGE: u8 = 2;
    pub const NVML_UNAVAILABLE: u8 = 3;
}
