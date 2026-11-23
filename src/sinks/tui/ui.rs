//! Rendering. Pure function of [`App`] state, so it can be snapshot-tested against
//! ratatui's `TestBackend`.

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Row, Table, TableState};

use super::app::{App, GpuView};
use super::widgets::{Level, bar, level, sparkline, throttle_short, truncate};
use crate::model::GpuSample;
use crate::render::human_bytes;

/// Rows per GPU panel, borders included.
pub const PANEL_HEIGHT: u16 = 6;
/// Below this width, sparklines are dropped.
pub const NARROW_WIDTH: u16 = 80;
/// Rows kept for the process table (header + 3) before GPU panels get the rest.
const MIN_PROC_ROWS: u16 = 4;
const LEFT_COLUMN: u16 = 50;
const BAR_WIDTH: usize = 20;
const SPARK_WIDTH: usize = crate::sinks::tui::app::HISTORY_LEN;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn render(f: &mut Frame, app: &App) {
    let area = f.area();
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);

    render_header(f, header, app);
    render_footer(f, footer, app);

    if app.snapshot.is_none() {
        f.render_widget(Paragraph::new(" Waiting for first sample…"), body);
    } else {
        render_body(f, body, app);
    }

    if app.show_help {
        render_help(f, area, app);
    }
}

fn fg(app: &App, color: Color) -> Style {
    if app.color {
        Style::new().fg(color)
    } else {
        Style::new()
    }
}

fn level_style(app: &App, l: Level) -> Style {
    match l {
        Level::Ok => fg(app, Color::Green),
        Level::Warn => fg(app, Color::Yellow),
        Level::Crit => fg(app, Color::Red).add_modifier(Modifier::BOLD),
    }
}

fn render_header(f: &mut Frame, area: Rect, app: &App) {
    let first = app.devices.first();
    let mut left = vec![
        Span::styled(" vramble", Style::new().add_modifier(Modifier::BOLD)),
        Span::raw(format!("  host: {}", app.host)),
    ];
    if let Some(d) = first {
        left.push(Span::raw(format!(
            "  driver {}  CUDA {}",
            d.driver_version,
            d.cuda_version.as_deref().unwrap_or("-")
        )));
    }

    let time = app
        .snapshot
        .as_ref()
        .and_then(|s| jiff::Timestamp::try_from(s.ts).ok())
        .map_or_else(
            || "--:--:--".to_owned(),
            |ts| {
                ts.to_zoned_datetime(app.tz.clone())
                    .strftime("%H:%M:%S")
                    .to_string()
            },
        );
    let mut right = Vec::new();
    if app.paused {
        right.push(Span::styled(
            "PAUSED  ",
            fg(app, Color::Yellow).add_modifier(Modifier::BOLD),
        ));
    }
    right.push(Span::raw(format!(
        "{time}  {} ",
        crate::duration::format(app.interval)
    )));
    let right = Line::from(right);

    let [l, r] = Layout::horizontal([Constraint::Min(0), Constraint::Length(right.width() as u16)])
        .areas(area);
    f.render_widget(Paragraph::new(Line::from(left)), l);
    f.render_widget(Paragraph::new(right), r);
}

fn render_footer(f: &mut Frame, area: Rect, app: &App) {
    let gpu = match app.view {
        GpuView::All => "all".to_owned(),
        GpuView::One(i) => i.to_string(),
    };
    let key = |k: &str| Span::styled(k.to_owned(), Style::new().add_modifier(Modifier::BOLD));
    let hints = Line::from(vec![
        Span::raw(" "),
        key("q"),
        Span::raw(" quit  "),
        key("↑↓"),
        Span::raw(" select  "),
        key("s"),
        Span::raw(format!(" sort:{}  ", app.sort.label())),
        key("p"),
        Span::raw(if app.paused { " resume  " } else { " pause  " }),
        key("g"),
        Span::raw(format!(" gpu:{gpu}  ")),
        key("?"),
        Span::raw(" help"),
    ]);
    let hints_w = hints.width() as u16;
    let [l, r] = Layout::horizontal([Constraint::Length(hints_w), Constraint::Min(0)]).areas(area);
    f.render_widget(Paragraph::new(hints), l);
    if !app.alerts.is_empty() {
        let text: Vec<String> = app
            .alerts
            .iter()
            .map(|a| {
                format!(
                    "{} (GPU {}: {})",
                    a.rule,
                    a.gpu,
                    crate::sinks::alerts::fmt_value(a.value)
                )
            })
            .collect();
        let width = r.width.saturating_sub(1) as usize;
        let text = truncate(&format!("⚠ {}", text.join(", ")), width);
        f.render_widget(
            Paragraph::new(Span::styled(
                text,
                fg(app, Color::Red).add_modifier(Modifier::BOLD),
            ))
            .alignment(ratatui::layout::Alignment::Right),
            r,
        );
    } else if let Some(status) = app.status() {
        let width = r.width.saturating_sub(1) as usize;
        let text = truncate(&status, width);
        f.render_widget(
            Paragraph::new(Span::styled(text, fg(app, Color::Yellow)))
                .alignment(ratatui::layout::Alignment::Right),
            r,
        );
    }
}

