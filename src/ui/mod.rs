pub mod details;
pub mod filters;
pub mod layout;
pub mod list;
pub mod popup;
pub mod ports_details;
pub mod ports_list;
pub mod status;
pub mod types;

pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Display `path` with the home dir replaced by `~`, compared by components
/// so that /home/alice2 is not shown as inside /home/alice.
pub fn tilde_path(path: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => "~".to_string(),
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

use crate::app::{App, AppMode, FocusPanel, Tool};
use crate::format_size;
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

pub fn render(frame: &mut Frame, app: &mut App) {
    let layout = layout::build(frame.area(), app.focus, status::height(app));

    render_tab_bar(frame, app, layout.tab_bar);
    if let Some(area) = layout.status {
        status::render(frame, app, area);
    }
    if let Some(area) = layout.side {
        match app.active_tool {
            Tool::Prune => types::render(frame, app, area),
            Tool::Ports => filters::render(frame, app, area),
        }
    }

    match app.active_tool {
        Tool::Prune => {
            if let Some(area) = layout.list {
                list::render(frame, app, area);
            }
            if let Some(area) = layout.details {
                details::render(frame, app, area);
            }
        }
        Tool::Ports => {
            if let Some(area) = layout.list {
                ports_list::render(frame, area, app);
            }
            if let Some(area) = layout.details {
                ports_details::render(frame, area, app);
            }
        }
    }

    render_footer(frame, app, layout.footer);

    // Overlays
    match app.mode {
        AppMode::Confirm => match app.active_tool {
            Tool::Prune => popup::render_confirm(frame, app),
            Tool::Ports => popup::render_kill_confirm(frame, app),
        },
        AppMode::Processing => match app.active_tool {
            Tool::Prune => popup::render_processing(frame, app),
            Tool::Ports => popup::render_killing(frame, app),
        },
        AppMode::Help => popup::render_help(frame, app),
        AppMode::Errors => popup::render_errors(frame, app),
        _ => {}
    }
}

fn render_tab_bar(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let active_style = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let inactive_style = Style::default().fg(Color::DarkGray);
    let indicator = Span::styled("● ", active_style);
    let no_indicator = Span::styled("  ", inactive_style);

    let (prune_indicator, prune_style, ports_indicator, ports_style) = match app.active_tool {
        Tool::Prune => (
            indicator.clone(),
            active_style,
            no_indicator,
            inactive_style,
        ),
        Tool::Ports => (no_indicator, inactive_style, indicator, active_style),
    };

    let spans = vec![
        Span::raw(" "),
        prune_indicator,
        Span::styled("Prune", prune_style),
        Span::styled("  │  ", Style::default().fg(Color::DarkGray)),
        ports_indicator,
        Span::styled("Ports", ports_style),
        Span::styled("     ", Style::default()),
        Span::styled("Tab/1/2: switch", Style::default().fg(Color::DarkGray)),
    ];

    // The status only shows when it fits next to the tabs, which matter more
    let tabs_width: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let status =
        tab_bar_status(app).filter(|s| tabs_width + s.chars().count() < area.width as usize);
    let Some(status) = status else {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    };
    let status_width = status.chars().count() as u16 + 1;
    let [left, right] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(status_width)]).areas(area);
    frame.render_widget(Paragraph::new(Line::from(spans)), left);
    frame.render_widget(
        Paragraph::new(Span::styled(status, Style::default().fg(Color::DarkGray)))
            .alignment(ratatui::layout::Alignment::Right),
        right,
    );
}

