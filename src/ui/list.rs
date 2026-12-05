use std::time::SystemTime;

use crate::app::{App, Row};
use crate::{format_duration, format_size};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem},
};

/// Shorten a path to show ~/ prefix and last 2-3 components.
/// e.g. /home/alice/projects/old-project -> ~/projects/old-project
fn shorten_path(path: Option<&std::path::Path>) -> String {
    let path = match path {
        Some(p) => p,
        None => return "?".to_string(),
    };

    let shortened = super::tilde_path(path);

    // If still too long, keep the leading ~ or / + last 2 components
    let parts: Vec<&str> = shortened.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() > 4 {
        let lead = if shortened.starts_with('~') {
            "~/"
        } else if shortened.starts_with('/') {
            "/"
        } else {
            ""
        };
        let tail = &parts[parts.len() - 2..];
        format!("{lead}…/{}", tail.join("/"))
    } else {
        shortened
    }
}

/// Why the list is empty once the scan is over, and what to press about it
pub(crate) fn prune_empty_message(app: &App) -> Option<Vec<String>> {
    let prune = &app.prune;
    if !prune.scan_complete || !prune.rows.is_empty() {
        return None;
    }
    if prune.items.is_empty() {
        let root = prune
            .scan_params
            .as_ref()
            .map_or_else(|| "here".to_string(), |p| super::tilde_path(&p.root));
        return Some(vec![format!("Nothing to prune under {root}")]);
    }
    let mut lines = vec!["Nothing matches the filters".to_string()];
    let small = prune.hidden_small_count();
    if small > 0 {
        lines.push(format!(
            "a  show {small} items under {}",
            format_size(prune.min_size)
        ));
    }
    if !prune.filter_text.is_empty() {
        lines.push("/  change the text filter".to_string());
    }
    if prune.type_filter.is_some() {
        lines.push("h  pick another type".to_string());
    }
    Some(lines)
}

pub fn render(frame: &mut Frame, app: &mut App, area: Rect) {
    let selected_pos = app.prune.list_state.selected();
    // Type names share one column, as wide as the widest shown (capped)
    let type_width = app
        .prune
        .rows
        .iter()
        .filter_map(|row| match row {
            Row::Item(i) => Some(app.prune.items[*i].target_name.chars().count()),
            Row::Group => None,
        })
        .max()
        .unwrap_or(0)
        .min(20);

    let items: Vec<ListItem> = app
        .prune
        .rows
        .iter()
        .enumerate()
        .map(|(pos, &row)| {
            let Row::Item(idx) = row else {
                // Project header
                let members = Row::group_members(&app.prune.rows, pos);
                let (label, group_size) = match members.first() {
                    Some(&item_idx) => {
                        let item = &app.prune.items[item_idx];
                        let project_label = item
                            .git_root
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| shorten_path(item.path.parent()));

                        let size: u64 = members.iter().map(|&i| app.prune.items[i].size).sum();
                        let size_label = crate::format_size(size);
                        (
                            project_label,
                            format!("{} targets, {}", members.len(), size_label),
                        )
                    }
                    None => ("?".to_string(), String::new()),
                };
                let sep_text = format!("── {} ({}) ──", label, group_size);
                return ListItem::new(Line::styled(sep_text, Style::default().fg(Color::Cyan)));
            };

            let item = &app.prune.items[idx];
            let is_selected = app.prune.selected[idx];
            let is_highlighted = selected_pos == Some(pos);

            let marker = if is_selected { "● " } else { "  " };
            let size_str = format_size(item.size);
            // The type, not the dir name: build, vendor, target are shared by targets
            let type_name = super::types::truncate_end(&item.target_name, type_width);

            let parent_path = shorten_path(item.path.parent());

            let size_color = if item.size >= 1_073_741_824 {
                Color::Red
            } else if item.size >= 524_288_000 {
                Color::Yellow
            } else {
                Color::Green
            };

            let marker_style = if is_selected {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::DarkGray)
            };

            let parent_color = if is_highlighted {
                Color::Gray
            } else {
                Color::DarkGray
            };

            let date_str = item
                .last_modified
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(format_duration)
                .unwrap_or_else(|| "?".to_string());

            let line = Line::from(vec![
                Span::styled(marker, marker_style),
                Span::styled(
                    format!("{:>8}", size_str),
                    Style::default().fg(size_color).add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("{type_name:<type_width$}"),
                    Style::default().fg(Color::White),
                ),
                Span::styled(
                    format!("  {:>4}", date_str),
                    Style::default().fg(age_color(item.last_modified)),
                ),
                Span::styled(
                    format!("  ({})", parent_path),
                    Style::default().fg(parent_color),
                ),
            ]);

            ListItem::new(line)
        })
        .collect();

    let item_count = app
        .prune
        .rows
        .iter()
        .filter(|row| matches!(row, Row::Item(_)))
        .count();
    let hidden = app.prune.hidden_small_count();
    let title = if hidden > 0 {
        format!(
            " {item_count} items · {hidden} under {} hidden (a) ",
            format_size(app.prune.min_size)
        )
    } else {
        format!(" {item_count} items ")
    };
    let border_color = if app.focus == crate::app::FocusPanel::List {
        Color::Cyan
    } else {
        Color::DarkGray
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(border_color));
    if let Some(message) = prune_empty_message(app) {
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

    frame.render_stateful_widget(list, area, &mut app.prune.list_state);
}

