//! SQLite recorder.
//!
//! One transaction per sample tick, WAL mode, and a retention sweep at startup and
//! then hourly. The connection lives on a dedicated writer thread so SQLite I/O
//! never blocks the async runtime.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, params};
use tokio::sync::broadcast;

use crate::model::{DeviceInfo, Snapshot};
use crate::{Error, Result};

pub const SWEEP_EVERY: Duration = Duration::from_secs(3_600);
const SCHEMA_VERSION: i32 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS samples (
  ts INTEGER NOT NULL,      -- unix ms
  gpu INTEGER NOT NULL,
  util REAL, mem_used INTEGER, temp INTEGER, power REAL, sm_clock INTEGER,
  PRIMARY KEY (ts, gpu)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS proc_samples (
  ts INTEGER, gpu INTEGER, pid INTEGER, name TEXT, mem_used INTEGER
);
CREATE INDEX IF NOT EXISTS proc_samples_ts ON proc_samples (ts);
CREATE TABLE IF NOT EXISTS gpus (
  gpu INTEGER PRIMARY KEY,
  uuid TEXT NOT NULL,
  name TEXT NOT NULL,
  mem_total INTEGER NOT NULL
);
";

/// Expand a leading `~/` using `$HOME`.
pub fn expand_tilde(path: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| path.to_owned()),
        Err(_) => path.to_owned(),
    }
}

fn unix_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub struct Recorder {
    conn: Connection,
    path: PathBuf,
}

