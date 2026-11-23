//! One function per subcommand. Each writes to the given writer so it can be tested
//! without a terminal.

use std::io::{IsTerminal, Write};
use std::sync::Arc;

use crate::Error;
use crate::backend::{self, Backend, BackendOptions};
use crate::cli::{
    Cli, ColorChoice, Command, QueryArgs, RecordArgs, ServeArgs, SnapshotArgs, TuiArgs,
};
use crate::config::Config;
use crate::logging::LogBuffer;
use crate::render::{self, RenderOptions};
use crate::sampler::{self, Sampler};
use crate::sinks::{alerts, exporter, recorder, tui};

/// True when the command takes over the terminal, so logs must not go to stderr.
pub fn uses_tui(cli: &Cli) -> bool {
    matches!(cli.command, None | Some(Command::Tui(_)))
}

pub fn run(cli: &Cli, out: &mut dyn Write, log: Option<LogBuffer>) -> anyhow::Result<()> {
    let opts = cli.global.backend_options();
    match &cli.command {
        Some(Command::Snapshot(args)) => snapshot(&opts, args, out)?,
        Some(Command::Check) => check(&opts, out)?,
        None => tui(cli, &TuiArgs::default(), log)?,
        Some(Command::Tui(args)) => tui(cli, args, log)?,
        Some(Command::Serve(args)) => serve(cli, args, out)?,
        Some(Command::Record(args)) => record(cli, args, out)?,
        Some(Command::Query(args)) => query(cli, args, out)?,
    }
    Ok(())
}

/// Start the alert engine if any rules are configured.
fn start_alerts(
    rules: Vec<alerts::Rule>,
    devices: &[crate::model::DeviceInfo],
    sampler: &Sampler,
) -> Option<tokio::sync::watch::Receiver<Vec<alerts::Firing>>> {
    if rules.is_empty() {
        return None;
    }
    tracing::info!(rules = rules.len(), "alerts enabled");
    let (_task, firing) = alerts::spawn(rules, devices.to_vec(), sampler.subscribe());
    Some(firing)
}

fn record(cli: &Cli, args: &RecordArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let mut config = Config::load_from_process(cli.global.config.as_deref())?;
    config.apply_record_args(args);
    config.validate()?;
    let rules = config.alert_rules()?;
    let db = recorder::expand_tilde(&config.record.db);

    let backend: Arc<dyn Backend> = Arc::from(backend::open(&cli.global.backend_options())?);
    let devices = backend.devices()?;
    let mut rec = recorder::Recorder::open(&db)?;
    rec.upsert_devices(&devices)?;
    let (tx, writer) = recorder::spawn_writer(rec, config.record.retention)?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let interval = config.record.interval;
    runtime.block_on(async {
        let sampler = Sampler::spawn(backend, interval, sampler::GpuFilter::all());
        let forward = tokio::spawn(recorder::forward(sampler.subscribe(), tx));
        let _alerts = start_alerts(rules, &devices, &sampler);
        let _ = writeln!(
            out,
            "vramble recording to {} every {} (retention {})",
            db.display(),
            crate::duration::format(interval),
            crate::duration::format(config.record.retention)
        );
        let _ = out.flush();
        shutdown_signal().await;
        // Stopping the sampler closes the broadcast, which ends the forwarder and
        // with it the writer thread's channel.
        drop(sampler);
        let _ = forward.await;
    });
    if writer.join().is_err() {
        return Err(anyhow::anyhow!("recorder thread panicked"));
    }
    tracing::info!("shut down cleanly");
    Ok(())
}

fn query(cli: &Cli, args: &QueryArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let mut config = Config::load_from_process(cli.global.config.as_deref())?;
    if let Some(db) = &args.db {
        config.record.db = db.clone();
    }
    let db = recorder::expand_tilde(&config.record.db);
    let conn = recorder::open_read_only(&db)?;
    let until = std::time::SystemTime::now();
    let since = until
        .checked_sub(args.since)
        .unwrap_or(std::time::UNIX_EPOCH);
    let summary = crate::query::summarize(&conn, since, until, &args.gpu.filter())?;
    if args.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&summary)?)?;
    } else {
        write!(
            out,
            "{}",
            crate::query::render_table(&summary, &crate::duration::format(args.since))
        )?;
    }
    Ok(())
}

fn tui(cli: &Cli, args: &TuiArgs, log: Option<LogBuffer>) -> anyhow::Result<()> {
    let mut config = Config::load_from_process(cli.global.config.as_deref())?;
    config.apply_tui_args(args);
    config.validate()?;
    let rules = config.alert_rules()?;

    if !std::io::stdout().is_terminal() {
        return Err(Error::Usage(
            "the dashboard needs a terminal; use `vramble snapshot` for scripts and pipes".into(),
        )
        .into());
    }

    let backend: Arc<dyn Backend> = Arc::from(backend::open(&cli.global.backend_options())?);
    let devices = backend.devices()?;
    let filter = args.gpu.filter();
    filter.validate(&devices)?;

    let alert_devices = devices.clone();
    let mut app = tui::App::new(
        devices
            .into_iter()
            .filter(|d| filter.keeps(d.index))
            .collect(),
        config.interval,
    );
    app.host = hostname();
    app.thresholds = config.tui.thresholds;
    app.tz = jiff::tz::TimeZone::system();
    app.log = log;
    app.color = match cli.global.color {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()),
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let sampler = Sampler::spawn(backend, config.interval, filter);
        let alerts = start_alerts(rules, &alert_devices, &sampler);
        tui::run(app, sampler, alerts).await
    })?;
    // The input thread may still be blocked reading the terminal; don't wait for it.
    runtime.shutdown_background();
    Ok(())
}

fn serve(cli: &Cli, args: &ServeArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let mut config = Config::load_from_process(cli.global.config.as_deref())?;
    config.apply_serve_args(args);
    config.validate()?;
    let rules = config.alert_rules()?;

    let backend: Arc<dyn Backend> = Arc::from(backend::open(&cli.global.backend_options())?);
    let devices = backend.devices()?;
    if devices.is_empty() {
        tracing::warn!("no GPUs found; /metrics will only report exporter metrics");
    }

    // One thread is plenty for a handful of scrapes per minute and keeps RSS low.
    // NVML calls still run on the blocking pool via the sampler.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let interval = config.serve.interval;
    runtime.block_on(async {
        let sampler = Sampler::spawn(backend, interval, sampler::GpuFilter::all());
        let _alerts = start_alerts(rules, &devices, &sampler);
        let ex = exporter::Exporter::new(devices, sampler.stats(), interval);
        exporter::serve(
            config.serve.listen,
            ex,
            &sampler,
            |addr| {
                // Printed (not logged) so scripts and tests can find a port-0 address.
                let _ = writeln!(
                    out,
                    "vramble serving http://{addr}/metrics every {}",
                    crate::duration::format(interval)
                );
                let _ = out.flush();
            },
            shutdown_signal(),
        )
        .await
    })?;
    tracing::info!("shut down cleanly");
    Ok(())
}

/// Resolves on SIGINT or SIGTERM.
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let term = async {
        match signal(SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term => {}
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "?".to_owned())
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
