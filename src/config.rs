//! Configuration: defaults, then the TOML file, then `VRAMBLE_*` environment
//! variables, then CLI flags (highest precedence).
//!
//! CLI flags are applied by each command via the `apply_*` methods, so this module
//! stays free of terminal and argument-parsing concerns.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::cli::{RecordArgs, ServeArgs, TuiArgs};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// TUI refresh interval.
    #[serde(with = "duration_str")]
    pub interval: Duration,
    pub tui: TuiConfig,
    pub serve: ServeConfig,
    pub record: RecordConfig,
    /// `[[alerts]]` rules, validated by [`Config::validate`].
    pub alerts: Vec<crate::sinks::alerts::RuleConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            tui: TuiConfig::default(),
            serve: ServeConfig::default(),
            record: RecordConfig::default(),
            alerts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TuiConfig {
    pub thresholds: Thresholds,
}

/// Colour thresholds: values at or above `*_warn` turn yellow, at or above `*_crit` red.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Thresholds {
    pub util_warn: f64,
    pub util_crit: f64,
    pub mem_warn: f64,
    pub mem_crit: f64,
    pub temp_warn: f64,
    pub temp_crit: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            util_warn: 80.0,
            util_crit: 95.0,
            mem_warn: 80.0,
            mem_crit: 95.0,
            temp_warn: 75.0,
            temp_crit: 85.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServeConfig {
    pub listen: SocketAddr,
    #[serde(with = "duration_str")]
    pub interval: Duration,
}

impl Default for ServeConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], 9393)),
            interval: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecordConfig {
    pub db: PathBuf,
    #[serde(with = "duration_str")]
    pub interval: Duration,
    #[serde(with = "duration_str")]
    pub retention: Duration,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            db: PathBuf::from("~/.local/share/vramble/vramble.db"),
            interval: Duration::from_secs(5),
            retention: Duration::from_secs(7 * 86_400),
        }
    }
}

/// Where the config file comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `--config` / `VRAMBLE_CONFIG`: must exist.
    Explicit(PathBuf),
    /// `$XDG_CONFIG_HOME/vramble/config.toml`: optional.
    Default(PathBuf),
    None,
}

impl Source {
    pub fn resolve(explicit: Option<&Path>, env: &impl Fn(&str) -> Option<String>) -> Self {
        if let Some(p) = explicit {
            return Source::Explicit(p.to_owned());
        }
        let base = env("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config")));
        match base {
            Some(b) => Source::Default(b.join("vramble/config.toml")),
            None => Source::None,
        }
    }
}

impl Config {
    /// Load defaults, then the file, then environment overrides.
    pub fn load(source: &Source, env: &impl Fn(&str) -> Option<String>) -> Result<Self> {
        let mut cfg = match source {
            Source::Explicit(p) => Self::from_file(p)?,
            Source::Default(p) if p.exists() => Self::from_file(p)?,
            Source::Default(_) | Source::None => Self::default(),
        };
        cfg.apply_env(env)?;
        Ok(cfg)
    }

    /// Load using the real process environment.
    pub fn load_from_process(explicit: Option<&Path>) -> Result<Self> {
        let env = |k: &str| std::env::var(k).ok();
        Self::load(&Source::resolve(explicit, &env), &env)
    }

    pub fn from_toml(text: &str, origin: &Path) -> Result<Self> {
        toml::from_str(text).map_err(|e| config_error(origin, e.to_string()))
    }

