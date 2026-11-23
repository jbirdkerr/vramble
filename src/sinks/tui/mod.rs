//! Live terminal dashboard.
//!
//! The event loop waits on two sources, snapshots from the sampler and terminal
//! input, and redraws after either. Rendering never touches the backend, so a slow
//! NVML call can't freeze the UI.

pub mod app;
pub mod ui;
pub mod widgets;

#[cfg(test)]
mod tests;

use std::io;

use ratatui::crossterm::event::{self, Event};
use tokio::sync::{broadcast, mpsc, watch};

use app::Action;
pub use app::App;

use crate::sampler::Sampler;

/// Take over the terminal and run until the user quits.
pub async fn run(
    mut app: App,
    sampler: Sampler,
    alerts: Option<watch::Receiver<Vec<crate::sinks::alerts::Firing>>>,
) -> io::Result<()> {
    // `ratatui::init` enters raw mode and the alternate screen, and installs a panic
    // hook that restores the terminal before the panic message is printed.
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app, &sampler, alerts).await;
    ratatui::restore();
    result
}

async fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    sampler: &Sampler,
    alerts: Option<watch::Receiver<Vec<crate::sinks::alerts::Firing>>>,
) -> io::Result<()> {
    let mut snapshots = sampler.subscribe();
    let has_alerts = alerts.is_some();
    // Without rules, use a channel that never changes so the select arm stays idle.
    let (_idle_tx, idle_rx) = watch::channel(Vec::new());
    let mut alerts = alerts.unwrap_or(idle_rx);
    let mut input = spawn_input_reader();
    let mut terminate = terminate_signal()?;

    terminal.draw(|f| ui::render(f, app))?;
    loop {
        let action = tokio::select! {
            snap = snapshots.recv() => match snap {
                Ok(s) => app.on_snapshot(s),
                // A slow redraw let snapshots pile up: skip to the newest.
                Err(broadcast::error::RecvError::Lagged(_)) => Action::None,
                Err(broadcast::error::RecvError::Closed) => Action::Quit,
            },
            ev = input.recv() => match ev {
                Some(Ok(Event::Key(k))) => app.on_key(k),
                Some(Ok(Event::Resize(..))) => Action::Redraw,
                Some(Ok(_)) => Action::None,
                Some(Err(e)) => return Err(e),
                None => Action::Quit,
            },
            changed = alerts.changed(), if has_alerts => match changed {
                Ok(()) => {
                    app.alerts = alerts.borrow_and_update().clone();
                    Action::Redraw
                }
                Err(_) => Action::None,
            },
            _ = terminate.recv() => Action::Quit,
        };
        match action {
            Action::Quit => return Ok(()),
            Action::Redraw => {
                terminal.draw(|f| ui::render(f, app))?;
            }
            Action::None => {}
        }
    }
}

/// crossterm's `event::read` blocks, so read on a dedicated thread and forward.
/// The thread ends on its next send after the receiver is dropped.
fn spawn_input_reader() -> mpsc::Receiver<io::Result<Event>> {
    let (tx, rx) = mpsc::channel(32);
    std::thread::Builder::new()
        .name("vramble-input".into())
        .spawn(move || {
            loop {
                let ev = event::read();
                let stop = ev.is_err();
                if tx.blocking_send(ev).is_err() || stop {
                    break;
                }
            }
        })
        .map_err(|e| tracing::error!(error = %e, "failed to start input thread"))
        .ok();
    rx
}

/// SIGTERM/SIGHUP also quit cleanly. (Ctrl-C arrives as a key event in raw mode.)
fn terminate_signal() -> io::Result<mpsc::Receiver<()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    let mut hup = signal(SignalKind::hangup())?;
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
        let _ = tx.send(()).await;
    });
    Ok(rx)
}
