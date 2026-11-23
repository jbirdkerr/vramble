//! Mock backend for running and testing without a GPU.
//!
//! * **Scripted** replays the frames of a fixture file in order, looping at the end.
//! * **Random walk** starts from the fixture's first frame and drifts deterministically
//!   from a seed.

use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::Backend;
use crate::model::{DeviceInfo, GpuSample};
use crate::{Error, Result};

const BUILTIN_FIXTURE: &str = include_str!("fixtures/default.json");

/// A fixture file: static devices plus a sequence of sample frames.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fixture {
    pub devices: Vec<DeviceInfo>,
    /// Each frame is the result of one `sample()` call.
    pub frames: Vec<Vec<GpuSample>>,
}

impl Fixture {
    pub fn builtin() -> Self {
        // The built-in fixture is compiled in and covered by tests, so this is a
        // startup invariant rather than a runtime failure.
        #[allow(clippy::expect_used)]
        serde_json::from_str(BUILTIN_FIXTURE).expect("built-in mock fixture is valid")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::FixtureIo {
            path: path.to_owned(),
            source,
        })?;
        let fixture: Fixture =
            serde_json::from_str(&text).map_err(|source| Error::FixtureParse {
                path: path.to_owned(),
                source,
            })?;
        if fixture.frames.is_empty() {
            return Err(Error::Usage(format!(
                "mock fixture {} has no frames",
                path.display()
            )));
        }
        Ok(fixture)
    }
}

pub struct MockBackend {
    devices: Vec<DeviceInfo>,
    mode: Mutex<Mode>,
}

enum Mode {
    Scripted {
        frames: Vec<Vec<GpuSample>>,
        next: usize,
    },
    RandomWalk {
        current: Vec<GpuSample>,
        rng: SplitMix64,
        first: bool,
    },
}

impl MockBackend {
    pub fn scripted(fixture: Fixture) -> Self {
        Self {
            devices: fixture.devices,
            mode: Mutex::new(Mode::Scripted {
                frames: fixture.frames,
                next: 0,
            }),
        }
    }

    pub fn random_walk(fixture: Fixture, seed: u64) -> Self {
        let current = fixture.frames.into_iter().next().unwrap_or_default();
        Self {
            devices: fixture.devices,
            mode: Mutex::new(Mode::RandomWalk {
                current,
                rng: SplitMix64(seed),
                first: true,
            }),
        }
    }
}

impl Backend for MockBackend {
    fn devices(&self) -> Result<Vec<DeviceInfo>> {
        Ok(self.devices.clone())
    }

    fn sample(&self) -> Result<Vec<GpuSample>> {
        let mut mode = self.mode.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *mode {
            Mode::Scripted { frames, next } => {
                let frame = frames.get(*next % frames.len().max(1)).cloned();
                *next = next.wrapping_add(1);
                Ok(frame.unwrap_or_default())
            }
            Mode::RandomWalk {
                current,
                rng,
                first,
            } => {
                if !*first {
                    for gpu in current.iter_mut() {
                        step(gpu, rng);
                    }
                }
                *first = false;
                Ok(current.clone())
            }
        }
    }
}

fn step(gpu: &mut GpuSample, rng: &mut SplitMix64) {
    let walk = |v: u32, rng: &mut SplitMix64, delta: i64, lo: i64, hi: i64| -> u32 {
        let next = i64::from(v) + rng.range(-delta, delta);
        next.clamp(lo, hi) as u32
    };
    gpu.util_gpu_pct = gpu.util_gpu_pct.map(|v| walk(v, rng, 8, 0, 100));
    gpu.util_mem_pct = gpu.util_mem_pct.map(|v| walk(v, rng, 6, 0, 100));
    gpu.temperature_c = gpu.temperature_c.map(|v| walk(v, rng, 2, 30, 92));
    gpu.fan_pct = gpu.fan_pct.map(|v| walk(v, rng, 3, 0, 100));
    gpu.clock_sm_mhz = gpu.clock_sm_mhz.map(|v| walk(v, rng, 45, 210, 2100));
    if let (Some(p), Some(limit)) = (gpu.power_w, gpu.power_limit_w) {
        let next = p + rng.range(-15, 15) as f64;
        gpu.power_w = Some(next.clamp(10.0, limit));
    }
    let step = gpu.mem_total_bytes / 100;
    let delta = rng.range(-2, 2);
    gpu.mem_used_bytes = if delta >= 0 {
        gpu.mem_used_bytes.saturating_add(step * delta as u64)
    } else {
        gpu.mem_used_bytes
            .saturating_sub(step * delta.unsigned_abs())
    }
    .min(gpu.mem_total_bytes);
}

/// Small deterministic PRNG so the mock doesn't need a `rand` dependency.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform integer in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_fixture_covers_required_cases() {
        let fx = Fixture::builtin();
        assert_eq!(fx.devices.len(), 2, "two GPUs");
        assert!(fx.frames.len() >= 3);
        let first = &fx.frames[0];
        assert!(
            first.iter().any(|g| g.fan_pct.is_none()),
            "one GPU has no fan"
        );
        assert!(
            fx.frames
                .iter()
                .flatten()
                .any(|g| g.throttle_reasons.iter().any(|r| r != "gpu_idle")),
            "one GPU throttles"
        );
        let pid_sets: Vec<Vec<u32>> = fx
            .frames
            .iter()
            .map(|f| {
                f.iter()
                    .flat_map(|g| g.processes.iter().map(|p| p.pid))
                    .collect()
            })
            .collect();
        assert!(
            pid_sets.windows(2).any(|w| w[0] != w[1]),
            "processes churn between frames"
        );
        for frame in &fx.frames {
            assert_eq!(frame.len(), fx.devices.len());
        }
    }

    #[test]
    fn scripted_replays_frames_in_order_and_loops() {
        let fx = Fixture::builtin();
        let n = fx.frames.len();
        let expected = fx.frames.clone();
        let mock = MockBackend::scripted(fx);
        for i in 0..n * 2 {
            assert_eq!(mock.sample().unwrap(), expected[i % n]);
        }
    }

    #[test]
    fn random_walk_is_deterministic_for_a_seed() {
        let a = MockBackend::random_walk(Fixture::builtin(), 42);
        let b = MockBackend::random_walk(Fixture::builtin(), 42);
        let c = MockBackend::random_walk(Fixture::builtin(), 7);
        let run = |m: &MockBackend| (0..20).map(|_| m.sample().unwrap()).collect::<Vec<_>>();
        let (ra, rb, rc) = (run(&a), run(&b), run(&c));
        assert_eq!(ra, rb);
        assert_ne!(ra, rc);
        assert_eq!(
            ra[0],
            Fixture::builtin().frames[0],
            "first sample is the seed frame"
        );
    }

    #[test]
    fn random_walk_stays_in_bounds() {
        let m = MockBackend::random_walk(Fixture::builtin(), 1);
        for _ in 0..2_000 {
            for g in m.sample().unwrap() {
                assert!(g.util_gpu_pct.unwrap() <= 100);
                assert!(g.mem_used_bytes <= g.mem_total_bytes);
                assert!(g.power_w.unwrap() <= g.power_limit_w.unwrap());
                let t = g.temperature_c.unwrap();
                assert!((30..=92).contains(&t));
            }
        }
    }

    #[test]
    fn load_reports_path_on_bad_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.json");
        std::fs::write(&path, "{ not json").unwrap();
        let err = Fixture::load(&path).unwrap_err().to_string();
        assert!(err.contains("bad.json"), "{err}");
    }
}
