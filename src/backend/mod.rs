//! GPU backends. Every NVML call in the program goes through a [`Backend`].

pub mod mock;
pub mod nvml;

use std::path::PathBuf;

use crate::Result;
use crate::model::{DeviceInfo, GpuSample};

pub trait Backend: Send + Sync {
    /// Static device information: index, uuid, name, total memory, driver and CUDA version.
    fn devices(&self) -> Result<Vec<DeviceInfo>>;
    /// One sample per device. A device that fails to sample is left out and logged,
    /// so one bad device never hides the others.
    fn sample(&self) -> Result<Vec<GpuSample>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum BackendKind {
    #[default]
    Nvml,
    Mock,
}

/// Everything needed to construct a backend.
#[derive(Debug, Clone, Default)]
pub struct BackendOptions {
    pub kind: BackendKind,
    /// Override the NVML shared-library path (default: `libnvidia-ml.so.1` via the loader).
    pub nvml_lib: Option<PathBuf>,
    /// Mock: replay this fixture file instead of the built-in one.
    pub mock_fixture: Option<PathBuf>,
    /// Mock: run a deterministic random walk from this seed instead of replaying a fixture.
    pub mock_seed: Option<u64>,
}

pub fn open(opts: &BackendOptions) -> Result<Box<dyn Backend>> {
    match opts.kind {
        BackendKind::Nvml => Ok(Box::new(nvml::NvmlBackend::open(opts.nvml_lib.as_deref())?)),
        BackendKind::Mock => {
            let fixture = match &opts.mock_fixture {
                Some(path) => mock::Fixture::load(path)?,
                None => mock::Fixture::builtin(),
            };
            Ok(match opts.mock_seed {
                Some(seed) => Box::new(mock::MockBackend::random_walk(fixture, seed)),
                None => Box::new(mock::MockBackend::scripted(fixture)),
            })
        }
    }
}
