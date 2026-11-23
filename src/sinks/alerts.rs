//! Threshold alerts with hysteresis.
//!
//! Each `(rule, gpu)` pair moves through three states:
//!
//! ```text
//!   OK ──cond true──▶ Pending ──true for `for`──▶ Firing ──false for `for`──▶ OK
//!          ▲             │                          │
//!          └──cond false─┘                          └─ true again: stays Firing
//! ```
//!
//! Actions run on the transition to Firing and on the transition back to OK, never on
//! every tick. The engine takes the current time as an argument, so tests drive it
//! with a fake clock.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::model::{DeviceInfo, GpuSample, Snapshot};
use crate::{Error, Result};

// ---------------------------------------------------------------------------
// Configuration

/// One `[[alerts]]` table as written in the config file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleConfig {
    pub name: Option<String>,
    pub metric: String,
    pub op: String,
    pub threshold: f64,
    #[serde(rename = "for", default, with = "crate::config::duration_str")]
    pub for_: Duration,
    pub gpu: Option<GpuSelector>,
    #[serde(default)]
    pub action: ActionConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum GpuSelector {
    One(u32),
    Many(Vec<u32>),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ActionConfig {
    /// `action = "log"`
    Named(String),
    /// `action = { command = "notify-send ..." }`
    Command { command: String },
    /// `action = { webhook = "https://...", format = "json" | "text" }`
    Webhook {
        webhook: String,
        #[serde(default)]
        format: WebhookFormat,
    },
}

impl Default for ActionConfig {
    fn default() -> Self {
        ActionConfig::Named("log".into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebhookFormat {
    /// JSON object with all alert fields (default).
    #[default]
    Json,
    /// Just the human-readable message as `text/plain` (ntfy, Gotify, ...).
    Text,
}

/// A validated rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub name: String,
    pub metric: Metric,
    pub op: Op,
    pub threshold: f64,
    pub for_: Duration,
    pub gpus: Option<Vec<u32>>,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Log,
    Command(String),
    Webhook { url: String, format: WebhookFormat },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Op {
    #[serde(rename = ">")]
    Gt,
    #[serde(rename = "<")]
    Lt,
}

impl Op {
    fn holds(self, value: f64, threshold: f64) -> bool {
        match self {
            Op::Gt => value > threshold,
            Op::Lt => value < threshold,
        }
    }
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Op::Gt => ">",
            Op::Lt => "<",
        })
    }
}

/// Metrics a rule can watch. Names match `GpuSample` fields where one exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    UtilGpuPct,
    UtilMemPct,
    MemUsedBytes,
    MemUsedPct,
    TemperatureC,
    PowerW,
    FanPct,
    ClockSmMhz,
    ClockMemMhz,
    EccCorrected,
    EccUncorrected,
    Throttled,
}

