use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use vramble::cli::{Cli, ColorChoice};
use vramble::logging::{self, LogBuffer, Target};

fn main() -> ExitCode {
    let cli = Cli::parse();

    // While the TUI owns the terminal, logs are buffered instead of written to stderr.
    let log = vramble::commands::uses_tui(&cli).then(LogBuffer::new);
    let target = match &log {
        Some(buf) => Target::Buffer(buf.clone()),
        None => Target::Stderr {
            ansi: match cli.global.color {
                ColorChoice::Always => true,
                ColorChoice::Never => false,
                ColorChoice::Auto => io::stderr().is_terminal(),
            },
        },
    };
    logging::init(log_level(&cli), target);

    let mut stdout = io::stdout().lock();
    let result =
        vramble::commands::run(&cli, &mut stdout, log.clone()).and_then(|()| Ok(stdout.flush()?));

    if let Some(buf) = log {
        for line in buf.drain() {
            eprintln!("{line}");
        }
    }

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

fn log_level(cli: &Cli) -> &'static str {
    match (cli.global.quiet, cli.global.verbose) {
        (true, _) => "error",
        (false, 0) => "warn",
        (false, 1) => "info",
        (false, 2) => "debug",
        _ => "trace",
    }
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}