    fn from_file(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| config_error(path, format!("cannot read file: {e}")))?;
        Self::from_toml(&text, path)
    }

    fn apply_env(&mut self, env: &impl Fn(&str) -> Option<String>) -> Result<()> {
        let dur = |key: &str, slot: &mut Duration| -> Result<()> {
            if let Some(v) = env(key) {
                *slot = crate::duration::parse(&v).map_err(|e| env_error(key, &e))?;
            }
            Ok(())
        };
        dur("VRAMBLE_INTERVAL", &mut self.interval)?;
        dur("VRAMBLE_SERVE_INTERVAL", &mut self.serve.interval)?;
        dur("VRAMBLE_RECORD_INTERVAL", &mut self.record.interval)?;
        dur("VRAMBLE_RECORD_RETENTION", &mut self.record.retention)?;
        if let Some(v) = env("VRAMBLE_SERVE_LISTEN") {
            self.serve.listen = v
                .parse()
                .map_err(|e| env_error("VRAMBLE_SERVE_LISTEN", &format!("{e}")))?;
        }
        if let Some(v) = env("VRAMBLE_RECORD_DB") {
            self.record.db = PathBuf::from(v);
        }
        Ok(())
    }

    pub fn apply_tui_args(&mut self, args: &TuiArgs) {
        if let Some(i) = args.interval {
            self.interval = i;
        }
    }

    pub fn apply_serve_args(&mut self, args: &ServeArgs) {
        if let Some(l) = args.listen {
            self.serve.listen = l;
        }
        if let Some(i) = args.interval {
            self.serve.interval = i;
        }
    }

    pub fn apply_record_args(&mut self, args: &RecordArgs) {
        if let Some(d) = &args.db {
            self.record.db = d.clone();
        }
        if let Some(i) = args.interval {
            self.record.interval = i;
        }
        if let Some(r) = args.retention {
            self.record.retention = r;
        }
    }

    /// Validated alert rules.
    pub fn alert_rules(&self) -> Result<Vec<crate::sinks::alerts::Rule>> {
        crate::sinks::alerts::parse_rules(&self.alerts)
    }

    /// Reject values that parse but can't work.
    pub fn validate(&self) -> Result<()> {
        self.alert_rules()?;
        for (name, d) in [
            ("interval", self.interval),
            ("serve.interval", self.serve.interval),
            ("record.interval", self.record.interval),
        ] {
            if d < Duration::from_millis(100) {
                return Err(Error::Usage(format!(
                    "{name} must be at least 100ms (got {})",
                    crate::duration::format(d)
                )));
            }
        }
        Ok(())
    }
}

fn config_error(path: &Path, msg: String) -> Error {
    Error::Usage(format!("invalid config file {}: {msg}", path.display()))
}

fn env_error(key: &str, msg: &str) -> Error {
    Error::Usage(format!("invalid {key}: {msg}"))
}

/// serde adapter for durations written as strings like `"5s"`.
pub mod duration_str {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let s = String::deserialize(d)?;
        crate::duration::parse(&s).map_err(serde::de::Error::custom)
    }

    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::duration::format(*d))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    const SPEC_EXAMPLE: &str = r#"
interval = "1s"

[serve]
listen = "0.0.0.0:9393"

[record]
db = "~/.local/share/vramble/vramble.db"
retention = "7d"

