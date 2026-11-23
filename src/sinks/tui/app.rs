//! TUI state and input handling. No terminal I/O here, so it is unit-testable.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::config::Thresholds;
use crate::logging::LogBuffer;
use crate::model::{DeviceInfo, GpuSample, ProcSample, Snapshot};

/// Samples kept per GPU for sparklines.
pub const HISTORY_LEN: usize = 60;

#[derive(Debug, Clone, Default)]
pub struct History {
    pub util: VecDeque<f64>,
    pub vram: VecDeque<f64>,
    pub temp: VecDeque<f64>,
    pub power: VecDeque<f64>,
}

impl History {
    fn push(&mut self, g: &GpuSample) {
        let push = |q: &mut VecDeque<f64>, v: Option<f64>| {
            if let Some(v) = v {
                if q.len() == HISTORY_LEN {
                    q.pop_front();
                }
                q.push_back(v);
            }
        };
        push(&mut self.util, g.util_gpu_pct.map(f64::from));
        push(&mut self.vram, Some(g.mem_used_ratio() * 100.0));
        push(&mut self.temp, g.temperature_c.map(f64::from));
        push(&mut self.power, g.power_w);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Mem,
    Pid,
    Gpu,
}

impl SortKey {
    fn next(self) -> Self {
        match self {
            SortKey::Mem => SortKey::Pid,
            SortKey::Pid => SortKey::Gpu,
            SortKey::Gpu => SortKey::Mem,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Mem => "mem",
            SortKey::Pid => "pid",
            SortKey::Gpu => "gpu",
        }
    }
}

/// Which GPUs are shown: all of them, or one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuView {
    #[default]
    All,
    One(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Redraw,
    Quit,
}

/// One row of the process table.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcRow<'a> {
    pub gpu: u32,
    pub proc: &'a ProcSample,
}

pub struct App {
    pub devices: Vec<DeviceInfo>,
    pub host: String,
    pub interval: Duration,
    pub thresholds: Thresholds,
    pub color: bool,
    pub tz: jiff::tz::TimeZone,
    pub log: Option<LogBuffer>,

    pub snapshot: Option<Arc<Snapshot>>,
    pub history: BTreeMap<u32, History>,
    pub paused: bool,
    pub sort: SortKey,
    pub view: GpuView,
    /// Selected process, tracked by PID so it survives re-sorting and refreshes.
    pub selected_pid: Option<u32>,
    pub show_help: bool,
    /// First GPU panel shown when they don't all fit.
    pub gpu_scroll: usize,
    /// Alerts currently firing, shown in the footer.
    pub alerts: Vec<crate::sinks::alerts::Firing>,
}

impl App {
    pub fn new(devices: Vec<DeviceInfo>, interval: Duration) -> Self {
        Self {
            devices,
            host: String::new(),
            interval,
            thresholds: Thresholds::default(),
            color: true,
            tz: jiff::tz::TimeZone::UTC,
            log: None,
            snapshot: None,
            history: BTreeMap::new(),
            paused: false,
            sort: SortKey::default(),
            view: GpuView::default(),
            selected_pid: None,
            show_help: false,
            gpu_scroll: 0,
            alerts: Vec::new(),
        }
    }