fn render_body(f: &mut Frame, area: Rect, app: &App) {
    let gpus = app.visible_gpus();
    let fit = usize::from((area.height.saturating_sub(MIN_PROC_ROWS) / PANEL_HEIGHT).max(1));
    let scroll = app.gpu_scroll.min(gpus.len().saturating_sub(fit));
    let shown: Vec<&GpuSample> = gpus.iter().skip(scroll).take(fit).copied().collect();
    let hidden_above = scroll;
    let hidden_below = gpus.len().saturating_sub(scroll + shown.len());

    let panels_h = (shown.len() as u16 * PANEL_HEIGHT).min(area.height);
    let [panels, procs] =
        Layout::vertical([Constraint::Length(panels_h), Constraint::Min(0)]).areas(area);

    for (i, g) in shown.iter().enumerate() {
        let rect = Rect {
            y: panels.y + i as u16 * PANEL_HEIGHT,
            height: PANEL_HEIGHT,
            ..panels
        }
        .intersection(panels);
        let more = if i + 1 == shown.len() && (hidden_above + hidden_below) > 0 {
            Some(format!(
                " {} more GPU(s) · PgUp/PgDn ",
                hidden_above + hidden_below
            ))
        } else {
            None
        };
        render_gpu(f, rect, app, g, more);
    }
    render_procs(f, procs, app);
}

