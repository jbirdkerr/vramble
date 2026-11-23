//! Data model shared by every backend and sink.
//!
//! Fields the GPU or driver cannot report are `None` (or empty), never an error.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Static information about one device. It does not change while the process runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub index: u32,
    pub uuid: String,
    pub name: String,
    pub mem_total_bytes: u64,
    pub driver_version: String,
    /// CUDA driver API version as `major.minor`, e.g. `13.1`.
    pub cuda_version: Option<String>,
}

/// One reading of one device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuSample {
    pub index: u32,
    pub uuid: String,
    pub util_gpu_pct: Option<u32>,
    /// Memory-controller utilization (share of time memory was read or written),
    /// not used/total. Use `mem_used_bytes / mem_total_bytes` for occupancy.
    pub util_mem_pct: Option<u32>,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub temperature_c: Option<u32>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    /// `None` on passively cooled cards. Averaged over all fans.
    pub fan_pct: Option<u32>,
    pub clock_sm_mhz: Option<u32>,
    pub clock_mem_mhz: Option<u32>,
    pub pstate: Option<u8>,
    /// Active clock throttle reasons in snake_case, e.g. `sw_power_cap`.
    #[serde(default)]
    pub throttle_reasons: Vec<String>,
    pub ecc_errors: Option<EccErrors>,
    #[serde(default)]
    pub processes: Vec<ProcSample>,
}

impl GpuSample {
    /// VRAM occupancy as a ratio in `0.0..=1.0`.
    pub fn mem_used_ratio(&self) -> f64 {
        if self.mem_total_bytes == 0 {
            0.0
        } else {
            self.mem_used_bytes as f64 / self.mem_total_bytes as f64
        }
    }
}

/// Lifetime (aggregate) ECC error counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EccErrors {
    pub corrected: u64,
    pub uncorrected: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcSample {
    pub pid: u32,
    pub name: String,
    /// `None` when the driver cannot attribute memory to the process (e.g. WSL2/WDDM).
    pub used_mem_bytes: Option<u64>,
    pub kind: ProcKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcKind {
    Compute,
    Graphics,
}

impl ProcKind {
    pub fn short(self) -> &'static str {
        match self {
            ProcKind::Compute => "C",
            ProcKind::Graphics => "G",
        }
    }
}

/// One immutable reading of every device, as broadcast by the sampler.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(rename = "timestamp_ms", with = "unix_ms")]
    pub ts: SystemTime,
    pub gpus: Vec<GpuSample>,
}

mod unix_ms {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(ts: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        let ms = ts
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        s.serialize_u64(u64::try_from(ms).unwrap_or(u64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        let ms = u64::deserialize(d)?;
        Ok(UNIX_EPOCH + Duration::from_millis(ms))
    }
}
