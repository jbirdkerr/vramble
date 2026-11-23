//! Render the TUI into ratatui's `TestBackend` and snapshot the buffer.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::app::{App, GpuView};
use super::ui;
use crate::backend::Backend;
use crate::backend::mock::{Fixture, MockBackend};
use crate::model::Snapshot;

/// 2026-11-22 14:02:11 UTC
const TS_MS: u64 = 1_795_356_131_000;

/// An app that has seen `n` scripted frames (so sparklines have some history).
fn app_after(n: usize) -> App {
    let fx = Fixture::builtin();
    let mut app = App::new(fx.devices.clone(), Duration::from_secs(1));
    app.host = "gpubox".into();
    app.color = false;
    let mock = MockBackend::scripted(fx);
    for i in 0..n {
        app.on_snapshot(Arc::new(Snapshot {
            ts: UNIX_EPOCH + Duration::from_millis(TS_MS + i as u64 * 1000),
            gpus: mock.sample().unwrap(),
        }));
    }
    app
}

fn draw(app: &App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| ui::render(f, app)).unwrap();
    term.backend().to_string()
}

#[test]
fn wide_120x40() {
    insta::assert_snapshot!(draw(&app_after(6), 120, 40));
}

#[test]
fn narrow_70x24_drops_sparklines() {
    let out = draw(&app_after(6), 70, 24);
    assert!(
        !out.contains(" util"),
        "no sparkline labels below 80 columns"
    );
    insta::assert_snapshot!(out);
}

#[test]
fn waiting_for_first_sample() {
    insta::assert_snapshot!(draw(&app_after(0), 70, 24));
}

#[test]
fn help_paused_filtered_selected() {
    let mut app = app_after(2);
    app.paused = true;
    app.view = GpuView::One(1);
    app.selected_pid = Some(52110);
    let plain = draw(&app, 90, 24);
    assert!(plain.contains("PAUSED"));
    assert!(plain.contains("gpu:1"));
    assert!(!plain.contains("GPU 0"));
    app.show_help = true;
    insta::assert_snapshot!(draw(&app, 90, 24));
}

#[test]
fn panels_scroll_when_they_dont_fit() {
    let mut app = app_after(3);
    // 70x14: room for one panel plus the process table.
    let first = draw(&app, 70, 14);
    assert!(first.contains("GPU 0") && !first.contains("GPU 1"));
    assert!(first.contains("1 more GPU(s)"));
    app.gpu_scroll = 1;
    let second = draw(&app, 70, 14);
    assert!(second.contains("GPU 1") && !second.contains("GPU 0"));
}

#[test]
fn renders_at_tiny_sizes_without_panicking() {
    let app = app_after(3);
    for (w, h) in [(1, 1), (10, 3), (20, 5), (79, 10), (80, 6), (200, 60)] {
        draw(&app, w, h);
    }
}

#[test]
fn colours_follow_thresholds() {
    use ratatui::style::Color;
    let mut app = app_after(3); // GPU 1 at 86°C (crit), 98% util (crit)
    app.color = true;
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| ui::render(f, &app)).unwrap();
    let buf = term.backend().buffer().clone();
    let find = |needle: &str| -> Color {
        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect();
            if let Some(col) = row.find(needle) {
                let x = row[..col].chars().count() as u16;
                return buf[(x, y)].fg;
            }
        }
        panic!("{needle} not found");
    };
    assert_eq!(find("86°C"), Color::Red);
    assert_eq!(find("58°C"), Color::Green);
    assert_eq!(find(" 98%"), Color::Red);
}

#[test]
fn firing_alerts_show_in_footer() {
    let mut app = app_after(3);
    app.alerts = vec![crate::sinks::alerts::Firing {
        rule: "hot".into(),
        gpu: 1,
        metric: "temperature_c",
        value: 86.0,
        since: UNIX_EPOCH,
    }];
    let out = draw(&app, 120, 40);
    let footer = out.lines().last().unwrap();
    assert!(footer.contains("⚠ hot (GPU 1: 86)"), "{footer}");
}
