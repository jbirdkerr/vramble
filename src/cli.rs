//! Command-line arguments (clap derive).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::backend::{BackendKind, BackendOptions};
use crate::sampler::GpuFilter;

#[derive(Debug, Parser)]
#[command(
    name = "vramble",
    version,
    about = "NVIDIA GPU telemetry: live TUI, Prometheus exporter and SQLite recorder"
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    /// Defaults to `tui` when omitted.
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Config file (default: $XDG_CONFIG_HOME/vramble/config.toml).
    #[arg(long, global = true, env = "VRAMBLE_CONFIG", value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// GPU backend.
    #[arg(long, global = true, hide = true, env = "VRAMBLE_BACKEND", value_enum, default_value_t = BackendKind::Nvml)]
    pub backend: BackendKind,

    /// Path to libnvidia-ml.so.
    #[arg(
        long,
        global = true,
        hide = true,
        env = "VRAMBLE_NVML_LIB",
        value_name = "PATH"
    )]
    pub nvml_lib: Option<PathBuf>,

    /// Mock backend: replay this fixture file.
    #[arg(
        long,
        global = true,
        hide = true,
        env = "VRAMBLE_MOCK_FIXTURE",
        value_name = "PATH"
    )]
    pub mock_fixture: Option<PathBuf>,

    /// Mock backend: deterministic random walk from this seed.
    #[arg(
        long,
        global = true,
        hide = true,
        env = "VRAMBLE_MOCK_SEED",
        value_name = "SEED"
    )]
    pub mock_seed: Option<u64>,

    /// More logging (repeat for more).
    #[arg(short, long, global = true, action = clap::ArgAction::Count, conflicts_with = "quiet")]
    pub verbose: u8,

    /// Only log errors.
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// When to use colour.
    #[arg(long, global = true, value_enum, default_value_t = ColorChoice::Auto, value_name = "WHEN")]
    pub color: ColorChoice,
}

impl GlobalArgs {
    pub fn backend_options(&self) -> BackendOptions {
        BackendOptions {
            kind: self.backend,
            nvml_lib: self.nvml_lib.clone(),
            mock_fixture: self.mock_fixture.clone(),
            mock_seed: self.mock_seed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Live dashboard (default).
    Tui(TuiArgs),
    /// Read once and print.
    Snapshot(SnapshotArgs),
    /// Prometheus exporter.
    Serve(ServeArgs),
    /// Sample to SQLite.
    Record(RecordArgs),
    /// Summarize recorded data.
    Query(QueryArgs),
    /// Diagnose the NVML setup.
    Check,
}

/// `--gpu 0,2`
#[derive(Debug, Clone, Default, Args)]
pub struct GpuArg {
    /// Only these GPU indices (comma-separated).
    #[arg(long = "gpu", value_delimiter = ',', value_name = "IDX,...")]
    pub gpu: Vec<u32>,
}

impl GpuArg {
    pub fn filter(&self) -> GpuFilter {
        if self.gpu.is_empty() {
            GpuFilter::all()
        } else {
            GpuFilter::only(self.gpu.clone())
        }
    }
}

#[derive(Debug, Clone, Default, Args)]
pub struct TuiArgs {
    /// Sampling interval.
    #[arg(long, value_parser = crate::duration::parse_arg, value_name = "DUR")]
    pub interval: Option<Duration>,
    #[command(flatten)]
    pub gpu: GpuArg,
}

#[derive(Debug, Args)]
pub struct SnapshotArgs {
    /// Print JSON instead of a table.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub gpu: GpuArg,
    /// Leave out the process list.
    #[arg(long)]
    pub no_procs: bool,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Address to listen on [default: 0.0.0.0:9393].
    #[arg(long, value_name = "ADDR")]
    pub listen: Option<SocketAddr>,
    /// Sampling interval [default: 5s].
    #[arg(long, value_parser = crate::duration::parse_arg, value_name = "DUR")]
    pub interval: Option<Duration>,
}

#[derive(Debug, Args)]
pub struct RecordArgs {
    /// SQLite database path.
    #[arg(long, value_name = "PATH")]
    pub db: Option<PathBuf>,
    /// Sampling interval [default: 5s].
    #[arg(long, value_parser = crate::duration::parse_arg, value_name = "DUR")]
    pub interval: Option<Duration>,
    /// Delete samples older than this [default: 7d].
    #[arg(long, value_parser = crate::duration::parse_arg, value_name = "DUR")]
    pub retention: Option<Duration>,
}

#[derive(Debug, Args)]
pub struct QueryArgs {
    /// SQLite database path.
    #[arg(long, value_name = "PATH")]
    pub db: Option<PathBuf>,
    /// Window to summarize, ending now.
    #[arg(long, value_parser = crate::duration::parse_arg, value_name = "DUR", default_value = "1h")]
    pub since: Duration,
    #[command(flatten)]
    pub gpu: GpuArg,
    /// Print JSON.
    #[arg(long)]
    pub json: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_cli() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn no_subcommand_means_tui() {
        let cli = Cli::try_parse_from(["vramble"]).unwrap();
        assert!(cli.command.is_none());
    }

    #[test]
    fn gpu_list_and_durations_parse() {
        let cli =
            Cli::try_parse_from(["vramble", "tui", "--gpu", "0,2", "--interval", "250ms"]).unwrap();
        let Some(Command::Tui(a)) = cli.command else {
            panic!("expected tui")
        };
        assert_eq!(a.gpu.gpu, vec![0, 2]);
        assert_eq!(a.interval, Some(Duration::from_millis(250)));
    }

    #[test]
    fn global_flags_after_subcommand() {
        let cli = Cli::try_parse_from(["vramble", "snapshot", "--backend", "mock", "-vv"]).unwrap();
        assert_eq!(cli.global.backend, BackendKind::Mock);
        assert_eq!(cli.global.verbose, 2);
    }
}