[[alerts]]
name = "hot"
metric = "temperature_c"
op = ">"
threshold = 83
for = "30s"
action = { command = "notify-send 'GPU {gpu} hot: {value}C'" }
"#;

    #[test]
    fn defaults() {
        let c = Config::default();
        assert_eq!(c.interval, Duration::from_secs(1));
        assert_eq!(c.serve.listen.to_string(), "0.0.0.0:9393");
        assert_eq!(c.serve.interval, Duration::from_secs(5));
        assert_eq!(c.record.interval, Duration::from_secs(5));
        assert_eq!(c.record.retention, Duration::from_secs(7 * 86_400));
        assert_eq!(c.tui.thresholds.temp_warn, 75.0);
    }

    #[test]
    fn parses_spec_example() {
        let c = Config::from_toml(SPEC_EXAMPLE, Path::new("x.toml")).unwrap();
        assert_eq!(c.alerts.len(), 1);
        assert_eq!(c.alerts[0].name.as_deref(), Some("hot"));
        assert_eq!(c.alert_rules().unwrap()[0].threshold, 83.0);
        assert_eq!(c.record.retention, Duration::from_secs(7 * 86_400));
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c = Config::from_toml(
            "[serve]\ninterval = \"10s\"\n[tui.thresholds]\ntemp_warn = 70\n",
            Path::new("x"),
        )
        .unwrap();
        assert_eq!(c.serve.interval, Duration::from_secs(10));
        assert_eq!(c.serve.listen, ServeConfig::default().listen);
        assert_eq!(c.tui.thresholds.temp_warn, 70.0);
        assert_eq!(c.tui.thresholds.temp_crit, 85.0);
        assert_eq!(c.interval, Duration::from_secs(1));
    }

    #[test]
    fn unknown_keys_and_bad_values_name_the_file() {
        let e = Config::from_toml("intervall = \"1s\"", Path::new("/etc/v.toml")).unwrap_err();
        assert!(matches!(e, Error::Usage(_)));
        assert!(e.to_string().contains("/etc/v.toml"), "{e}");
        let e = Config::from_toml("interval = \"soon\"", Path::new("v.toml")).unwrap_err();
        assert!(e.to_string().contains("invalid duration"), "{e}");
    }

    #[test]
    fn precedence_cli_over_env_over_file_over_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "interval = \"2s\"\n[serve]\ninterval = \"20s\"\nlisten = \"127.0.0.1:1\"\n",
        )
        .unwrap();
        let src = Source::Explicit(path);

        // file over default
        let c = Config::load(&src, &env_of(&[])).unwrap();
        assert_eq!(c.interval, Duration::from_secs(2));
        assert_eq!(c.serve.interval, Duration::from_secs(20));

        // env over file
        let env = env_of(&[
            ("VRAMBLE_INTERVAL", "3s"),
            ("VRAMBLE_SERVE_LISTEN", "127.0.0.1:2"),
        ]);
        let mut c = Config::load(&src, &env).unwrap();
        assert_eq!(c.interval, Duration::from_secs(3));
        assert_eq!(c.serve.listen.to_string(), "127.0.0.1:2");
        assert_eq!(
            c.serve.interval,
            Duration::from_secs(20),
            "untouched by env"
        );

        // CLI over env
        c.apply_tui_args(&TuiArgs {
            interval: Some(Duration::from_millis(500)),
            ..Default::default()
        });
        assert_eq!(c.interval, Duration::from_millis(500));
        c.apply_serve_args(&ServeArgs {
            listen: None,
            interval: Some(Duration::from_secs(1)),
        });
        assert_eq!(
            c.serve.listen.to_string(),
            "127.0.0.1:2",
            "absent flag keeps env"
        );
        assert_eq!(c.serve.interval, Duration::from_secs(1));
    }

    #[test]
    fn bad_env_is_usage_error() {
        let e = Config::load(&Source::None, &env_of(&[("VRAMBLE_INTERVAL", "fast")])).unwrap_err();
        assert!(e.to_string().contains("VRAMBLE_INTERVAL"), "{e}");
    }

    #[test]
    fn explicit_missing_file_is_error_default_missing_is_fine() {
        let env = env_of(&[]);
        assert!(Config::load(&Source::Explicit("/nope/v.toml".into()), &env).is_err());
        assert_eq!(
            Config::load(&Source::Default("/nope/v.toml".into()), &env).unwrap(),
            Config::default()
        );
    }

    #[test]
    fn source_resolution() {
        let s = Source::resolve(None, &env_of(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")]));
        assert_eq!(s, Source::Default("/x/vramble/config.toml".into()));
        let s = Source::resolve(None, &env_of(&[("HOME", "/h")]));
        assert_eq!(s, Source::Default("/h/.config/vramble/config.toml".into()));
        let s = Source::resolve(Some(Path::new("/c.toml")), &env_of(&[("HOME", "/h")]));
        assert_eq!(s, Source::Explicit("/c.toml".into()));
    }

    #[test]
    fn validate_rejects_bad_alert_rule() {
        let c = Config::from_toml(
            "[[alerts]]\nmetric = \"nope\"\nop = \">\"\nthreshold = 1\n",
            Path::new("x"),
        )
        .unwrap();
        let e = c.validate().unwrap_err();
        assert!(e.to_string().contains("unknown metric"), "{e}");
    }

    #[test]
    fn validate_rejects_tiny_interval() {
        let mut c = Config::default();
        assert!(c.validate().is_ok());
        c.interval = Duration::from_millis(10);
        assert!(c.validate().is_err());
    }
}
