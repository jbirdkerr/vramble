//! Consumers of sampler snapshots. Sinks never call the backend directly.

pub mod alerts;
pub mod exporter;
pub mod recorder;
pub mod tui;