    pub fn on_snapshot(&mut self, snap: Arc<Snapshot>) -> Action {
        if self.paused {
            return Action::None;
        }
        for g in &snap.gpus {
            self.history.entry(g.index).or_default().push(g);
        }
        self.snapshot = Some(snap);
        // Keep a selection only while its process is still visible.
        if let Some(pid) = self.selected_pid
            && !self.processes().iter().any(|r| r.proc.pid == pid)
        {
            self.selected_pid = None;
        }
        Action::Redraw
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        if self.show_help {
            // Any key closes help; `q` still quits.
            self.show_help = false;
            return if key.code == KeyCode::Char('q') {
                Action::Quit
            } else {
                Action::Redraw
            };
        }
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Esc => self.selected_pid = None,
            KeyCode::Char('s') => self.sort = self.sort.next(),
            KeyCode::Char('p') => self.paused = !self.paused,
            KeyCode::Char('g') => self.cycle_view(),
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::PageDown => {
                let last = self.visible_gpus().len().saturating_sub(1);
                self.gpu_scroll = (self.gpu_scroll + 1).min(last);
            }
            KeyCode::PageUp => self.gpu_scroll = self.gpu_scroll.saturating_sub(1),
            _ => return Action::None,
        }
        Action::Redraw
    }

    fn cycle_view(&mut self) {
        let indices: Vec<u32> = self.devices.iter().map(|d| d.index).collect();
        self.view = match self.view {
            GpuView::All => indices.first().map_or(GpuView::All, |i| GpuView::One(*i)),
            GpuView::One(cur) => indices
                .iter()
                .position(|i| *i == cur)
                .and_then(|p| indices.get(p + 1))
                .map_or(GpuView::All, |i| GpuView::One(*i)),
        };
        self.gpu_scroll = 0;
        self.selected_pid = None;
    }

    fn move_selection(&mut self, delta: isize) {
        let rows = self.processes();
        if rows.is_empty() {
            self.selected_pid = None;
            return;
        }
        let current = self
            .selected_pid
            .and_then(|pid| rows.iter().position(|r| r.proc.pid == pid));
        let next = match current {
            None if delta >= 0 => 0,
            None => rows.len() - 1,
            Some(i) => i.saturating_add_signed(delta).min(rows.len() - 1),
        };
        self.selected_pid = Some(rows[next].proc.pid);
    }

    pub fn shows(&self, index: u32) -> bool {
        match self.view {
            GpuView::All => true,
            GpuView::One(i) => i == index,
        }
    }

    pub fn visible_gpus(&self) -> Vec<&GpuSample> {
        self.snapshot
            .as_deref()
            .map(|s| s.gpus.iter().filter(|g| self.shows(g.index)).collect())
            .unwrap_or_default()
    }

    /// Processes on visible GPUs, in the current sort order.
    pub fn processes(&self) -> Vec<ProcRow<'_>> {
        let mut rows: Vec<ProcRow<'_>> = self
            .visible_gpus()
            .into_iter()
            .flat_map(|g| {
                g.processes.iter().map(move |p| ProcRow {
                    gpu: g.index,
                    proc: p,
                })
            })
            .collect();
        match self.sort {
            SortKey::Mem => rows.sort_by(|a, b| {
                b.proc
                    .used_mem_bytes
                    .cmp(&a.proc.used_mem_bytes)
                    .then(a.proc.pid.cmp(&b.proc.pid))
            }),
            SortKey::Pid => rows.sort_by_key(|r| (r.proc.pid, r.gpu)),
            SortKey::Gpu => rows.sort_by(|a, b| {
                a.gpu
                    .cmp(&b.gpu)
                    .then(b.proc.used_mem_bytes.cmp(&a.proc.used_mem_bytes))
                    .then(a.proc.pid.cmp(&b.proc.pid))
            }),
        }
        rows
    }

    pub fn device(&self, index: u32) -> Option<&DeviceInfo> {
        self.devices.iter().find(|d| d.index == index)
    }

    /// Most recent buffered log line, shown in the footer.
    pub fn status(&self) -> Option<String> {
        self.log.as_ref().and_then(LogBuffer::last)
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use ratatui::crossterm::event::KeyEventState;

    use super::*;
    use crate::backend::mock::Fixture;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn app_with_frame(frame: usize) -> App {
        let fx = Fixture::builtin();
        let mut app = App::new(fx.devices.clone(), Duration::from_secs(1));
        app.on_snapshot(Arc::new(Snapshot {
            ts: UNIX_EPOCH,
            gpus: fx.frames[frame].clone(),
        }));
        app
    }

    fn pids(app: &App) -> Vec<u32> {
        app.processes().iter().map(|r| r.proc.pid).collect()
    }

    #[test]
    fn quit_keys() {
        let mut app = app_with_frame(0);
        assert_eq!(app.on_key(key(KeyCode::Char('q'))), Action::Quit);
        let ctrl_c = KeyEvent {
            modifiers: KeyModifiers::CONTROL,
            ..key(KeyCode::Char('c'))
        };
        assert_eq!(app.on_key(ctrl_c), Action::Quit);
        let release = KeyEvent {
            kind: KeyEventKind::Release,
            ..key(KeyCode::Char('q'))
        };
        assert_eq!(app.on_key(release), Action::None);
    }

    #[test]
    fn sort_cycles_mem_pid_gpu() {
        let mut app = app_with_frame(0);
        assert_eq!(pids(&app), vec![41233, 52110, 3021], "mem desc");
        app.on_key(key(KeyCode::Char('s')));
        assert_eq!(pids(&app), vec![3021, 41233, 52110], "pid asc");
        app.on_key(key(KeyCode::Char('s')));
        assert_eq!(pids(&app), vec![41233, 3021, 52110], "gpu, then mem");
        app.on_key(key(KeyCode::Char('s')));
        assert_eq!(app.sort, SortKey::Mem);
    }

    #[test]
    fn selection_moves_and_clamps() {
        let mut app = app_with_frame(0);
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected_pid, Some(41233));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected_pid, Some(3021), "clamped at bottom");
        app.on_key(key(KeyCode::Up));
        assert_eq!(app.selected_pid, Some(52110));
    }

    #[test]
    fn selection_cleared_when_process_exits() {
        let fx = Fixture::builtin();
        let mut app = app_with_frame(1);
        app.selected_pid = Some(41233);
        app.on_snapshot(Arc::new(Snapshot {
            ts: UNIX_EPOCH,
            gpus: fx.frames[2].clone(), // vllm (41233) has exited
        }));
        assert_eq!(app.selected_pid, None);
    }

    #[test]
    fn gpu_filter_cycles_all_then_each() {
        let mut app = app_with_frame(0);
        app.on_key(key(KeyCode::Char('g')));
        assert_eq!(app.view, GpuView::One(0));
        assert_eq!(pids(&app), vec![41233, 3021]);
        app.on_key(key(KeyCode::Char('g')));
        assert_eq!(app.view, GpuView::One(1));
        assert_eq!(app.visible_gpus().len(), 1);
        app.on_key(key(KeyCode::Char('g')));
        assert_eq!(app.view, GpuView::All);
    }

    #[test]
    fn pause_freezes_display_and_history() {
        let fx = Fixture::builtin();
        let mut app = app_with_frame(0);
        app.on_key(key(KeyCode::Char('p')));
        let action = app.on_snapshot(Arc::new(Snapshot {
            ts: UNIX_EPOCH,
            gpus: fx.frames[3].clone(),
        }));
        assert_eq!(action, Action::None);
        assert_eq!(app.snapshot.as_ref().unwrap().gpus, fx.frames[0]);
        assert_eq!(app.history[&0].util.len(), 1);
        app.on_key(key(KeyCode::Char('p')));
        assert!(!app.paused);
    }

    #[test]
    fn history_is_capped() {
        let fx = Fixture::builtin();
        let mut app = App::new(fx.devices.clone(), Duration::from_secs(1));
        for i in 0..HISTORY_LEN + 10 {
            app.on_snapshot(Arc::new(Snapshot {
                ts: UNIX_EPOCH,
                gpus: fx.frames[i % fx.frames.len()].clone(),
            }));
        }
        let h = &app.history[&1];
        assert_eq!(h.util.len(), HISTORY_LEN);
        assert_eq!(h.power.len(), HISTORY_LEN);
        assert!(app.history[&0].util.len() == HISTORY_LEN);
    }

    #[test]
    fn help_toggles_and_swallows_next_key() {
        let mut app = app_with_frame(0);
        app.on_key(key(KeyCode::Char('?')));
        assert!(app.show_help);
        app.on_key(key(KeyCode::Char('s')));
        assert!(!app.show_help);
        assert_eq!(
            app.sort,
            SortKey::Mem,
            "key that closed help is not applied"
        );
    }
}