impl Metric {
    pub const ALL: [Metric; 12] = [
        Metric::UtilGpuPct,
        Metric::UtilMemPct,
        Metric::MemUsedBytes,
        Metric::MemUsedPct,
        Metric::TemperatureC,
        Metric::PowerW,
        Metric::FanPct,
        Metric::ClockSmMhz,
        Metric::ClockMemMhz,
        Metric::EccCorrected,
        Metric::EccUncorrected,
        Metric::Throttled,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Metric::UtilGpuPct => "util_gpu_pct",
            Metric::UtilMemPct => "util_mem_pct",
            Metric::MemUsedBytes => "mem_used_bytes",
            Metric::MemUsedPct => "mem_used_pct",
            Metric::TemperatureC => "temperature_c",
            Metric::PowerW => "power_w",
            Metric::FanPct => "fan_pct",
            Metric::ClockSmMhz => "clock_sm_mhz",
            Metric::ClockMemMhz => "clock_mem_mhz",
            Metric::EccCorrected => "ecc_corrected",
            Metric::EccUncorrected => "ecc_uncorrected",
            Metric::Throttled => "throttled",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == s)
    }

    /// Current value, or `None` when the GPU doesn't report it.
    pub fn value(self, g: &GpuSample) -> Option<f64> {
        match self {
            Metric::UtilGpuPct => g.util_gpu_pct.map(f64::from),
            Metric::UtilMemPct => g.util_mem_pct.map(f64::from),
            Metric::MemUsedBytes => Some(g.mem_used_bytes as f64),
            Metric::MemUsedPct => Some(g.mem_used_ratio() * 100.0),
            Metric::TemperatureC => g.temperature_c.map(f64::from),
            Metric::PowerW => g.power_w,
            Metric::FanPct => g.fan_pct.map(f64::from),
            Metric::ClockSmMhz => g.clock_sm_mhz.map(f64::from),
            Metric::ClockMemMhz => g.clock_mem_mhz.map(f64::from),
            Metric::EccCorrected => g.ecc_errors.map(|e| e.corrected as f64),
            Metric::EccUncorrected => g.ecc_errors.map(|e| e.uncorrected as f64),
            // 1 when throttled for any reason other than being idle.
            Metric::Throttled => Some(f64::from(u8::from(
                g.throttle_reasons.iter().any(|r| r != "gpu_idle"),
            ))),
        }
    }
}

impl RuleConfig {
    /// Validate one rule. `n` is its 1-based position, for error messages.
    pub fn validate(&self, n: usize) -> Result<Rule> {
        let label = match &self.name {
            Some(name) => format!("alert #{n} ({name})"),
            None => format!("alert #{n}"),
        };
        let err = |msg: String| Error::Usage(format!("{label}: {msg}"));

        let metric = Metric::from_name(&self.metric).ok_or_else(|| {
            let valid: Vec<&str> = Metric::ALL.iter().map(|m| m.name()).collect();
            err(format!(
                "unknown metric {:?} (valid: {})",
                self.metric,
                valid.join(", ")
            ))
        })?;
        let op = match self.op.as_str() {
            ">" => Op::Gt,
            "<" => Op::Lt,
            other => return Err(err(format!("op must be \">\" or \"<\", got {other:?}"))),
        };
        if !self.threshold.is_finite() {
            return Err(err("threshold must be a finite number".into()));
        }
        let action = match &self.action {
            ActionConfig::Named(n) if n == "log" => Action::Log,
            ActionConfig::Named(other) => {
                return Err(err(format!(
                    "unknown action {other:?}; use \"log\", {{ command = \"...\" }} or {{ webhook = \"https://...\" }}"
                )));
            }
            ActionConfig::Command { command } if command.trim().is_empty() => {
                return Err(err("command is empty".into()));
            }
            ActionConfig::Command { command } => Action::Command(command.clone()),
            ActionConfig::Webhook { webhook, format } => {
                if !(webhook.starts_with("http://") || webhook.starts_with("https://")) {
                    return Err(err(format!(
                        "webhook must be an http(s) URL, got {webhook:?}"
                    )));
                }
                Action::Webhook {
                    url: webhook.clone(),
                    format: *format,
                }
            }
        };
        let gpus = self.gpu.as_ref().map(|g| match g {
            GpuSelector::One(i) => vec![*i],
            GpuSelector::Many(v) => v.clone(),
        });
        Ok(Rule {
            name: self.name.clone().unwrap_or_else(|| {
                format!(
                    "{} {} {}",
                    metric.name(),
                    self.op,
                    fmt_value(self.threshold)
                )
            }),
            metric,
            op,
            threshold: self.threshold,
            for_: self.for_,
            gpus,
            action,
        })
    }
}

/// Validate all rules from the config file.
pub fn parse_rules(configs: &[RuleConfig]) -> Result<Vec<Rule>> {
    configs
        .iter()
        .enumerate()
        .map(|(i, c)| c.validate(i + 1))
        .collect()
}