fn render_gpu(f: &mut Frame, area: Rect, app: &App, g: &GpuSample, more: Option<String>) {
    let name = app.device(g.index).map_or("?", |d| d.name.as_str());
    let mut block = Block::bordered().title(format!(" GPU {}  {name} ", g.index));
    if let Some(m) = more {
        block = block.title_bottom(Line::from(m).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let wide = area.width >= NARROW_WIDTH;
    let left_w = if wide {
        LEFT_COLUMN.min(inner.width)
    } else {
        inner.width
    };
    let [left, right] =
        Layout::horizontal([Constraint::Length(left_w), Constraint::Min(0)]).areas(inner);

    let t = &app.thresholds;
    let mut lines = Vec::with_capacity(4);

    // Util
    lines.push(match g.util_gpu_pct {
        Some(u) => {
            let st = level_style(app, level(f64::from(u), t.util_warn, t.util_crit));
            let (full, empty) = bar(f64::from(u) / 100.0, BAR_WIDTH);
            Line::from(vec![
                Span::raw("Util  "),
                Span::styled(full, st),
                Span::styled(empty, fg(app, Color::DarkGray)),
                Span::styled(format!("  {u:>3}%"), st),
            ])
        }
        None => Line::raw("Util  -"),
    });

    // VRAM
    let ratio = g.mem_used_ratio();
    let st = level_style(app, level(ratio * 100.0, t.mem_warn, t.mem_crit));
    let (full, empty) = bar(ratio, BAR_WIDTH);
    lines.push(Line::from(vec![
        Span::raw("VRAM  "),
        Span::styled(full, st),
        Span::styled(empty, fg(app, Color::DarkGray)),
        Span::raw(format!(
            "  {:.1} / {:.1} GiB",
            g.mem_used_bytes as f64 / GIB,
            g.mem_total_bytes as f64 / GIB
        )),
    ]));

    // Temp, power, fan
    let temp = match g.temperature_c {
        Some(c) => Span::styled(
            format!("{c}°C"),
            level_style(app, level(f64::from(c), t.temp_warn, t.temp_crit)),
        ),
        None => Span::raw("-"),
    };
    let power = match (g.power_w, g.power_limit_w) {
        (Some(p), Some(l)) => format!("{p:.0} / {l:.0} W"),
        (Some(p), None) => format!("{p:.0} W"),
        _ => "-".to_owned(),
    };
    let fan = g
        .fan_pct
        .map_or_else(|| "-".to_owned(), |v| format!("{v}%"));
    lines.push(Line::from(vec![
        Span::raw("Temp  "),
        temp,
        Span::raw(format!("   Power {power}   Fan {fan}")),
    ]));

    // Clocks, pstate, throttling
    let sm = g
        .clock_sm_mhz
        .map_or_else(|| "-".to_owned(), |v| format!("{v} MHz"));
    let pstate = g
        .pstate
        .map_or_else(|| "P?".to_owned(), |p| format!("P{p}"));
    let throttle = throttle_short(&g.throttle_reasons);
    let throttle_style = if matches!(throttle.as_str(), "none" | "idle") {
        Style::new()
    } else {
        fg(app, Color::Yellow)
    };
    let prefix = format!("SM {sm}   {pstate}   Throttle: ");
    let room = usize::from(left.width).saturating_sub(prefix.chars().count());
    lines.push(Line::from(vec![
        Span::raw(prefix),
        Span::styled(truncate(&throttle, room), throttle_style),
    ]));

    f.render_widget(Paragraph::new(lines), left);

    if wide && right.width > 8 {
        let width = usize::from(right.width - 7).min(SPARK_WIDTH);
        let spark_style = fg(app, Color::Cyan);
        let h = app.history.get(&g.index);
        let empty = std::collections::VecDeque::new();
        let series = |sel: fn(&super::app::History) -> &std::collections::VecDeque<f64>| {
            h.map_or(&empty, sel)
        };
        let power_hi = g
            .power_limit_w
            .unwrap_or_else(|| series(|h| &h.power).iter().copied().fold(1.0, f64::max));
        let rows = [
            ("util", sparkline(series(|h| &h.util), 0.0, 100.0, width)),
            ("vram", sparkline(series(|h| &h.vram), 0.0, 100.0, width)),
            ("temp", sparkline(series(|h| &h.temp), 0.0, 100.0, width)),
            (
                "power",
                sparkline(series(|h| &h.power), 0.0, power_hi, width),
            ),
        ];
        let lines: Vec<Line> = rows
            .into_iter()
            .map(|(label, s)| {
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled(s, spark_style),
                    Span::styled(format!(" {label}"), fg(app, Color::DarkGray)),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), right);
    }
}

fn render_procs(f: &mut Frame, area: Rect, app: &App) {
    if area.height == 0 {
        return;
    }
    let area = Rect {
        x: area.x + 1,
        width: area.width.saturating_sub(1),
        ..area
    };
    let header = Row::new(["PID", "GPU", "MEM", "TYPE", "NAME"])
        .style(Style::new().add_modifier(Modifier::BOLD));
    let rows = app.processes();
    let widths = [
        Constraint::Length(8),
        Constraint::Length(4),
        Constraint::Length(8),
        Constraint::Length(5),
        Constraint::Fill(1),
    ];
    if rows.is_empty() {
        let table = Table::new(
            [Row::new(["", "", "", "", "No GPU processes reported"])],
            widths,
        )
        .header(header);
        f.render_widget(table, area);
        return;
    }
    let selected = app
        .selected_pid
        .and_then(|pid| rows.iter().position(|r| r.proc.pid == pid));
    let body: Vec<Row> = rows
        .iter()
        .map(|r| {
            Row::new([
                r.proc.pid.to_string(),
                r.gpu.to_string(),
                r.proc
                    .used_mem_bytes
                    .map_or_else(|| "-".to_owned(), human_bytes),
                r.proc.kind.short().to_owned(),
                r.proc.name.clone(),
            ])
        })
        .collect();
    let table = Table::new(body, widths)
        .header(header)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = TableState::default().with_selected(selected);
    f.render_stateful_widget(table, area, &mut state);
}

fn render_help(f: &mut Frame, area: Rect, app: &App) {
    let keys = [
        ("q / Ctrl-C", "quit"),
        ("↑ ↓ / k j", "select process"),
        ("Esc", "clear selection"),
        ("s", "cycle sort: mem, pid, gpu"),
        ("p", "pause / resume"),
        ("g", "cycle GPU filter"),
        ("PgUp PgDn", "scroll GPU panels"),
        ("?", "toggle this help"),
    ];
    let mut lines: Vec<Line> = keys
        .iter()
        .map(|(k, d)| {
            Line::from(vec![
                Span::styled(
                    format!(" {k:<12}"),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                Span::raw(*d),
            ])
        })
        .collect();
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        " press any key to close",
        fg(app, Color::DarkGray),
    ));

    let w = 44.min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let [col] = Layout::horizontal([Constraint::Length(w)])
        .flex(Flex::Center)
        .areas(area);
    let [popup] = Layout::vertical([Constraint::Length(h)])
        .flex(Flex::Center)
        .areas(col);
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" Help ")),
        popup,
    );
}
