//! Types panel (Prune): every type with its count and size; moving in it
//! filters the list

use crate::app::{App, FocusPanel};
use crate::format_size;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, List, ListItem, ListState},
};

/// Keep the start of `s` within `max` chars, marking the cut with a trailing `…`
pub(super) fn truncate_end(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let kept: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

pub fn render(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == FocusPanel::Side;
    let rows = app.prune.type_rows();
    let cursor = app.prune.type_cursor();
    let inner = (area.width as usize).saturating_sub(2);

    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let marker = if focused && i == cursor { "> " } else { "  " };
            let right = format!("{} · {}", row.count, format_size(row.size));
            // marker, name, a space, the right part
            let name_room = inner.saturating_sub(2 + 1 + right.chars().count());
            let name = truncate_end(row.name.as_deref().unwrap_or("All"), name_room);
            let style = if i == cursor {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(format!("{marker}{name:<name_room$} {right}")).style(style)
        })
        .collect();

    let border = if focused {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let list = List::new(items).block(
        Block::default()
            .title(" Types ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border)),
    );
    // Scrolls so that the current type stays visible when there are many
    let mut state = ListState::default().with_selected(Some(cursor));
    frame.render_stateful_widget(list, area, &mut state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_end() {
        assert_eq!(truncate_end("node_modules", 20), "node_modules");
        assert_eq!(truncate_end("Xcode DeviceSupport", 10), "Xcode Dev…");
    }
}
