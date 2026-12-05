//! Filters panel (Ports): protocol and dev ports filters; moving to a
//! protocol filters the list, the dev ports line toggles with Space/Enter

use crate::app::{App, FocusPanel};
use crate::ports::{PortsState, Protocol};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph},
};

pub fn render(frame: &mut Frame, app: &App, area: Rect) {
    let Some(ports) = app.ports.as_ref() else {
        return;
    };
    let focused = app.focus == FocusPanel::Side;
    let marker = |line: usize| {
        if focused && ports.filters_cursor == line {
            "> "
        } else {
            "  "
        }
    };
    let current = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let other = Style::default().fg(Color::White);

    let protocols = [
        ("All protocols", None),
        ("TCP", Some(Protocol::Tcp)),
        ("UDP", Some(Protocol::Udp)),
    ];
    let mut lines: Vec<Line> = protocols
        .iter()
        .enumerate()
        .map(|(i, (label, protocol))| {
            let style = if ports.protocol_filter == *protocol {
                current
            } else {
                other
            };
            Line::styled(format!("{}{label}", marker(i)), style)
        })
        .collect();
    let inner = (area.width as usize).saturating_sub(4);
    lines.push(Line::styled(
        format!("  {}", "─".repeat(inner)),
        Style::default().fg(Color::DarkGray),
    ));
    let check = if ports.dev_filter_active { "x" } else { " " };
    let dev_style = if ports.dev_filter_active {
        current
    } else {
        other
    };
    lines.push(Line::styled(
        format!(
            "{}[{check}] Dev ports only",
            marker(PortsState::FILTERS_DEV_LINE)
        ),
        dev_style,
    ));

    let border = if focused {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let block = Block::default()
        .title(" Filters ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
