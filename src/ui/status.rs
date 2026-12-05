//! Status panel: what the tool is showing, at the top of the side column

use super::popup::{group_thousands, truncate_left};
use super::{SPINNER_FRAMES, tilde_path};
use crate::app::{App, Tool};
use crate::format_size;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

/// Height of the panel: its lines plus borders
pub fn height(app: &App) -> u16 {
    lines(app, super::layout::SIDE_WIDTH).len() as u16 + 2
}

pub fn render(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::default()
        .title(" Status ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));
    frame.render_widget(Paragraph::new(lines(app, area.width)).block(block), area);
}

fn lines(app: &App, width: u16) -> Vec<Line<'static>> {
    match app.active_tool {
        Tool::Prune => prune_lines(app, width),
        Tool::Ports => ports_lines(app),
    }
}

fn label(text: &str) -> Span<'static> {
    Span::styled(format!(" {text}  "), Style::default().fg(Color::DarkGray))
}

fn value(text: String) -> Span<'static> {
    Span::styled(text, Style::default().fg(Color::White))
}

/// "● N · size · H hidden" (the list's selection marker), or "● none selected":
/// short enough for the side column even with big numbers
fn selected_line(count: usize, size: Option<u64>, hidden: usize) -> Line<'static> {
    if count == 0 {
        return Line::from(Span::styled(
            " ● none selected",
            Style::default().fg(Color::DarkGray),
        ));
    }
    let mut text = format!(" ● {count}");
    if let Some(size) = size {
        text.push_str(&format!(" · {}", format_size(size)));
    }
    if hidden > 0 {
        text.push_str(&format!(" · {hidden} hidden"));
    }
    Line::from(Span::styled(text, Style::default().fg(Color::Yellow)))
}

pub fn prune_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let prune = &app.prune;
    let room = (width as usize).saturating_sub(3);
    let root = prune
        .scan_params
        .as_ref()
        .map(|p| truncate_left(&tilde_path(&p.root), room))
        .unwrap_or_else(|| "—".into());

    let progress = if prune.scan_complete {
        let shown = prune.items.iter().filter(|i| prune.shows_size(i));
        let (count, size) = shown.fold((0, 0), |(n, s), i| (n + 1, s + i.size));
        Line::from(value(format!(" {count} items · {}", format_size(size))))
    } else {
        let spinner = SPINNER_FRAMES[(prune.scan_tick as usize) % SPINNER_FRAMES.len()];
        Line::from(Span::styled(
            format!(
                " {spinner} {} dirs · {} found",
                group_thousands(prune.dirs_scanned),
                prune.items.len()
            ),
            Style::default().fg(Color::Yellow),
        ))
    };

    let mut sort = prune.sort_mode.label().to_string();
    if prune.project_grouping {
        sort.push_str(" · projects");
    }

    vec![
        Line::from(value(format!(" {root}"))),
        progress,
        Line::from(vec![
            label("Sort"),
            Span::styled(sort, Style::default().fg(Color::Cyan)),
        ]),
        selected_line(
            prune.selected_count(),
            Some(prune.selected_size()),
            prune.hidden_selected_count(),
        ),
    ]
}

pub fn ports_lines(app: &App) -> Vec<Line<'static>> {
    let Some(ports) = &app.ports else {
        return vec![Line::from(value(" Ports not initialized".into()))];
    };
    let progress = if ports.scan_complete {
        Line::from(value(format!(" {} ports", ports.filtered_indices.len())))
    } else {
        let spinner = SPINNER_FRAMES[(ports.scan_tick as usize) % SPINNER_FRAMES.len()];
        Line::from(Span::styled(
            format!(" {spinner} Scanning…"),
            Style::default().fg(Color::Yellow),
        ))
    };
    let (dev, dev_color) = if ports.dev_filter_active {
        ("ON", Color::Green)
    } else {
        ("OFF", Color::DarkGray)
    };
    let mut lines = vec![
        progress,
        Line::from(vec![
            label("Sort"),
            Span::styled(ports.sort_mode.label(), Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            label("Dev filter"),
            Span::styled(dev, Style::default().fg(dev_color)),
        ]),
        selected_line(ports.selected_count(), None, ports.hidden_selected_count()),
    ];
    if let Some(err) = &ports.scan_error {
        lines.push(Line::from(Span::styled(
            format!(" ⚠ {err}"),
            Style::default().fg(Color::Red),
        )));
    }
    lines
}
