//! NVML backend. `nvml-wrapper` loads `libnvidia-ml.so.1` at runtime, so there is no
//! build-time CUDA dependency and the binary starts (and reports a clear error) on
//! machines without the driver.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::Mutex;

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, EccCounter, MemoryError, TemperatureSensor};
use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::error::NvmlError;
use nvml_wrapper::struct_wrappers::device::ProcessInfo;

use super::Backend;
use crate::model::{DeviceInfo, EccErrors, GpuSample, ProcKind, ProcSample};
use crate::procs::ProcFs;
use crate::{Error, Result};

pub struct NvmlBackend {
    nvml: Nvml,
    procfs: ProcFs,
    /// `(device index, field)` pairs already logged as unavailable.
    logged: Mutex<HashSet<(u32, &'static str)>>,
}

impl NvmlBackend {
    pub fn open(lib_path: Option<&Path>) -> Result<Self> {
        let nvml = match lib_path {
            Some(p) => Nvml::builder().lib_path(p.as_os_str()).init(),
            None => Nvml::builder()
                .lib_path(OsStr::new("libnvidia-ml.so.1"))
                .init(),
        }
        .map_err(unavailable)?;
        Ok(Self {
            nvml,
            procfs: ProcFs::default(),
            logged: Mutex::new(HashSet::new()),
        })
    }

    /// Turn a per-field result into an `Option`, logging the first failure per
    /// device and field. One unsupported field never fails the whole sample.
    fn field<T>(&self, idx: u32, field: &'static str, r: Result<T, NvmlError>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                let first = self
                    .logged
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert((idx, field));
                if first {
                    match e {
                        NvmlError::NotSupported => {
                            tracing::debug!(gpu = idx, field, "not supported by this GPU/driver");
                        }
                        e => tracing::debug!(gpu = idx, field, error = %e, "unavailable"),
                    }
                }
                None
            }
        }
    }

    fn sample_device(&self, idx: u32) -> Result<GpuSample> {
        let dev = self.nvml.device_by_index(idx)?;
        let mem = dev.memory_info()?;
        let uuid = dev.uuid()?;
        let util = self.field(idx, "utilization", dev.utilization_rates());

        let fan_pct = self
            .field(idx, "num_fans", dev.num_fans())
            .filter(|n| *n > 0)
            .and_then(|n| {
                let speeds: Vec<u32> = (0..n)
                    .filter_map(|i| self.field(idx, "fan_speed", dev.fan_speed(i)))
                    .collect();
                (!speeds.is_empty()).then(|| speeds.iter().sum::<u32>() / speeds.len() as u32)
            });

        let throttle_reasons = self
            .field(idx, "throttle_reasons", dev.current_throttle_reasons())
            .map(|r| {
                r.iter_names()
                    .map(|(n, _)| n.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        let ecc_errors = match (
            self.field(
                idx,
                "ecc_corrected",
                dev.total_ecc_errors(MemoryError::Corrected, EccCounter::Aggregate),
            ),
            self.field(
                idx,
                "ecc_uncorrected",
                dev.total_ecc_errors(MemoryError::Uncorrected, EccCounter::Aggregate),
            ),
        ) {
            (None, None) => None,
            (c, u) => Some(EccErrors {
                corrected: c.unwrap_or(0),
                uncorrected: u.unwrap_or(0),
            }),
        };

        let pstate = self
            .field(idx, "pstate", dev.performance_state())
            .map(|p| p.as_c())
            .and_then(|c| u8::try_from(c).ok())
            .filter(|c| *c <= 15);

        let mut processes = Vec::new();
        if let Some(list) = self.field(idx, "compute_processes", dev.running_compute_processes()) {
            processes.extend(list.into_iter().map(|p| self.proc(p, ProcKind::Compute)));
        }
        if let Some(list) = self.field(idx, "graphics_processes", dev.running_graphics_processes())
        {
            processes.extend(list.into_iter().map(|p| self.proc(p, ProcKind::Graphics)));
        }

        Ok(GpuSample {
            index: idx,
            uuid,
            util_gpu_pct: util.as_ref().map(|u| u.gpu),
            util_mem_pct: util.as_ref().map(|u| u.memory),
            mem_used_bytes: mem.used,
            mem_total_bytes: mem.total,
            temperature_c: self.field(idx, "temperature", dev.temperature(TemperatureSensor::Gpu)),
            power_w: self
                .field(idx, "power_usage", dev.power_usage())
                .map(milliwatts),
            power_limit_w: self
                .field(idx, "power_limit", dev.enforced_power_limit())
                .map(milliwatts),
            fan_pct,
            clock_sm_mhz: self.field(idx, "clock_sm", dev.clock_info(Clock::SM)),
            clock_mem_mhz: self.field(idx, "clock_mem", dev.clock_info(Clock::Memory)),
            pstate,
            throttle_reasons,
            ecc_errors,
            processes,
        })
    }

    fn proc(&self, p: ProcessInfo, kind: ProcKind) -> ProcSample {
        ProcSample {
            pid: p.pid,
            name: self.procfs.name(p.pid).unwrap_or_else(|| "?".to_owned()),
            used_mem_bytes: match p.used_gpu_memory {
                UsedGpuMemory::Used(b) => Some(b),
                UsedGpuMemory::Unavailable => None,
            },
            kind,
        }
    }
}

impl Backend for NvmlBackend {
    fn devices(&self) -> Result<Vec<DeviceInfo>> {
        let driver_version = self.nvml.sys_driver_version()?;
        let cuda_version = self
            .nvml
            .sys_cuda_driver_version()
            .ok()
            .map(|v| format!("{}.{}", v / 1000, (v % 1000) / 10));
        let count = self.nvml.device_count()?;
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let info = self.nvml.device_by_index(idx).and_then(|d| {
                Ok(DeviceInfo {
                    index: idx,
                    uuid: d.uuid()?,
                    name: d.name()?,
                    mem_total_bytes: d.memory_info()?.total,
                    driver_version: driver_version.clone(),
                    cuda_version: cuda_version.clone(),
                })
            });
            match info {
                Ok(i) => out.push(i),
                Err(e) => tracing::warn!(gpu = idx, error = %e, "skipping device"),
            }
        }
        Ok(out)
    }

    fn sample(&self) -> Result<Vec<GpuSample>> {
        let count = self.nvml.device_count()?;
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            match self.sample_device(idx) {
                Ok(s) => out.push(s),
                Err(e) => tracing::warn!(gpu = idx, error = %e, "device sample failed"),
            }
        }
        Ok(out)
    }
}

fn milliwatts(mw: u32) -> f64 {
    f64::from(mw) / 1000.0
}

/// Map an NVML init failure to an actionable message.
fn unavailable(e: NvmlError) -> Error {
    let (reason, hint) = match &e {
        NvmlError::LibloadingError(_) | NvmlError::LibraryNotFound => (
            "NVML not found".to_owned(),
            "install the NVIDIA driver (on WSL2, the Windows driver provides /usr/lib/wsl/lib/libnvidia-ml.so.1) or run with --backend mock",
        ),
        NvmlError::DriverNotLoaded => (
            "NVIDIA driver not loaded".to_owned(),
            "check that `nvidia-smi` works, then retry",
        ),
        NvmlError::NoPermission => (
            "permission denied opening the GPU".to_owned(),
            "check permissions on /dev/nvidia* or run as a user in the video group",
        ),
        other => (
            format!("NVML initialization failed ({other})"),
            "check that `nvidia-smi` works; run `vramble check` for details",
        ),
    };
    Error::NvmlUnavailable {
        reason,
        hint: hint.to_owned(),
    }
}
