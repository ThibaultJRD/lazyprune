use crate::app::{App, FocusPanel};
use crate::ports::Protocol;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem},
};

/// Why the list is empty once the scan is over, and what to press about it
pub(crate) fn ports_empty_message(app: &App) -> Option<Vec<String>> {
    let ports = app.ports.as_ref()?;
    if !ports.scan_complete || !ports.filtered_indices.is_empty() {
        return None;
    }
    if let Some(err) = &ports.scan_error {
        return Some(vec!["Port scan failed".to_string(), err.clone()]);
    }
    let filtered =
        ports.dev_filter_active || ports.protocol_filter.is_some() || !ports.filter_text.is_empty();
    if !filtered {
        return Some(vec!["No listening port".to_string()]);
    }
    let mut lines = vec!["Nothing matches the filters".to_string()];
    if ports.dev_filter_active {
        lines.push("a  show all ports".to_string());
    }
    if ports.protocol_filter.is_some() {
        lines.push("h  pick another protocol".to_string());
    }
    if !ports.filter_text.is_empty() {
        lines.push("/  change the text filter".to_string());
    }
    Some(lines)
}

pub fn render(frame: &mut Frame, area: Rect, app: &mut App) {
    if app.ports.is_none() {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Ports ")
            .border_style(Style::default().fg(Color::DarkGray));
        frame.render_widget(block, area);
        return;
    }

    // Build list items from an immutable borrow first
    let (items, item_count) = {
        let ports = app.ports.as_ref().unwrap();
        let selected_pos = ports.list_state.selected();

        let items: Vec<ListItem> = ports
            .filtered_indices
            .iter()
            .enumerate()
            .map(|(pos, &idx)| {
                let info = &ports.items[idx];
                let is_selected = ports.selected.get(idx).copied().unwrap_or(false);
                let is_highlighted = selected_pos == Some(pos);

                let marker = if is_selected { "● " } else { "  " };
                let marker_style = if is_selected {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                };

                let proto_str = match info.protocol {
                    Protocol::Tcp => "TCP",
                    Protocol::Udp => "UDP",
                };

                let state_style = if info.state == "LISTEN" {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default().fg(Color::DarkGray)
                };

                let process_color = if is_highlighted {
                    Color::White
                } else {
                    Color::Gray
                };

                // Most useful first: on a narrow list, pid and state (both in
                // Details) get cut before the project
                let project = info.details.project.as_deref().unwrap_or("—");
                let line = Line::from(vec![
                    Span::styled(marker, marker_style),
                    Span::styled(
                        format!("{:>5}", info.port),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("  "),
                    Span::styled(
                        format!("{:<3}", proto_str),
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::raw("  "),
                    Span::styled(
                        format!("{:<16}", super::types::truncate_end(&info.process_name, 16)),
                        Style::default().fg(process_color),
                    ),
                    Span::raw("  "),
                    Span::styled(
                        format!("{:<20}", super::types::truncate_end(project, 20)),
                        Style::default().fg(Color::Magenta),
                    ),
                    Span::raw("  "),
                    Span::styled(
                        format!("{:>6}", info.pid),
                        Style::default().fg(Color::DarkGray),
                    ),
                    Span::raw("  "),
                    Span::styled(info.state.clone(), state_style),
                ]);

                ListItem::new(line)
            })
            .collect();

        let count = ports.filtered_indices.len();
        (items, count)
    };

    let title = format!(" Ports ({item_count}) ");
    let border_color = if app.focus == FocusPanel::List {
        Color::Cyan
    } else {
        Color::DarkGray
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(border_color));
    if let Some(message) = ports_empty_message(app) {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        super::render_empty_message(frame, inner, message);
        return;
    }

    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );

    frame.render_stateful_widget(list, area, &mut app.ports.as_mut().unwrap().list_state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::ports::{PortInfo, PortsState};

    fn ports_app(items: Vec<PortInfo>, dev_filter: bool) -> App {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        let mut ports = PortsState::new();
        ports.selected = vec![false; items.len()];
        ports.items = items;
        ports.dev_filter_active = dev_filter;
        ports.scan_complete = true;
        ports.apply_filter();
        app.ports = Some(ports);
        app
    }

    fn port(port: u16, project: Option<&str>) -> PortInfo {
        PortInfo {
            port,
            protocol: crate::ports::Protocol::Tcp,
            pid: 1,
            process_name: "node".into(),
            command: "node server.js".into(),
            user: "me".into(),
            state: "LISTEN".into(),
            connections: 0,
            details: crate::ports::ProcessDetails {
                project: project.map(String::from),
                ..Default::default()
            },
        }
    }

    #[test]
    fn test_ports_list_shows_project() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = ports_app(
            vec![port(3000, Some("middlewr/frontend")), port(8080, None)],
            false,
        );
        let mut terminal = Terminal::new(TestBackend::new(90, 6)).unwrap();
        terminal.draw(|f| render(f, f.area(), &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..6)
            .map(|y| (0..90).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let row = |p: &str| rows.iter().find(|r| r.contains(p)).unwrap().clone();
        assert!(row("3000").contains("middlewr/frontend"));
        assert!(row("8080").contains("—"));
    }

    #[test]
    fn test_project_stays_visible_when_the_list_is_narrow() {
        use ratatui::{Terminal, backend::TestBackend};
        // 50 columns: about the list's width in a 120-column terminal
        let mut app = ports_app(vec![port(3000, Some("middlewr/frontend"))], false);
        let mut terminal = Terminal::new(TestBackend::new(50, 4)).unwrap();
        terminal.draw(|f| render(f, f.area(), &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let row: String = (0..50).map(|x| buf[(x, 1)].symbol()).collect();
        assert!(row.contains("middlewr/front"), "{row}");
    }

    #[test]
    fn test_ports_empty_message_shows_scan_error() {
        let mut app = ports_app(vec![], false);
        app.ports.as_mut().unwrap().scan_error = Some("lsof failed: not found".into());
        assert_eq!(
            ports_empty_message(&app),
            Some(vec![
                "Port scan failed".to_string(),
                "lsof failed: not found".to_string(),
            ])
        );
    }

    #[test]
    fn test_ports_empty_messages() {
        let app = ports_app(vec![], false);
        assert_eq!(
            ports_empty_message(&app),
            Some(vec!["No listening port".to_string()])
        );
        let app = ports_app(vec![], true);
        assert_eq!(
            ports_empty_message(&app),
            Some(vec![
                "Nothing matches the filters".to_string(),
                "a  show all ports".to_string(),
            ])
        );
    }
}