impl Recorder {
    /// Open (creating if needed) a database for writing.
    pub fn open(path: &Path) -> Result<Self> {
        let db_err = |source| Error::Db {
            path: path.to_owned(),
            source,
        };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| {
                Error::Usage(format!("cannot create directory {}: {e}", dir.display()))
            })?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(db_err)?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(db_err)?;
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(db_err)?;
        if version > SCHEMA_VERSION {
            return Err(Error::Usage(format!(
                "database {} has schema version {version}, newer than this vramble supports ({SCHEMA_VERSION}); upgrade vramble",
                path.display()
            )));
        }
        conn.execute_batch(SCHEMA).map_err(db_err)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(db_err)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Record device names so `query` can label GPUs.
    pub fn upsert_devices(&mut self, devices: &[DeviceInfo]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO gpus (gpu, uuid, name, mem_total) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (gpu) DO UPDATE SET uuid = ?2, name = ?3, mem_total = ?4",
            )?;
            for d in devices {
                stmt.execute(params![d.index, d.uuid, d.name, d.mem_total_bytes as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Insert one snapshot in a single transaction.
    pub fn insert(&mut self, snap: &Snapshot) -> Result<()> {
        let ts = unix_ms(snap.ts);
        let tx = self.conn.transaction()?;
        {
            let mut gpu_stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO samples (ts, gpu, util, mem_used, temp, power, sm_clock)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let mut proc_stmt = tx.prepare_cached(
                "INSERT INTO proc_samples (ts, gpu, pid, name, mem_used) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for g in &snap.gpus {
                gpu_stmt.execute(params![
                    ts,
                    g.index,
                    g.util_gpu_pct.map(f64::from),
                    g.mem_used_bytes as i64,
                    g.temperature_c,
                    g.power_w,
                    g.clock_sm_mhz,
                ])?;
                for p in &g.processes {
                    proc_stmt.execute(params![
                        ts,
                        g.index,
                        p.pid,
                        p.name,
                        p.used_mem_bytes.map(|b| b as i64),
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Delete rows older than `cutoff`. Returns the number of rows removed.
    pub fn sweep(&mut self, cutoff: SystemTime) -> Result<usize> {
        let cutoff = unix_ms(cutoff);
        let tx = self.conn.transaction()?;
        let n = tx.execute("DELETE FROM samples WHERE ts < ?1", [cutoff])?
            + tx.execute("DELETE FROM proc_samples WHERE ts < ?1", [cutoff])?;
        tx.commit()?;
        // Fold the WAL back into the main file so disk use tracks retention.
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(n)
    }
}

/// Open a database read-only for `query`.
pub fn open_read_only(path: &Path) -> Result<Connection> {
    if !path.exists() {
        return Err(Error::Usage(format!(
            "no database at {}; record some data first with `vramble record`",
            path.display()
        )));
    }
    let conn =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|source| {
            Error::Db {
                path: path.to_owned(),
                source,
            }
        })?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

/// Writer thread: consumes snapshots until the channel closes, sweeping old rows
/// at startup and every [`SWEEP_EVERY`].
pub fn spawn_writer(
    mut rec: Recorder,
    retention: Duration,
) -> std::io::Result<(mpsc::Sender<Arc<Snapshot>>, std::thread::JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel::<Arc<Snapshot>>();
    let handle = std::thread::Builder::new()
        .name("vramble-recorder".into())
        .spawn(move || {
            let sweep = |rec: &mut Recorder| {
                let cutoff = SystemTime::now()
                    .checked_sub(retention)
                    .unwrap_or(UNIX_EPOCH);
                match rec.sweep(cutoff) {
                    Ok(n) => tracing::info!(deleted = n, "retention sweep"),
                    Err(e) => tracing::error!(error = %e, "retention sweep failed"),
                }
            };
            sweep(&mut rec);
            let mut last_sweep = Instant::now();
            for snap in rx {
                if let Err(e) = rec.insert(&snap) {
                    tracing::error!(error = %e, db = %rec.path().display(), "failed to record sample");
                }
                if last_sweep.elapsed() >= SWEEP_EVERY {
                    sweep(&mut rec);
                    last_sweep = Instant::now();
                }
            }
            tracing::info!("recorder stopped");
        })?;
    Ok((tx, handle))
}

/// Forward broadcast snapshots to the writer thread until the broadcast closes
/// or the writer goes away.
pub async fn forward(mut rx: broadcast::Receiver<Arc<Snapshot>>, tx: mpsc::Sender<Arc<Snapshot>>) {
    loop {
        match rx.recv().await {
            Ok(s) => {
                if tx.send(s).is_err() {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(skipped = n, "recorder fell behind; samples dropped");
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::Fixture;

    fn snap_at(secs: u64, frame: usize) -> Snapshot {
        Snapshot {
            ts: UNIX_EPOCH + Duration::from_secs(secs),
            gpus: Fixture::builtin().frames[frame].clone(),
        }
    }

    fn count(rec: &Recorder, table: &str) -> i64 {
        rec.conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn creates_schema_in_wal_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/dir/v.db");
        let rec = Recorder::open(&path).unwrap();
        let mode: String = rec
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        assert!(path.exists());
        // Re-opening an existing database is fine.
        drop(rec);
        Recorder::open(&path).unwrap();
    }

    #[test]
    fn inserts_gpu_and_process_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = Recorder::open(&dir.path().join("v.db")).unwrap();
        rec.upsert_devices(&Fixture::builtin().devices).unwrap();
        rec.insert(&snap_at(1_000, 0)).unwrap();
        rec.insert(&snap_at(1_005, 3)).unwrap();
        assert_eq!(count(&rec, "samples"), 4);
        assert_eq!(count(&rec, "proc_samples"), 3 + 1);
        assert_eq!(count(&rec, "gpus"), 2);
        let (util, temp): (f64, i64) = rec
            .conn
            .query_row(
                "SELECT util, temp FROM samples WHERE ts = 1000000 AND gpu = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((util, temp), (97.0, 81));
    }

    #[test]
    fn null_for_unsupported_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = Recorder::open(&dir.path().join("v.db")).unwrap();
        let mut s = snap_at(1_000, 0);
        s.gpus[0].temperature_c = None;
        s.gpus[0].processes[0].used_mem_bytes = None;
        rec.insert(&s).unwrap();
        let temp: Option<i64> = rec
            .conn
            .query_row("SELECT temp FROM samples WHERE gpu = 0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(temp, None);
    }

    #[test]
    fn sweep_deletes_only_old_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = Recorder::open(&dir.path().join("v.db")).unwrap();
        for i in 0..10 {
            rec.insert(&snap_at(1_000 + i * 60, 0)).unwrap();
        }
        // Ticks at 1000..=1540 every 60 s. Cutoff 1240 removes 1000..=1180 (4 ticks).
        let removed = rec.sweep(UNIX_EPOCH + Duration::from_secs(1_240)).unwrap();
        assert_eq!(removed, 4 * 2 + 4 * 3);
        assert_eq!(count(&rec, "samples"), 6 * 2);
        assert_eq!(count(&rec, "proc_samples"), 6 * 3);
    }

    #[test]
    fn rejects_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.db");
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        let err = Recorder::open(&path).err().unwrap();
        assert!(err.to_string().contains("schema version 99"), "{err}");
    }

    #[test]
    fn read_only_open_of_missing_db_is_usage_error() {
        let err = open_read_only(Path::new("/nonexistent/v.db")).unwrap_err();
        assert!(matches!(err, Error::Usage(_)));
        assert!(err.to_string().contains("vramble record"));
    }

    #[test]
    fn tilde_expands_to_home() {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let got = expand_tilde(Path::new("~/.local/share/vramble/v.db"));
        if let Some(h) = home {
            assert_eq!(got, h.join(".local/share/vramble/v.db"));
        }
        assert_eq!(
            expand_tilde(Path::new("/abs/v.db")),
            PathBuf::from("/abs/v.db")
        );
    }

    /// Spec target: 24 h at a 5 s interval stays under ~50 MB. Two GPUs with three
    /// processes is denser than a typical single-GPU desktop.
    #[test]
    fn day_at_5s_stays_under_50mb() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.db");
        let mut rec = Recorder::open(&path).unwrap();
        rec.conn.pragma_update(None, "synchronous", "OFF").unwrap(); // test speed only
        let ticks = 24 * 3_600 / 5;
        for i in 0..ticks {
            rec.insert(&snap_at(1_700_000_000 + i * 5, (i % 3) as usize))
                .unwrap();
        }
        rec.sweep(UNIX_EPOCH).unwrap(); // checkpoint the WAL
        drop(rec);
        let size = std::fs::metadata(&path).unwrap().len();
        eprintln!("24h database: {:.1} MB", size as f64 / 1e6);
        assert!(size < 50_000_000, "{size} bytes");
    }
}
