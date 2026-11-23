//! Turns backend readings into [`Snapshot`]s. This is the only code that calls
//! [`Backend::sample`]; sinks consume snapshots and never touch the backend.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::backend::Backend;
use crate::model::{DeviceInfo, Snapshot};
use crate::{Error, Result};

/// How many snapshots a slow subscriber may fall behind before it skips ahead.
const CHANNEL_CAPACITY: usize = 16;

/// Which GPUs to keep. `None` keeps all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuFilter(Option<Vec<u32>>);

impl GpuFilter {
    pub fn all() -> Self {
        Self(None)
    }

    pub fn only(indices: Vec<u32>) -> Self {
        Self(Some(indices))
    }

    pub fn keeps(&self, index: u32) -> bool {
        self.0.as_ref().is_none_or(|v| v.contains(&index))
    }

    /// Fail with a usage error if the filter names a GPU that doesn't exist.
    pub fn validate(&self, devices: &[DeviceInfo]) -> Result<()> {
        let Some(wanted) = &self.0 else { return Ok(()) };
        let missing: Vec<String> = wanted
            .iter()
            .filter(|i| !devices.iter().any(|d| d.index == **i))
            .map(u32::to_string)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let available: Vec<String> = devices.iter().map(|d| d.index.to_string()).collect();
        Err(Error::Usage(format!(
            "no GPU with index {} (available: {})",
            missing.join(", "),
            if available.is_empty() {
                "none".to_owned()
            } else {
                available.join(", ")
            }
        )))
    }
}

/// Take one reading of every (kept) device.
pub fn snapshot_once(backend: &dyn Backend, filter: &GpuFilter) -> Result<Snapshot> {
    let mut gpus = backend.sample()?;
    gpus.retain(|g| filter.keeps(g.index));
    Ok(Snapshot {
        ts: SystemTime::now(),
        gpus,
    })
}

/// Counters shared between the sampler task and its consumers.
#[derive(Debug, Default)]
pub struct SamplerStats {
    errors: AtomicU64,
    last_success_ms: AtomicU64,
}

impl SamplerStats {
    /// Failed sample attempts since start.
    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    /// Wall-clock time of the last successful sample, if any.
    pub fn last_success(&self) -> Option<SystemTime> {
        match self.last_success_ms.load(Ordering::Relaxed) {
            0 => None,
            ms => Some(UNIX_EPOCH + Duration::from_millis(ms)),
        }
    }
}

/// A running sampler task. Dropping the handle stops the task.
pub struct Sampler {
    tx: broadcast::Sender<Arc<Snapshot>>,
    stats: Arc<SamplerStats>,
    task: JoinHandle<()>,
}

impl Sampler {
    /// Start polling `backend` every `interval`. The first sample is taken
    /// immediately. NVML calls run on the blocking pool, never on async workers.
    pub fn spawn(backend: Arc<dyn Backend>, interval: Duration, filter: GpuFilter) -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let stats = Arc::new(SamplerStats::default());
        let task = tokio::spawn(run(backend, interval, filter, tx.clone(), stats.clone()));
        Self { tx, stats, task }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Snapshot>> {
        self.tx.subscribe()
    }

    pub fn stats(&self) -> Arc<SamplerStats> {
        self.stats.clone()
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    backend: Arc<dyn Backend>,
    interval: Duration,
    filter: GpuFilter,
    tx: broadcast::Sender<Arc<Snapshot>>,
    stats: Arc<SamplerStats>,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let filter = Arc::new(filter);
    loop {
        ticker.tick().await;
        let (b, f) = (backend.clone(), filter.clone());
        let result = tokio::task::spawn_blocking(move || snapshot_once(b.as_ref(), &f)).await;
        match result {
            Ok(Ok(snap)) => {
                let ms = snap
                    .ts
                    .duration_since(UNIX_EPOCH)
                    .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or(0);
                stats.last_success_ms.store(ms, Ordering::Relaxed);
                // No subscribers is fine: sinks may come and go.
                let _ = tx.send(Arc::new(snap));
            }
            Ok(Err(e)) => {
                stats.errors.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(error = %e, "sample failed");
            }
            Err(e) => {
                stats.errors.fetch_add(1, Ordering::Relaxed);
                tracing::error!(error = %e, "sampler task panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::{Fixture, MockBackend};

    #[test]
    fn filter_keeps_selected_gpus() {
        let mock = MockBackend::scripted(Fixture::builtin());
        let snap = snapshot_once(&mock, &GpuFilter::only(vec![1])).unwrap();
        assert_eq!(snap.gpus.len(), 1);
        assert_eq!(snap.gpus[0].index, 1);
    }

    #[test]
    fn validate_rejects_unknown_index() {
        let devices = Fixture::builtin().devices;
        assert!(GpuFilter::only(vec![0, 1]).validate(&devices).is_ok());
        let err = GpuFilter::only(vec![0, 5]).validate(&devices).unwrap_err();
        assert!(matches!(err, Error::Usage(_)));
        assert_eq!(err.to_string(), "no GPU with index 5 (available: 0, 1)");
    }

    struct Failing;

    impl Backend for Failing {
        fn devices(&self) -> Result<Vec<DeviceInfo>> {
            Ok(vec![])
        }
        fn sample(&self) -> Result<Vec<crate::model::GpuSample>> {
            Err(Error::Usage("boom".into()))
        }
    }

    #[tokio::test]
    async fn broadcasts_snapshots_in_order() {
        let fx = Fixture::builtin();
        let frames = fx.frames.clone();
        let sampler = Sampler::spawn(
            Arc::new(MockBackend::scripted(fx)),
            Duration::from_millis(10),
            GpuFilter::all(),
        );
        let mut rx = sampler.subscribe();
        for frame in frames.iter().take(3) {
            let snap = rx.recv().await.unwrap();
            assert_eq!(&snap.gpus, frame);
        }
        assert_eq!(sampler.stats().errors(), 0);
        assert!(sampler.stats().last_success().is_some());
    }

    #[tokio::test]
    async fn errors_are_counted_and_sampling_continues() {
        let sampler = Sampler::spawn(
            Arc::new(Failing),
            Duration::from_millis(5),
            GpuFilter::all(),
        );
        let stats = sampler.stats();
        tokio::time::timeout(Duration::from_secs(5), async {
            while stats.errors() < 3 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(stats.last_success().is_none());
    }
}