/// Space freed this session and free disk space, when known
fn tab_bar_status(app: &App) -> Option<String> {
    let mut parts = Vec::new();
    if app.prune.total_deleted > 0 {
        parts.push(format!("Freed {}", format_size(app.prune.total_deleted)));
    }
    if let Some(free) = app.prune.disk_free {
        parts.push(format!("{} free", format_size(free)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A short message centered in an empty panel (dark gray)
pub(crate) fn render_empty_message(
    frame: &mut Frame,
    area: ratatui::layout::Rect,
    lines: Vec<String>,
) {
    let top = area.height.saturating_sub(lines.len() as u16) / 2;
    let [_, area] = Layout::vertical([Constraint::Length(top), Constraint::Fill(1)]).areas(area);
    let lines: Vec<Line> = lines
        .into_iter()
        .map(|l| Line::styled(l, Style::default().fg(Color::DarkGray)))
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
        area,
    );
}

/// Keys of the focused panel, shown in the footer: (key, action)
fn footer_hints(app: &App) -> Vec<(&'static str, &'static str)> {
    match (app.active_tool, app.focus) {
        (Tool::Prune, FocusPanel::Side) => vec![
            ("j/k", "type"),
            ("space", "select type"),
            ("d", "delete"),
            ("l", "items"),
            ("s", "sort"),
            ("a", "small"),
            ("/", "filter"),
            ("p", "projects"),
            ("r", "rescan"),
            ("?", "help"),
        ],
        // Most used first: what doesn't fit is dropped, "? help" always stays
        (Tool::Prune, FocusPanel::List) => vec![
            ("space", "select"),
            ("d", "delete"),
            ("h", "types"),
            ("l", "details"),
            ("/", "filter"),
            ("s", "sort"),
            ("a", "small"),
            ("p", "projects"),
            ("r", "rescan"),
            ("o", "open"),
            ("?", "help"),
        ],
        (Tool::Prune, FocusPanel::Details) => vec![
            ("j/k", "scroll"),
            ("y", "copy path"),
            ("o", "open"),
            ("h", "back"),
            ("?", "help"),
        ],
        (Tool::Ports, FocusPanel::Side) => vec![
            ("j/k", "filter"),
            ("space", "select / toggle"),
            ("d", "kill"),
            ("l", "ports"),
            ("s", "sort"),
            ("a", "dev ports"),
            ("/", "filter"),
            ("r", "refresh"),
            ("?", "help"),
        ],
        (Tool::Ports, FocusPanel::List) => vec![
            ("space", "select"),
            ("d", "kill"),
            ("h", "filters"),
            ("l", "details"),
            ("/", "filter"),
            ("s", "sort"),
            ("a", "dev ports"),
            ("r", "refresh"),
            ("o", "open"),
            ("?", "help"),
        ],
        (Tool::Ports, FocusPanel::Details) => vec![("o", "open"), ("h", "back"), ("?", "help")],
    }
}

/// One line: the text filter being typed, or the focused panel's keys
fn render_footer(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let line = if app.mode == AppMode::Filter {
        let text = match app.active_tool {
            Tool::Prune => app.prune.filter_text.as_str(),
            Tool::Ports => app.ports.as_ref().map_or("", |p| p.filter_text.as_str()),
        };
        Line::from(vec![
            Span::styled(" /", Style::default().fg(Color::Cyan)),
            Span::raw(text),
            Span::styled("\u{2588}", Style::default().fg(Color::White)),
            Span::styled(
                "  (Enter: apply, Esc: cancel)",
                Style::default().fg(Color::DarkGray),
            ),
        ])
    } else {
        // Whole hints only, in order, as long as they fit; the last one ("? help")
        // is always kept
        let hint_width = |(key, action): &(&str, &str)| key.chars().count() + action.len() + 3;
        let mut hints = footer_hints(app);
        let last = hints.pop();
        let room = (area.width as usize).saturating_sub(1 + last.as_ref().map_or(0, hint_width));
        let mut used = 0;
        let mut spans = vec![Span::raw(" ")];
        let fitting = hints.into_iter().take_while(|hint| {
            used += hint_width(hint);
            used <= room
        });
        for (key, action) in fitting.chain(last) {
            spans.push(Span::styled(key, Style::default().fg(Color::Cyan)));
            spans.push(Span::styled(
                format!(" {action}  "),
                Style::default().fg(Color::DarkGray),
            ));
        }
        Line::from(spans)
    };
    frame.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use crate::app::{App, Tool};
    use crate::config::Config;
    use crate::ports::PortsState;
    use ratatui::{Terminal, backend::TestBackend};

    const GIB: u64 = 1 << 30;

    /// Screen text of the prune view at the given width
    fn render_prune(app: &mut App, width: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 20)).unwrap();
        terminal.draw(|f| super::render(f, app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    fn prune_app() -> App {
        let (_tx, rx) = std::sync::mpsc::channel();
        App::new(rx, Config::load(None).unwrap())
    }

    #[test]
    fn test_list_title_tells_small_items_are_hidden() {
        let mut app = prune_app();
        let mib = 1024 * 1024;
        app.prune.min_size = 10 * mib;
        app.prune.items = vec![
            crate::scanner::ScanResult {
                path: "/a/node_modules".into(),
                target_name: "node_modules".into(),
                size: 20 * mib,
                shared_size: 0,
                last_modified: None,
                file_count: 1,
                git_root: None,
            },
            crate::scanner::ScanResult {
                path: "/a/dist".into(),
                target_name: "dist".into(),
                size: 1024,
                shared_size: 0,
                last_modified: None,
                file_count: 1,
                git_root: None,
            },
        ];
        app.prune.selected = vec![false; 2];
        app.prune.available_types = vec!["node_modules".into(), "dist".into()];
        app.prune.scan_complete = true;
        app.prune.apply_filter();

        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("1 items · 1 under 10.0 MB hidden (a)"));
        assert!(!screen.contains("dist:"));

        app.prune.toggle_show_small();
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("2 items"));
        assert!(!screen.contains("hidden"));
    }

    #[test]
    fn test_tab_bar_shows_freed_and_free_space() {
        let mut app = prune_app();
        app.prune.total_deleted = GIB;
        app.prune.disk_free = Some(2 * GIB);
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("Freed 1.0 GB · 2.0 GB free"));
    }

    #[test]
    fn test_tab_bar_hides_freed_until_something_is_deleted() {
        let mut app = prune_app();
        app.prune.disk_free = Some(2 * GIB);
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("2.0 GB free"));
        assert!(!screen.contains("Freed"));
    }

    #[test]
    fn test_tab_bar_keeps_tabs_over_status_when_narrow() {
        let mut app = prune_app();
        app.prune.total_deleted = GIB;
        app.prune.disk_free = Some(2 * GIB);
        let screen = render_prune(&mut app, 60);
        assert!(screen.contains("Tab/1/2: switch"));
        assert!(!screen.contains("free"));
    }

    #[test]
    fn test_tab_bar_without_disk_info_renders_on_narrow_terminal() {
        let mut app = prune_app();
        let screen = render_prune(&mut app, 30);
        assert!(!screen.contains("free"));
        // A status wider than the space left must not break rendering
        app.prune.total_deleted = GIB;
        app.prune.disk_free = Some(2 * GIB);
        render_prune(&mut app, 30);
    }

    fn item(path: &str, name: &str, size: u64) -> crate::scanner::ScanResult {
        crate::scanner::ScanResult {
            path: path.into(),
            target_name: name.into(),
            size,
            shared_size: 0,
            last_modified: None,
            file_count: 1,
            git_root: None,
        }
    }

    /// Prune app with a node_modules (100 B) and a dist (300 B), scan complete
    fn prune_app_with_items() -> App {
        let mut app = prune_app();
        app.prune.items = vec![
            item("/a/node_modules", "node_modules", 100),
            item("/b/dist", "dist", 300),
        ];
        app.prune.selected = vec![false; 2];
        app.prune.scan_complete = true;
        app.prune.apply_filter();
        app
    }

    #[test]
    fn test_prune_status_and_types_panels() {
        let mut app = prune_app_with_items();
        let screen = render_prune(&mut app, 120);
        for text in [
            "Status",
            "Types",
            "All",
            "dist",
            "Sort  Size ↓",
            "● none selected",
        ] {
            assert!(screen.contains(text), "{text}");
        }
    }

    #[test]
    fn test_status_tells_hidden_selections() {
        let mut app = prune_app_with_items();
        app.prune.selected[0] = true;
        app.prune.filter_text = "/b/".into();
        app.prune.apply_filter();
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("● 1 · 100 B · 1 hidden"));
    }

    #[test]
    fn test_ports_status_shows_scan_error() {
        let mut app = prune_app();
        let mut ports = PortsState::new();
        ports.scan_complete = true;
        ports.scan_error = Some("lsof failed: not found".into());
        app.ports = Some(ports);
        app.active_tool = Tool::Ports;
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("Status"));
        assert!(screen.contains("lsof failed: not found"));

        app.ports.as_mut().unwrap().scan_complete = false;
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("Scanning"));
    }

    #[test]
    fn test_ports_filters_panel_renders() {
        let mut app = prune_app();
        let mut ports = PortsState::new();
        ports.scan_complete = true;
        ports.dev_filter_active = true;
        app.ports = Some(ports);
        app.active_tool = Tool::Ports;
        let screen = render_prune(&mut app, 120);
        for text in [
            "Filters",
            "All protocols",
            "TCP",
            "UDP",
            "[x] Dev ports only",
        ] {
            assert!(screen.contains(text), "{text}");
        }
    }

    #[test]
    fn test_footer_keeps_navigation_and_help_when_narrow() {
        let mut app = prune_app_with_items();
        let screen = render_prune(&mut app, 80);
        // The last row: one char per cell here
        let chars: Vec<char> = screen.chars().collect();
        let footer: String = chars[chars.len() - 80..].iter().collect();
        assert!(footer.contains("? help"), "{footer}");
        assert!(footer.contains("h types"), "{footer}");
        assert!(footer.contains("l details"), "{footer}");
    }

    #[test]
    fn test_footer_follows_focus() {
        let mut app = prune_app_with_items();
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("d delete"));
        app.focus = crate::app::FocusPanel::Side;
        let screen = render_prune(&mut app, 120);
        assert!(screen.contains("j/k type"));
        assert!(screen.contains("space select type"));
    }

    #[test]
    fn test_narrow_layouts() {
        use crate::app::FocusPanel;
        let mut app = prune_app_with_items();
        // 70-99: details takes the list's place when focused
        app.focus = FocusPanel::Details;
        let screen = render_prune(&mut app, 80);
        assert!(screen.contains("Details"));
        assert!(!screen.contains("┌ 2 items"), "list hidden");
        assert!(screen.contains("Types"));
        // < 70: only the focused panel
        app.focus = FocusPanel::Side;
        let screen = render_prune(&mut app, 60);
        assert!(screen.contains("Types"));
        assert!(!screen.contains("Details"));
        app.focus = FocusPanel::List;
        let screen = render_prune(&mut app, 60);
        assert!(screen.contains("┌ 2 items"));
        assert!(!screen.contains("Types"));
    }
}