// ---------------------------------------------------------------------------
// State machine

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ok,
    /// Condition true since `since`, but not yet for long enough.
    Pending {
        since: Instant,
    },
    /// Firing. `clear_since` is when the condition last became false, if it is now.
    Firing {
        fired_at: SystemTime,
        clear_since: Option<Instant>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    Firing,
    Resolved,
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EventKind::Firing => "firing",
            EventKind::Resolved => "resolved",
        })
    }
}

/// A state transition that should trigger the rule's action.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub rule: usize,
    pub kind: EventKind,
    pub gpu: u32,
    pub uuid: String,
    pub value: f64,
    pub at: SystemTime,
}

/// A currently firing alert, for display (e.g. the TUI status bar).
#[derive(Debug, Clone, PartialEq)]
pub struct Firing {
    pub rule: String,
    pub gpu: u32,
    pub metric: &'static str,
    pub value: f64,
    pub since: SystemTime,
}

pub struct Engine {
    rules: Vec<Rule>,
    states: HashMap<(usize, u32), State>,
    last_values: HashMap<(usize, u32), f64>,
}

impl Engine {
    pub fn new(rules: Vec<Rule>) -> Self {
        Self {
            rules,
            states: HashMap::new(),
            last_values: HashMap::new(),
        }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Evaluate every rule against a snapshot taken at `now`. Returns transitions.
    pub fn evaluate(&mut self, snap: &Snapshot, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        for (ri, rule) in self.rules.iter().enumerate() {
            for g in &snap.gpus {
                if rule.gpus.as_ref().is_some_and(|v| !v.contains(&g.index)) {
                    continue;
                }
                // An unreported value leaves the state unchanged rather than
                // counting as "condition false".
                let Some(value) = rule.metric.value(g) else {
                    continue;
                };
                let key = (ri, g.index);
                self.last_values.insert(key, value);
                let cond = rule.op.holds(value, rule.threshold);
                let state = self.states.entry(key).or_insert(State::Ok);
                let mut emit = |kind| {
                    events.push(Event {
                        rule: ri,
                        kind,
                        gpu: g.index,
                        uuid: g.uuid.clone(),
                        value,
                        at: snap.ts,
                    });
                };
                *state = match (*state, cond) {
                    (State::Ok, false) => State::Ok,
                    (State::Ok, true) if rule.for_.is_zero() => {
                        emit(EventKind::Firing);
                        State::Firing {
                            fired_at: snap.ts,
                            clear_since: None,
                        }
                    }
                    (State::Ok, true) => State::Pending { since: now },
                    (State::Pending { .. }, false) => State::Ok,
                    (State::Pending { since }, true) => {
                        if now.saturating_duration_since(since) >= rule.for_ {
                            emit(EventKind::Firing);
                            State::Firing {
                                fired_at: snap.ts,
                                clear_since: None,
                            }
                        } else {
                            State::Pending { since }
                        }
                    }
                    (State::Firing { fired_at, .. }, true) => State::Firing {
                        fired_at,
                        clear_since: None,
                    },
                    (
                        State::Firing {
                            fired_at,
                            clear_since,
                        },
                        false,
                    ) => {
                        let since = clear_since.unwrap_or(now);
                        if now.saturating_duration_since(since) >= rule.for_ {
                            emit(EventKind::Resolved);
                            State::Ok
                        } else {
                            State::Firing {
                                fired_at,
                                clear_since: Some(since),
                            }
                        }
                    }
                };
            }
        }
        events
    }

    /// Alerts currently in the Firing state, sorted by rule then GPU.
    pub fn firing(&self) -> Vec<Firing> {
        let mut out: Vec<Firing> = self
            .states
            .iter()
            .filter_map(|(&(ri, gpu), state)| match state {
                State::Firing { fired_at, .. } => Some(Firing {
                    rule: self.rules[ri].name.clone(),
                    gpu,
                    metric: self.rules[ri].metric.name(),
                    value: self
                        .last_values
                        .get(&(ri, gpu))
                        .copied()
                        .unwrap_or(f64::NAN),
                    since: *fired_at,
                }),
                _ => None,
            })
            .collect();
        out.sort_by(|a, b| a.rule.cmp(&b.rule).then(a.gpu.cmp(&b.gpu)));
        out
    }
}

// ---------------------------------------------------------------------------
// Actions

/// Everything an action needs to describe one event.
#[derive(Debug, Clone, Serialize)]
pub struct Notification {
    pub rule: String,
    pub state: EventKind,
    pub gpu: u32,
    pub uuid: String,
    pub gpu_name: String,
    pub metric: &'static str,
    pub op: Op,
    pub threshold: f64,
    pub value: f64,
    #[serde(rename = "for")]
    pub for_: String,
    pub timestamp: u64,
    pub message: String,
}

impl Notification {
    pub fn new(rule: &Rule, ev: &Event, devices: &[DeviceInfo]) -> Self {
        let gpu_name = devices
            .iter()
            .find(|d| d.index == ev.gpu)
            .map_or_else(String::new, |d| d.name.clone());
        let message = format!(
            "[{}] {}: GPU {} {} = {} ({} {}{})",
            ev.kind.to_string().to_uppercase(),
            rule.name,
            ev.gpu,
            rule.metric.name(),
            fmt_value(ev.value),
            rule.op,
            fmt_value(rule.threshold),
            if rule.for_.is_zero() {
                String::new()
            } else {
                format!(" for {}", crate::duration::format(rule.for_))
            }
        );
        Self {
            rule: rule.name.clone(),
            state: ev.kind,
            gpu: ev.gpu,
            uuid: ev.uuid.clone(),
            gpu_name,
            metric: rule.metric.name(),
            op: rule.op,
            threshold: rule.threshold,
            value: ev.value,
            for_: crate::duration::format(rule.for_),
            timestamp: ev.at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            message,
        }
    }