fn age_color(last_modified: Option<SystemTime>) -> Color {
    let Some(modified) = last_modified else {
        return Color::White;
    };
    let Ok(elapsed) = SystemTime::now().duration_since(modified) else {
        return Color::White;
    };
    let days = elapsed.as_secs() / 86400;
    if days < 7 {
        Color::Green
    } else if days < 30 {
        Color::White
    } else if days < 90 {
        Color::Yellow
    } else {
        Color::Red
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn home() -> std::path::PathBuf {
        dirs::home_dir().unwrap()
    }

    use crate::app::App;
    use crate::config::Config;
    use crate::scanner::ScanResult;

    fn result(path: &str, name: &str, size: u64) -> ScanResult {
        ScanResult {
            path: path.into(),
            target_name: name.into(),
            size,
            shared_size: 0,
            last_modified: Some(SystemTime::now() - Duration::from_secs(2 * 86400)),
            file_count: 1,
            git_root: None,
        }
    }

    fn app_with(items: Vec<ScanResult>) -> App {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        app.prune.selected = vec![false; items.len()];
        app.prune.items = items;
        app.prune.scan_complete = true;
        app.prune.apply_filter();
        app
    }

    /// The list panel alone, line by line
    fn list_rows(app: &mut App) -> Vec<String> {
        use ratatui::{Terminal, backend::TestBackend};
        let mut terminal = Terminal::new(TestBackend::new(90, 8)).unwrap();
        terminal.draw(|f| render(f, app, f.area())).unwrap();
        let buf = terminal.backend().buffer();
        (0..8)
            .map(|y| (0..90).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn test_rows_show_aligned_type_names() {
        let mut app = app_with(vec![
            result("/p/rust/target", "Rust target", 300),
            result("/p/js/node_modules", "node_modules", 200),
        ]);
        let rows = list_rows(&mut app);
        let rust = rows.iter().find(|r| r.contains("Rust target")).unwrap();
        let js = rows.iter().find(|r| r.contains("node_modules")).unwrap();
        assert!(
            !rust.contains("  target"),
            "type name, not dir name: {rust}"
        );
        assert_eq!(rust.find("2d"), js.find("2d"), "{rust}\n{js}");
    }

    #[test]
    fn test_empty_message_when_nothing_found() {
        let mut app = app_with(vec![]);
        app.prune.scan_params = Some(crate::scanner::ScanParams {
            root: home().join("x"),
            targets: vec![],
            skip: vec![],
            include_hidden: false,
            include_tracked: false,
        });
        assert_eq!(
            prune_empty_message(&app),
            Some(vec!["Nothing to prune under ~/x".to_string()])
        );
        app.prune.scan_complete = false;
        assert_eq!(prune_empty_message(&app), None, "not while scanning");
    }

    #[test]
    fn test_empty_message_lists_filter_hints() {
        let mib = 1024 * 1024;
        let mut app = app_with(vec![
            result("/p/js/node_modules", "node_modules", 20 * mib),
            result("/p/web/dist", "dist", 1024),
        ]);
        app.prune.min_size = 10 * mib;
        app.prune.type_filter = Some("node_modules".into());
        app.prune.filter_text = "zzz".into();
        app.prune.apply_filter();
        assert_eq!(
            prune_empty_message(&app),
            Some(vec![
                "Nothing matches the filters".to_string(),
                "a  show 1 items under 10.0 MB".to_string(),
                "/  change the text filter".to_string(),
                "h  pick another type".to_string(),
            ])
        );
    }

    #[test]
    fn test_shorten_path_outside_home_has_no_tilde() {
        let path = std::path::Path::new("/opt/work/clients/acme/app");
        assert_eq!(shorten_path(Some(path)), "/…/acme/app");
        let path = std::path::Path::new("/opt/work/app");
        assert_eq!(shorten_path(Some(path)), "/opt/work/app");
    }

    #[test]
    fn test_shorten_path_home_sibling_is_not_home() {
        // "/Users/me2" starts with the string "/Users/me" but is not inside it
        let sibling = std::path::PathBuf::from(format!("{}2/app", home().display()));
        assert_eq!(shorten_path(Some(&sibling)), sibling.display().to_string());
    }

    #[test]
    fn test_shorten_path_inside_home() {
        assert_eq!(shorten_path(Some(&home().join("a/b"))), "~/a/b");
        assert_eq!(shorten_path(Some(&home().join("a/b/c/d"))), "~/…/c/d");
    }

    #[test]
    fn test_age_color_none() {
        assert_eq!(age_color(None), Color::White);
    }

    #[test]
    fn test_age_color_recent() {
        let t = SystemTime::now() - Duration::from_secs(86400 * 2);
        assert_eq!(age_color(Some(t)), Color::Green);
    }

    #[test]
    fn test_age_color_week_old() {
        let t = SystemTime::now() - Duration::from_secs(86400 * 14);
        assert_eq!(age_color(Some(t)), Color::White);
    }

    #[test]
    fn test_age_color_stale() {
        let t = SystemTime::now() - Duration::from_secs(86400 * 60);
        assert_eq!(age_color(Some(t)), Color::Yellow);
    }

    #[test]
    fn test_age_color_very_old() {
        let t = SystemTime::now() - Duration::from_secs(86400 * 120);
        assert_eq!(age_color(Some(t)), Color::Red);
    }
}
