//! One function per subcommand. Each writes to the given writer so it can be tested
//! without a terminal.

use std::io::Write;

use crate::backend::{self, BackendOptions};
use crate::cli::{Cli, Command, SnapshotArgs};
use crate::render::{self, RenderOptions};
use crate::sampler;
use crate::{Error, Result};

pub fn run(cli: &Cli, out: &mut dyn Write) -> anyhow::Result<()> {
    let opts = cli.global.backend_options();
    match &cli.command {
        Some(Command::Snapshot(args)) => snapshot(&opts, args, out)?,
        Some(Command::Check) => check(&opts, out)?,
        None | Some(Command::Tui(_)) => not_yet("tui", "M2")?,
        Some(Command::Serve(_)) => not_yet("serve", "M3")?,
        Some(Command::Record(_)) => not_yet("record", "M4")?,
        Some(Command::Query(_)) => not_yet("query", "M4")?,
    }
    Ok(())
}

fn not_yet(cmd: &str, milestone: &str) -> Result<()> {
    Err(Error::Usage(format!(
        "`vramble {cmd}` is not implemented yet (planned for {milestone}); try `vramble snapshot`"
    )))
}

pub fn snapshot(
    opts: &BackendOptions,
    args: &SnapshotArgs,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    let backend = backend::open(opts)?;
    let devices = backend.devices()?;
    let filter = args.gpu.filter();
    filter.validate(&devices)?;
    let mut snap = sampler::snapshot_once(backend.as_ref(), &filter)?;
    if args.no_procs {
        for g in &mut snap.gpus {
            g.processes.clear();
        }
    }
    if args.json {
        writeln!(out, "{}", render::json(&snap, &devices)?)?;
    } else {
        let render_opts = RenderOptions {
            processes: !args.no_procs,
        };
        write!(out, "{}", render::table(&snap, &devices, render_opts))?;
    }
    Ok(())
}

/// Open the backend, list devices and take one sample, reporting each step.
pub fn check(opts: &BackendOptions, out: &mut dyn Write) -> anyhow::Result<()> {
    let backend = match backend::open(opts) {
        Ok(b) => b,
        Err(e) => {
            writeln!(out, "✗ backend: {e}")?;
            return Err(e.into());
        }
    };
    writeln!(out, "✓ backend: {:?} initialized", opts.kind)?;

    let devices = backend.devices()?;
    match devices.first() {
        Some(d) => writeln!(
            out,
            "✓ driver {}, CUDA {}",
            d.driver_version,
            d.cuda_version.as_deref().unwrap_or("unknown")
        )?,
        None => {
            writeln!(out, "✗ no GPUs found")?;
            return Err(Error::NvmlUnavailable {
                reason: "NVML loaded but reports no GPUs".to_owned(),
                hint: "check that `nvidia-smi` lists your GPU".to_owned(),
            }
            .into());
        }
    }
    for d in &devices {
        writeln!(out, "✓ GPU {}: {} ({})", d.index, d.name, d.uuid)?;
    }

    let samples = backend.sample()?;
    for d in &devices {
        let Some(s) = samples.iter().find(|s| s.index == d.index) else {
            writeln!(
                out,
                "✗ GPU {}: sampling failed (run with -v for details)",
                d.index
            )?;
            continue;
        };
        let missing = missing_fields(s);
        if missing.is_empty() {
            writeln!(out, "✓ GPU {}: all fields available", d.index)?;
        } else {
            writeln!(
                out,
                "• GPU {}: not reported by this GPU/driver: {}",
                d.index,
                missing.join(", ")
            )?;
        }
    }
    if samples.iter().all(|s| s.processes.is_empty()) {
        writeln!(
            out,
            "• no GPU processes reported (normal when idle; WSL2 may not report processes at all)"
        )?;
    }
    Ok(())
}

fn missing_fields(s: &crate::model::GpuSample) -> Vec<&'static str> {
    [
        ("utilization", s.util_gpu_pct.is_none()),
        ("temperature", s.temperature_c.is_none()),
        ("power", s.power_w.is_none()),
        ("power_limit", s.power_limit_w.is_none()),
        ("fan", s.fan_pct.is_none()),
        ("sm_clock", s.clock_sm_mhz.is_none()),
        ("mem_clock", s.clock_mem_mhz.is_none()),
        ("pstate", s.pstate.is_none()),
        ("ecc", s.ecc_errors.is_none()),
    ]
    .into_iter()
    .filter_map(|(name, missing)| missing.then_some(name))
    .collect()
}
