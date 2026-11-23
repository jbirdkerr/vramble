//! Turns backend readings into [`Snapshot`]s. This is the only code that calls
//! [`Backend::sample`]; sinks consume snapshots and never touch the backend.

use std::time::SystemTime;

use crate::backend::Backend;
use crate::model::{DeviceInfo, Snapshot};
use crate::{Error, Result};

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
}
