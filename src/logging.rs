//! Logging setup. Logs go to stderr, except while the TUI owns the terminal: then
//! they go to an in-memory [`LogBuffer`], shown in the footer and printed after exit.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

const BUFFER_LINES: usize = 200;

/// Bounded, shareable buffer of formatted log lines.
#[derive(Debug, Clone, Default)]
pub struct LogBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl LogBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    fn push(&self, line: String) {
        let mut lines = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        if lines.len() == BUFFER_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    pub fn last(&self) -> Option<String> {
        self.lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .back()
            .cloned()
    }

    /// Remove and return all buffered lines.
    pub fn drain(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect()
    }
}

/// One writer per log event; the event is pushed as one line when dropped.
pub struct BufferWriter {
    buf: LogBuffer,
    bytes: Vec<u8>,
}

impl Write for BufferWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for BufferWriter {
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.bytes);
        let text = text.trim_end();
        if !text.is_empty() {
            self.buf.push(text.to_owned());
        }
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = BufferWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufferWriter {
            buf: self.clone(),
            bytes: Vec::new(),
        }
    }
}

pub enum Target {
    Stderr { ansi: bool },
    Buffer(LogBuffer),
}

/// Install the global subscriber. `VRAMBLE_LOG` (EnvFilter syntax) overrides `level`.
pub fn init(level: &str, target: Target) {
    let filter = EnvFilter::try_from_env("VRAMBLE_LOG")
        .unwrap_or_else(|_| EnvFilter::new(format!("vramble={level}")));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false);
    match target {
        Target::Stderr { ansi } => builder.with_writer(io::stderr).with_ansi(ansi).init(),
        Target::Buffer(buf) => builder
            .with_writer(buf)
            .with_ansi(false)
            .without_time()
            .init(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_collects_whole_lines_and_is_bounded() {
        let buf = LogBuffer::new();
        for i in 0..BUFFER_LINES + 5 {
            let mut w = buf.make_writer();
            write!(w, "line ").unwrap();
            writeln!(w, "{i}").unwrap();
        }
        assert_eq!(buf.last().as_deref(), Some("line 204"));
        let lines = buf.drain();
        assert_eq!(lines.len(), BUFFER_LINES);
        assert_eq!(lines[0], "line 5");
        assert!(buf.last().is_none());
    }
}
