use crate::app::{App, FocusPanel};
use crate::ports::Protocol;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let border_color = if app.focus == FocusPanel::Details {
        Color::Cyan
    } else {
        Color::DarkGray
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Details ")
        .border_style(Style::default().fg(border_color));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    let ports = match app.ports.as_ref() {
        Some(p) => p,
        None => {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    "  No ports data",
                    Style::default().fg(Color::DarkGray),
                )),
                inner,
            );
            return;
        }
    };

    let item = match ports.current_item() {
        Some(item) => item,
        None => {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    "  No item selected",
                    Style::default().fg(Color::DarkGray),
                )),
                inner,
            );
            return;
        }
    };

    let proto_str = match item.protocol {
        Protocol::Tcp => "TCP",
        Protocol::Udp => "UDP",
    };

    let state_color = if item.state == "LISTEN" {
        Color::Green
    } else {
        Color::White
    };

    let lines = vec![
        Line::from(vec![
            Span::styled("  Port:         ", Style::default().fg(Color::DarkGray)),
            Span::styled(item.port.to_string(), Style::default().fg(Color::Yellow)),
        ]),
        Line::from(vec![
            Span::styled("  Protocol:     ", Style::default().fg(Color::DarkGray)),
            Span::styled(proto_str, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("  State:        ", Style::default().fg(Color::DarkGray)),
            Span::styled(&item.state, Style::default().fg(state_color)),
        ]),
        Line::from(vec![
            Span::styled("  PID:          ", Style::default().fg(Color::DarkGray)),
            Span::styled(item.pid.to_string(), Style::default().fg(Color::White)),
        ]),
        Line::from(vec![
            Span::styled("  Process:      ", Style::default().fg(Color::DarkGray)),
            Span::styled(&item.process_name, Style::default().fg(Color::White)),
        ]),
        Line::from(vec![
            Span::styled("  Command:      ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                if item.command.is_empty() {
                    "—".to_string()
                } else {
                    item.command.clone()
                },
                Style::default().fg(Color::White),
            ),
        ]),
        detail_line(
            "Directory",
            item.details.cwd.as_deref().map(super::tilde_path),
        ),
        detail_line("Uptime", item.details.uptime.map(crate::format_duration)),
        detail_line("Memory", item.details.memory.map(crate::format_size)),
        Line::from(vec![
            Span::styled("  User:         ", Style::default().fg(Color::DarkGray)),
            Span::styled(&item.user, Style::default().fg(Color::White)),
        ]),
        Line::from(vec![
            Span::styled("  Connections:  ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                item.connections.to_string(),
                Style::default().fg(Color::White),
            ),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines), inner);
}

/// "  Label:        value", or "—" when the system didn't tell
fn detail_line(label: &str, value: Option<String>) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {:<14}", format!("{label}:")),
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(
            value.unwrap_or_else(|| "—".to_string()),
            Style::default().fg(Color::White),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::ports::{PortInfo, PortsState, ProcessDetails};
    use std::time::Duration;

    fn details_screen(details: ProcessDetails) -> String {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        let mut ports = PortsState::new();
        ports.items = vec![PortInfo {
            port: 3000,
            protocol: Protocol::Tcp,
            pid: 1,
            process_name: "node".into(),
            command: "node server.js".into(),
            user: "me".into(),
            state: "LISTEN".into(),
            connections: 0,
            details,
        }];
        ports.selected = vec![false];
        ports.apply_filter();
        app.ports = Some(ports);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 16)).unwrap();
        terminal.draw(|f| render(f, f.area(), &app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn test_ports_details_show_directory_uptime_memory() {
        let home = dirs::home_dir().unwrap();
        let screen = details_screen(ProcessDetails {
            cwd: Some(home.join("x")),
            project: Some("x".into()),
            uptime: Some(Duration::from_secs(2 * 3600)),
            memory: Some(512 * 1024 * 1024),
        });
        assert!(screen.contains("~/x"));
        assert!(screen.contains("2h"));
        assert!(screen.contains("512.0 MB"));

        let screen = details_screen(ProcessDetails::default());
        assert_eq!(screen.matches('—').count(), 3, "directory, uptime, memory");
    }
}
