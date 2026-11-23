//! Resolve PIDs to process names through `/proc`.

use std::path::{Path, PathBuf};

/// A view of a procfs mount. Tests point it at a temporary directory.
#[derive(Debug, Clone)]
pub struct ProcFs {
    root: PathBuf,
}

impl Default for ProcFs {
    fn default() -> Self {
        Self::new("/proc")
    }
}

impl ProcFs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Short process name: `comm`, or the basename of `argv[0]` if `comm` is unreadable.
    /// Returns `None` when the PID is not visible (exited, another PID namespace,
    /// or a Windows-side process under WSL2).
    pub fn name(&self, pid: u32) -> Option<String> {
        let dir = self.root.join(pid.to_string());
        read_trimmed(&dir.join("comm")).or_else(|| {
            let raw = std::fs::read(dir.join("cmdline")).ok()?;
            let argv0 = raw.split(|b| *b == 0).next()?;
            let argv0 = String::from_utf8_lossy(argv0);
            let base = argv0.rsplit('/').next()?.trim();
            (!base.is_empty()).then(|| base.to_owned())
        })
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_proc() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::create_dir(p.join("100")).unwrap();
        std::fs::write(p.join("100/comm"), "python\n").unwrap();
        std::fs::create_dir(p.join("200")).unwrap();
        std::fs::write(p.join("200/cmdline"), b"/usr/bin/ollama\0serve\0").unwrap();
        std::fs::create_dir(p.join("300")).unwrap();
        std::fs::write(p.join("300/comm"), "\n").unwrap();
        dir
    }

    #[test]
    fn prefers_comm() {
        let d = fake_proc();
        assert_eq!(ProcFs::new(d.path()).name(100).as_deref(), Some("python"));
    }

    #[test]
    fn falls_back_to_cmdline_basename() {
        let d = fake_proc();
        assert_eq!(ProcFs::new(d.path()).name(200).as_deref(), Some("ollama"));
    }

    #[test]
    fn missing_or_empty_is_none() {
        let d = fake_proc();
        let fs = ProcFs::new(d.path());
        assert_eq!(fs.name(300), None);
        assert_eq!(fs.name(999), None);
    }
}