    /// Fill `{gpu}`, `{metric}`, `{value}`, `{rule}`, `{threshold}`, `{state}`,
    /// `{name}` and `{uuid}` in a command template.
    pub fn render(&self, template: &str) -> String {
        [
            ("{gpu}", self.gpu.to_string()),
            ("{metric}", self.metric.to_owned()),
            ("{value}", fmt_value(self.value)),
            ("{rule}", self.rule.clone()),
            ("{threshold}", fmt_value(self.threshold)),
            ("{state}", self.state.to_string()),
            ("{name}", self.gpu_name.clone()),
            ("{uuid}", self.uuid.clone()),
        ]
        .iter()
        .fold(template.to_owned(), |s, (k, v)| s.replace(k, v))
    }
}

/// Run an action without blocking the caller. Command and webhook actions run on
/// their own short-lived thread; failures are logged, never propagated.
pub fn dispatch(action: &Action, n: Notification) {
    match action {
        // Both transitions log at warn so they show at the default log level.
        Action::Log => tracing::warn!("{}", n.message),
        Action::Command(template) => {
            let cmd = n.render(template);
            spawn_named("vramble-alert-cmd", move || run_command(&cmd, &n));
        }
        Action::Webhook { url, format } => {
            let (url, format) = (url.clone(), *format);
            spawn_named("vramble-alert-hook", move || post_webhook(&url, format, &n));
        }
    }
}

fn spawn_named(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        tracing::error!(error = %e, "could not start alert action thread");
    }
}

fn run_command(cmd: &str, n: &Notification) {
    let result = std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .env("VRAMBLE_ALERT_RULE", &n.rule)
        .env("VRAMBLE_ALERT_STATE", n.state.to_string())
        .env("VRAMBLE_ALERT_GPU", n.gpu.to_string())
        .env("VRAMBLE_ALERT_METRIC", n.metric)
        .env("VRAMBLE_ALERT_VALUE", fmt_value(n.value))
        .env("VRAMBLE_ALERT_MESSAGE", &n.message)
        .stdin(std::process::Stdio::null())
        .status();
    match result {
        Ok(s) if s.success() => tracing::debug!(rule = %n.rule, "alert command ok"),
        Ok(s) => tracing::warn!(rule = %n.rule, status = %s, command = cmd, "alert command failed"),
        Err(e) => tracing::warn!(rule = %n.rule, error = %e, "could not run alert command"),
    }
}

