use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use vramble::cli::{Cli, ColorChoice};

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(&cli);

    let mut stdout = io::stdout().lock();
    let result = vramble::commands::run(&cli, &mut stdout).and_then(|()| Ok(stdout.flush()?));
    match result {
        Ok(()) => ExitCode::from(vramble::exit::OK),
        Err(e) => {
            if !is_broken_pipe(&e) {
                eprintln!("error: {e:#}");
            }
            let code = e
                .downcast_ref::<vramble::Error>()
                .map_or(vramble::exit::RUNTIME, vramble::Error::exit_code);
            ExitCode::from(code)
        }
    }
}

fn init_logging(cli: &Cli) {
    let level = match (cli.global.quiet, cli.global.verbose) {
        (true, _) => "error",
        (false, 0) => "warn",
        (false, 1) => "info",
        (false, 2) => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_env("VRAMBLE_LOG")
        .unwrap_or_else(|_| EnvFilter::new(format!("vramble={level}")));
    let ansi = match cli.global.color {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => io::stderr().is_terminal(),
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(ansi)
        .with_target(false)
        .init();
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}