fn post_webhook(url: &str, format: WebhookFormat, n: &Notification) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent(concat!("vramble/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let result = match format {
        WebhookFormat::Json => match serde_json::to_string(n) {
            Ok(body) => agent
                .post(url)
                .content_type("application/json")
                .send(body.as_str()),
            Err(e) => {
                tracing::error!(error = %e, "could not encode webhook body");
                return;
            }
        },
        WebhookFormat::Text => agent
            .post(url)
            .header("Title", format!("vramble: {}", n.rule))
            .content_type("text/plain; charset=utf-8")
            .send(n.message.as_str()),
    };
    match result {
        Ok(_) => tracing::debug!(rule = %n.rule, url, "webhook delivered"),
        Err(e) => tracing::warn!(rule = %n.rule, url, error = %e, "webhook failed"),
    }
}

/// Compact number formatting: `86`, `0.95`, `287.4`.
pub fn fmt_value(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

// ---------------------------------------------------------------------------
// Async runner

/// Evaluate rules on every snapshot and dispatch actions. The returned watch
/// channel always holds the currently firing alerts.
pub fn spawn(
    rules: Vec<Rule>,
    devices: Vec<DeviceInfo>,
    mut rx: broadcast::Receiver<Arc<Snapshot>>,
) -> (tokio::task::JoinHandle<()>, watch::Receiver<Vec<Firing>>) {
    let (tx, firing_rx) = watch::channel(Vec::new());
    let task = tokio::spawn(async move {
        let mut engine = Engine::new(rules);
        loop {
            let snap = match rx.recv().await {
                Ok(s) => s,
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(skipped = n, "alert engine fell behind");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };
            for ev in engine.evaluate(&snap, Instant::now()) {
                let rule = &engine.rules()[ev.rule];
                dispatch(&rule.action, Notification::new(rule, &ev, &devices));
            }
            tx.send_replace(engine.firing());
        }
    });
    (task, firing_rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::Fixture;

    fn rule(metric: &str, op: &str, threshold: f64, for_secs: u64) -> Rule {
        RuleConfig {
            name: Some("r".into()),
            metric: metric.into(),
            op: op.into(),
            threshold,
            for_: Duration::from_secs(for_secs),
            gpu: Some(GpuSelector::One(0)),
            action: ActionConfig::default(),
        }
        .validate(1)
        .unwrap()
    }

    /// GPU 0 at the given temperature.
    fn snap_temp(t: u32) -> Snapshot {
        let mut gpus = Fixture::builtin().frames[0].clone();
        gpus[0].temperature_c = Some(t);
        Snapshot {
            ts: UNIX_EPOCH + Duration::from_secs(1_000),
            gpus,
        }
    }

    /// Feed `temps` one second apart; return (second, kind) for each event.
    fn run(engine: &mut Engine, temps: &[u32]) -> Vec<(usize, EventKind)> {
        let t0 = Instant::now();
        temps
            .iter()
            .enumerate()
            .flat_map(|(i, &t)| {
                engine
                    .evaluate(&snap_temp(t), t0 + Duration::from_secs(i as u64))
                    .into_iter()
                    .map(move |e| (i, e.kind))
            })
            .collect()
    }

    #[test]
    fn fires_after_for_and_clears_after_for() {
        let mut e = Engine::new(vec![rule("temperature_c", ">", 80.0, 3)]);
        //           s:  0   1   2   3   4   5   6   7   8   9
        let temps = [70, 85, 85, 85, 85, 70, 70, 70, 70, 70];
        // Pending from s=1; fires at s=4 (3s elapsed). False from s=5; resolves at s=8.
        assert_eq!(
            run(&mut e, &temps),
            vec![(4, EventKind::Firing), (8, EventKind::Resolved)]
        );
    }

    #[test]
    fn brief_spike_never_fires() {
        let mut e = Engine::new(vec![rule("temperature_c", ">", 80.0, 3)]);
        assert_eq!(run(&mut e, &[85, 85, 70, 85, 85, 70]), vec![]);
    }

    #[test]
    fn brief_dip_while_firing_does_not_resolve() {
        let mut e = Engine::new(vec![rule("temperature_c", ">", 80.0, 2)]);
        let temps = [85, 85, 85, 70, 85, 70, 85, 85];
        assert_eq!(run(&mut e, &temps), vec![(2, EventKind::Firing)]);
        assert_eq!(e.firing().len(), 1);
    }

    #[test]
    fn fires_once_not_every_tick() {
        let mut e = Engine::new(vec![rule("temperature_c", ">", 80.0, 0)]);
        let events = run(&mut e, &[90; 20]);
        assert_eq!(events, vec![(0, EventKind::Firing)]);
    }

    #[test]
    fn zero_for_fires_and_clears_immediately() {
        let mut e = Engine::new(vec![rule("temperature_c", ">", 80.0, 0)]);
        assert_eq!(
            run(&mut e, &[70, 90, 70, 90]),
            vec![
                (1, EventKind::Firing),
                (2, EventKind::Resolved),
                (3, EventKind::Firing)
            ]
        );
    }

    #[test]
    fn less_than_operator() {
        let mut e = Engine::new(vec![rule("temperature_c", "<", 40.0, 0)]);
        assert_eq!(run(&mut e, &[50, 30]), vec![(1, EventKind::Firing)]);
    }

    #[test]
    fn missing_value_leaves_state_alone() {
        // GPU 1 has no fan: a fan rule on it never fires or errors.
        let mut cfg = RuleConfig {
            name: None,
            metric: "fan_pct".into(),
            op: "<".into(),
            threshold: 10.0,
            for_: Duration::ZERO,
            gpu: Some(GpuSelector::One(1)),
            action: ActionConfig::default(),
        };
        let mut e = Engine::new(vec![cfg.validate(1).unwrap()]);
        assert!(e.evaluate(&snap_temp(50), Instant::now()).is_empty());
        cfg.gpu = None;
        let mut e = Engine::new(vec![cfg.validate(1).unwrap()]);
        // GPU 0 fan is 54%: not < 10.
        assert!(e.evaluate(&snap_temp(50), Instant::now()).is_empty());
    }

    #[test]
    fn gpu_filter_and_all_gpus() {
        let mut cfg = RuleConfig {
            name: None,
            metric: "throttled".into(),
            op: ">".into(),
            threshold: 0.0,
            for_: Duration::ZERO,
            gpu: None,
            action: ActionConfig::default(),
        };
        let snap = snap_temp(50); // fixture frame 0: GPU 1 throttles (sw_power_cap)
        let mut e = Engine::new(vec![cfg.validate(1).unwrap()]);
        let ev = e.evaluate(&snap, Instant::now());
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].gpu, 1);
        cfg.gpu = Some(GpuSelector::Many(vec![0]));
        let mut e = Engine::new(vec![cfg.validate(1).unwrap()]);
        assert!(e.evaluate(&snap, Instant::now()).is_empty());
    }

    #[test]
    fn firing_lists_current_alerts() {
        let mut e = Engine::new(vec![rule("temperature_c", ">", 80.0, 0)]);
        e.evaluate(&snap_temp(91), Instant::now());
        let f = e.firing();
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].gpu, f[0].value), (0, 91.0));
    }

    #[test]
    fn validation_messages() {
        let base = RuleConfig {
            name: Some("hot".into()),
            metric: "temperature_c".into(),
            op: ">".into(),
            threshold: 83.0,
            for_: Duration::from_secs(30),
            gpu: None,
            action: ActionConfig::default(),
        };
        let e = RuleConfig {
            metric: "temp".into(),
            ..base.clone()
        }
        .validate(2)
        .unwrap_err();
        assert!(
            e.to_string()
                .starts_with("alert #2 (hot): unknown metric \"temp\""),
            "{e}"
        );
        let e = RuleConfig {
            op: ">=".into(),
            ..base.clone()
        }
        .validate(1)
        .unwrap_err();
        assert!(e.to_string().contains("op must be"), "{e}");
        let e = RuleConfig {
            action: ActionConfig::Named("email".into()),
            ..base.clone()
        }
        .validate(1)
        .unwrap_err();
        assert!(e.to_string().contains("unknown action \"email\""), "{e}");
        let e = RuleConfig {
            action: ActionConfig::Webhook {
                webhook: "ntfy.sh/x".into(),
                format: WebhookFormat::Json,
            },
            ..base.clone()
        }
        .validate(1)
        .unwrap_err();
        assert!(e.to_string().contains("http(s) URL"), "{e}");
        let unnamed = RuleConfig { name: None, ..base }.validate(1).unwrap();
        assert_eq!(unnamed.name, "temperature_c > 83");
    }

    #[test]
    fn parses_toml_actions() {
        let cfg: crate::config::Config = toml::from_str(
            r#"
[[alerts]]
name = "hot"
metric = "temperature_c"
op = ">"
threshold = 83
for = "30s"
action = { command = "notify-send 'GPU {gpu} hot: {value}C'" }

[[alerts]]
metric = "util_gpu_pct"
op = "<"
threshold = 5.5
gpu = [0, 1]
action = { webhook = "https://ntfy.sh/my-gpu", format = "text" }

[[alerts]]
metric = "throttled"
op = ">"
threshold = 0
"#,
        )
        .unwrap();
        let rules = parse_rules(&cfg.alerts).unwrap();
        assert_eq!(rules[0].for_, Duration::from_secs(30));
        assert_eq!(
            rules[0].action,
            Action::Command("notify-send 'GPU {gpu} hot: {value}C'".into())
        );
        assert_eq!(rules[1].gpus, Some(vec![0, 1]));
        assert_eq!(
            rules[1].action,
            Action::Webhook {
                url: "https://ntfy.sh/my-gpu".into(),
                format: WebhookFormat::Text
            }
        );
        assert_eq!(rules[2].action, Action::Log);
        assert_eq!(rules[2].for_, Duration::ZERO);
    }

    #[test]
    fn notification_and_template() {
        let r = RuleConfig {
            name: Some("hot".into()),
            metric: "temperature_c".into(),
            op: ">".into(),
            threshold: 83.0,
            for_: Duration::from_secs(30),
            gpu: None,
            action: ActionConfig::default(),
        }
        .validate(1)
        .unwrap();
        let ev = Event {
            rule: 0,
            kind: EventKind::Firing,
            gpu: 1,
            uuid: "GPU-x".into(),
            value: 86.0,
            at: UNIX_EPOCH + Duration::from_secs(1_795_356_131),
        };
        let n = Notification::new(&r, &ev, &Fixture::builtin().devices);
        assert_eq!(
            n.message,
            "[FIRING] hot: GPU 1 temperature_c = 86 (> 83 for 30s)"
        );
        assert_eq!(n.gpu_name, "NVIDIA A2");
        assert_eq!(
            n.render("GPU {gpu} {name} {state}: {metric}={value} rule={rule} t={threshold}"),
            "GPU 1 NVIDIA A2 firing: temperature_c=86 rule=hot t=83"
        );
        insta::assert_json_snapshot!(n);
    }

    #[test]
    fn value_formatting() {
        assert_eq!(fmt_value(86.0), "86");
        assert_eq!(fmt_value(0.95), "0.95");
        assert_eq!(fmt_value(287.43), "287.43");
        assert_eq!(fmt_value(287.4), "287.4");
    }
}
