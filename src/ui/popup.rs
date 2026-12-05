use crate::app::{App, RunningServer, ServerCheck, Tool};
use crate::format_size;
use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

fn popup_area(area: Rect, width: u16, height: u16) -> Rect {
    let [area] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    let [area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(area);
    area
}

/// Keep the end of `s` within `max` chars, marking the cut with a leading `…`
pub(super) fn truncate_left(s: &str, max: usize) -> String {
    let len = s.chars().count();
    if len <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let tail: String = s.chars().skip(len - keep).collect();
    format!("…{tail}")
}

pub fn render_confirm(frame: &mut Frame, app: &App) {
    let selected = app.prune.selected_items();
    let count = selected.len();
    let size_label = format_size(app.prune.selected_size());

    let title = format!("Delete {} items? ({})", count, size_label);

    // Dev servers running in the projects being deleted: deleting their
    // dependencies breaks them
    let check = app.prune.server_check.as_ref();
    let checking = matches!(check, Some(ServerCheck::Running { .. }));
    let servers: &[RunningServer] = match check {
        Some(ServerCheck::Done(servers)) => servers,
        _ => &[],
    };
    let max_servers = 5;
    let server_rows = match check {
        Some(ServerCheck::Running { .. } | ServerCheck::Failed(_)) => 2,
        _ if !servers.is_empty() => {
            2 + servers.len().min(max_servers) + usize::from(servers.len() > max_servers)
        }
        _ => 0,
    };

    // Up to 15 paths, fewer when the terminal is short: the warning and the
    // keys must stay visible (a row goes to "... and N more" when some are cut)
    let fixed_rows = 1 + server_rows + 2 + 2; // blank, warning, blank + keys, borders
    let limit = (frame.area().height as usize)
        .saturating_sub(2 + fixed_rows)
        .min(15);
    let max_show = if count <= limit {
        count
    } else {
        limit.saturating_sub(1).max(1)
    };
    let paths: Vec<String> = selected
        .iter()
        .take(max_show)
        .map(|item| super::tilde_path(&item.path))
        .collect();
    let server_lines: Vec<String> = servers
        .iter()
        .take(max_servers)
        .map(|s| {
            let ports: Vec<String> = s.ports.iter().map(u16::to_string).collect();
            let label = if ports.len() == 1 { "port" } else { "ports" };
            format!(
                "    {} ({label} {}) in {}",
                s.process,
                ports.join(", "),
                super::tilde_path(&s.cwd)
            )
        })
        .collect();

    // Width: adapt to the longest path or warning (+ indent and borders), within the terminal
    let longest = paths
        .iter()
        .map(|p| p.chars().count() + 4)
        .chain(server_lines.iter().map(|l| l.chars().count() + 2))
        .max()
        .unwrap_or(0) as u16;
    let title_len = title.len() as u16 + 4; // borders + padding
    let terminal_width = frame.area().width;
    let width = longest
        .max(title_len)
        .max(45)
        // Not clamp(): it panics when the terminal is narrower than the minimum
        .min(terminal_width.saturating_sub(10));
    let room = (width as usize).saturating_sub(4);

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::raw(""));
    for path in &paths {
        lines.push(Line::styled(
            format!("  {}", truncate_left(path, room)),
            Style::default().fg(Color::White),
        ));
    }
    if count > max_show {
        lines.push(Line::styled(
            format!("  ... and {} more", count - max_show),
            Style::default().fg(Color::DarkGray),
        ));
    }

    let dim = Style::default().fg(Color::DarkGray);
    match check {
        Some(ServerCheck::Running { .. }) => {
            lines.push(Line::raw(""));
            lines.push(Line::styled("  Checking for running dev servers…", dim));
        }
        Some(ServerCheck::Failed(err)) => {
            lines.push(Line::raw(""));
            let text = format!("  Couldn't check for running servers: {err}");
            lines.push(Line::styled(
                super::types::truncate_end(&text, room + 2),
                dim,
            ));
        }
        _ if !servers.is_empty() => {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "  ⚠ Running in these projects:",
                Style::default().fg(Color::Yellow),
            ));
            for line in &server_lines {
                lines.push(Line::styled(
                    super::types::truncate_end(line, room + 2),
                    Style::default().fg(Color::White),
                ));
            }
            if servers.len() > max_servers {
                lines.push(Line::styled(
                    format!("    … and {} more", servers.len() - max_servers),
                    dim,
                ));
            }
        }
        _ => {}
    }

    lines.push(Line::raw(""));
    let key = Style::default().fg(Color::Yellow);
    lines.push(if checking {
        // Enter waits for the check: its warning must not be skipped
        Line::from(vec![Span::styled("  [Esc]", key), Span::raw(" Cancel")])
    } else {
        let confirm = if servers.is_empty() {
            " Confirm  "
        } else {
            " Delete anyway  "
        };
        Line::from(vec![
            Span::styled("  [Enter]", key),
            Span::raw(confirm),
            Span::styled("[Esc]", key),
            Span::raw(" Cancel"),
        ])
    });
    let height = lines.len() as u16 + 2; // +2 for borders

    let area = popup_area(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" {} ", title))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red));

    let paragraph = Paragraph::new(lines).block(block);
    frame.render_widget(paragraph, area);
}

/// 1245120 -> "1 245 120"
pub(super) fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

pub fn render_processing(frame: &mut Frame, app: &App) {
    let prune = &app.prune;
    // Progress counts files, not items: a few big items running in parallel
    // would otherwise stay at 0% until the very end
    let (files_done, files_total) = prune.delete_files_progress();
    let pct = files_done * 100 / files_total.max(1);
    let title = format!(
        " Deleting {}/{} · {} / {} files ({pct}%) ",
        prune.delete_progress,
        prune.delete_total,
        group_thousands(files_done),
        group_thousands(files_total),
    );

    // One line per deletion still running, oldest first
    let running: Vec<(String, u64)> = prune
        .delete_in_progress
        .iter()
        .map(|(idx, path)| {
            let short = super::tilde_path(std::path::Path::new(path));
            (short, prune.item_delete_pct(*idx))
        })
        .collect();

    // Sized for the whole deletion, not for what runs right now: resizing
    // whenever an item starts or ends made the popup flicker.
    // Width: the longest path of the deletion + its percentage (+ indent and
    // borders), and the title at its final, widest counts; within the terminal
    let screen = frame.area();
    let deletion_paths = prune
        .delete_files
        .keys()
        .filter_map(|&idx| prune.items.get(idx))
        .map(|item| super::tilde_path(&item.path));
    let longest = deletion_paths
        .chain(running.iter().map(|(p, _)| p.clone()))
        .map(|p| p.chars().count() + 10)
        .max()
        .unwrap_or(0) as u16;
    let widest_title = format!(
        " Deleting {total}/{total} · {files} / {files} files (100%) ",
        total = prune.delete_total,
        files = group_thousands(files_total),
    );
    let width = longest
        .max(widest_title.chars().count() as u16 + 2)
        .max(title.chars().count() as u16 + 2)
        .max(50)
        // Not clamp(): it panics when the terminal is narrower than the minimum
        .min(screen.width.saturating_sub(10));

    // Height: one line per deletion that can run at once (rayon runs one per
    // thread), or as many as fit, the last one then saying "+N more"
    let fixed_rows: u16 = 5; // borders, blank, bar, blank
    let max_rows = screen.height.saturating_sub(fixed_rows + 4) as usize;
    let slots = prune
        .delete_total
        .min(rayon::current_num_threads())
        .max(running.len());
    let rows = slots.min(max_rows);
    let (shown, hidden) = if running.len() > rows {
        let shown = rows.saturating_sub(1);
        (shown, running.len() - shown)
    } else {
        (running.len(), 0)
    };
    let height = fixed_rows + rows as u16;
    let area = popup_area(screen, width, height);
    frame.render_widget(Clear, area);

    let bar_width = (width as usize).saturating_sub(6); // borders and padding
    let filled = (bar_width as u64 * files_done / files_total.max(1)) as usize;
    let bar = format!("  {}{}", "█".repeat(filled), "░".repeat(bar_width - filled));

    let mut lines = vec![
        Line::from(""),
        Line::styled(bar, Style::default().fg(Color::Red)),
        Line::from(""),
    ];
    // The path gets cut (from the start), never the percentage
    let path_room = (width as usize).saturating_sub(10);
    for (path, pct) in running.iter().take(shown) {
        let path = truncate_left(path, path_room);
        lines.push(Line::styled(
            format!("  {path:<path_room$}{:>5} ", format!("{pct}%")),
            Style::default().fg(Color::DarkGray),
        ));
    }
    if hidden > 0 {
        lines.push(Line::styled(
            format!("  … +{hidden} more"),
            Style::default().fg(Color::DarkGray),
        ));
    }

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red));

    frame.render_widget(Paragraph::new(lines).block(block), area);
}

pub fn render_help(frame: &mut Frame, app: &App) {
    let lines = if app.active_tool == Tool::Ports {
        let lines = vec![
            Line::raw(""),
            help_line("j/k \u{2191}/\u{2193}", "Navigate"),
            help_line("g/G", "Jump top/bottom"),
            help_line("Space", "Toggle selection"),
            help_line("v", "Invert selection"),
            help_line("Ctrl+a", "Select all (again: none)"),
            help_line("d", "Kill selected"),
            help_line("/", "Filter by port/process"),
            help_line("s", "Cycle sort"),
            help_line("h/l \u{2190}/\u{2192}", "Move between panels"),
            help_line("j/k in Filters", "Filter by protocol"),
            help_line("Space in Filters", "Select ports, toggle dev"),
            help_line("a", "Toggle dev filter"),
            help_line("r", "Refresh port list"),
            help_line("o", "Open in browser"),
            help_line("Tab", "Switch to Prune mode"),
            help_line("?", "Toggle help"),
            help_line("q/Ctrl+c", "Quit"),
            Line::raw(""),
        ];

        let width: u16 = 50;
        let height: u16 = lines.len() as u16 + 2;
        let area = popup_area(frame.area(), width, height);
        frame.render_widget(Clear, area);

        let block = Block::default()
            .title(" Help — Ports ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan));

        let paragraph = Paragraph::new(lines).block(block);
        frame.render_widget(paragraph, area);
        return;
    } else {
        vec![
            Line::raw(""),
            help_line("j/k \u{2191}/\u{2193}", "Navigate"),
            help_line("g/G", "Jump top/bottom"),
            help_line("Space", "Toggle selection"),
            help_line("v", "Invert selection"),
            help_line("Ctrl+a", "Select all (again: none)"),
            help_line("d", "Delete selected"),
            help_line("/", "Filter by path"),
            help_line("s", "Cycle sort (size/name/date)"),
            help_line("p", "Toggle project grouping"),
            help_line("r", "Rescan"),
            help_line("a", "Show/hide small items"),
            help_line("o", "Reveal in file manager"),
            help_line("h/l \u{2190}/\u{2192}", "Move between panels"),
            help_line("j/k in Types", "Filter by type"),
            help_line("Space in Types", "Select the whole type"),
            help_line("Enter", "Open details panel"),
            help_line("Esc", "Back to list"),
            help_line("y", "Copy path (in details)"),
            help_line("Tab", "Switch to Ports mode"),
            help_line("?", "Toggle help"),
            help_line("q/Ctrl+c", "Quit"),
            Line::raw(""),
        ]
    };

    let width: u16 = 50;
    let height: u16 = lines.len() as u16 + 2;
    let area = popup_area(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(" Help ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));

    let paragraph = Paragraph::new(lines).block(block);
    frame.render_widget(paragraph, area);
}

pub fn render_kill_confirm(frame: &mut Frame, app: &App) {
    let ports = match app.ports.as_ref() {
        Some(p) => p,
        None => return,
    };

    let selected = ports.selected_items();
    let count = selected.len();

    let max_show = 15;
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::raw(""));

    for (i, item) in selected.iter().enumerate() {
        if i >= max_show {
            lines.push(Line::styled(
                format!("  ... and {} more", count - max_show),
                Style::default().fg(Color::DarkGray),
            ));
            break;
        }

        // Warn if owned by another user
        let current_user = std::env::var("USER").unwrap_or_default();
        let warn = if !current_user.is_empty() && item.user != current_user {
            " ⚠ "
        } else {
            "   "
        };

        lines.push(Line::from(vec![
            Span::styled(warn, Style::default().fg(Color::Yellow)),
            Span::styled(
                format!(":{}", item.port),
                Style::default().fg(Color::Yellow),
            ),
            Span::raw("  "),
            Span::styled(&item.process_name, Style::default().fg(Color::White)),
            Span::styled(
                format!("  ({})", item.user),
                Style::default().fg(Color::DarkGray),
            ),
        ]));
    }

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("  [Enter]", Style::default().fg(Color::Yellow)),
        Span::raw(" Confirm  "),
        Span::styled("[Esc]", Style::default().fg(Color::Yellow)),
        Span::raw(" Cancel"),
    ]));

    // A process listening on several selected ports is killed once
    let processes = selected
        .iter()
        .map(|p| p.pid)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let title = format!(
        " Kill {processes} process{}? ",
        if processes == 1 { "" } else { "es" }
    );

    let max_line_len = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.len()).sum::<usize>())
        .max()
        .unwrap_or(0) as u16;
    let title_len = title.len() as u16 + 4;
    let terminal_width = frame.area().width;
    let width = max_line_len
        .max(title_len)
        .max(45)
        // Not clamp(): it panics when the terminal is narrower than the minimum
        .min(terminal_width.saturating_sub(10));
    let height = lines.len() as u16 + 2;

    let area = popup_area(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red));

    let paragraph = Paragraph::new(lines).block(block);
    frame.render_widget(paragraph, area);
}

pub fn render_killing(frame: &mut Frame, app: &App) {
    let ports = match app.ports.as_ref() {
        Some(p) => p,
        None => return,
    };

    let progress = ports.kill_progress;
    let total = ports.kill_total;
    let pct = if total > 0 {
        (progress as f64 / total as f64 * 100.0) as u16
    } else {
        0
    };

    let width: u16 = 50;
    let height: u16 = 7;
    let area = popup_area(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let title = format!(" Killing... {}/{} ({pct}%) ", progress, total);

    // Progress bar
    let bar_width = (width - 6) as usize;
    let filled = (bar_width as f64 * progress as f64 / total.max(1) as f64) as usize;
    let empty = bar_width - filled;
    let bar = format!(
        "  {}{}",
        "\u{2588}".repeat(filled),
        "\u{2591}".repeat(empty)
    );

    let current = if ports.kill_current.is_empty() {
        String::new()
    } else {
        format!("  {}", ports.kill_current)
    };

    let mut lines = vec![
        Line::from(""),
        Line::styled(bar, Style::default().fg(Color::Red)),
        Line::from(""),
        Line::styled(current, Style::default().fg(Color::DarkGray)),
    ];

    // Show first error if any
    if let Some(err) = ports.kill_errors.first() {
        lines.push(Line::styled(
            format!("  Error: {err}"),
            Style::default().fg(Color::Red),
        ));
    }

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red));

    frame.render_widget(Paragraph::new(lines).block(block), area);
}

pub fn render_errors(frame: &mut Frame, app: &App) {
    let errors: &[String] = match app.active_tool {
        Tool::Prune => &app.prune.delete_errors,
        Tool::Ports => app.ports.as_ref().map_or(&[], |p| &p.kill_errors),
    };

    let max_show = 10;
    let mut lines: Vec<Line> = vec![Line::raw("")];
    for err in errors.iter().take(max_show) {
        lines.push(Line::styled(
            format!("  {err}"),
            Style::default().fg(Color::White),
        ));
    }
    if errors.len() > max_show {
        lines.push(Line::styled(
            format!("  ... and {} more", errors.len() - max_show),
            Style::default().fg(Color::DarkGray),
        ));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("  [Enter/Esc]", Style::default().fg(Color::Yellow)),
        Span::raw(" Close"),
    ]));

    let title = format!(" {} failed ", errors.len());
    let max_line_len = lines.iter().map(|l| l.width()).max().unwrap_or(0) as u16;
    let width = (max_line_len + 4)
        .max(45)
        .min(frame.area().width.saturating_sub(10));
    // Long paths wrap, so count the rows each line takes
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let rows: usize = lines
        .iter()
        .map(|l| l.width().div_ceil(inner_width).max(1))
        .sum();
    let height = (rows as u16 + 2).min(frame.area().height);

    let area = popup_area(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red));

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

fn help_line<'a>(key: &'a str, desc: &'a str) -> Line<'a> {
    Line::from(vec![
        // Wide enough for "Space in Filters" plus a gap
        Span::styled(format!("  {:18}", key), Style::default().fg(Color::Cyan)),
        Span::styled(desc, Style::default().fg(Color::White)),
    ])
}

#[cfg(test)]
mod tests {
    use crate::app::{App, AppMode, Tool};
    use crate::config::Config;
    use crate::ports::{PortInfo, PortsState, Protocol};
    use crate::scanner::ScanResult;
    use ratatui::{Terminal, backend::TestBackend};

    fn test_app() -> App {
        let (_tx, rx) = std::sync::mpsc::channel();
        App::new(rx, Config::load(None).unwrap())
    }

    fn render_screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| crate::ui::render(f, app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn test_errors_popup_lists_failures() {
        let mut app = test_app();
        app.prune.delete_errors = vec!["/tmp/x/node_modules: Permission denied".into()];
        app.mode = AppMode::Errors;

        let screen = render_screen(&mut app, 100, 30);
        assert!(screen.contains("1 failed"));
        assert!(screen.contains("/tmp/x/node_modules: Permission denied"));
    }

    #[test]
    fn test_errors_popup_wraps_long_errors() {
        let mut app = test_app();
        let long_path = format!("/{}/node_modules", "very-long-directory-name/".repeat(6));
        app.prune.delete_errors = vec![format!("{long_path}: Permission denied (os error 13)")];
        app.mode = AppMode::Errors;

        // The reason must stay visible even when the path is wider than the popup
        let screen = render_screen(&mut app, 80, 30);
        assert!(screen.contains("Permission denied (os error 13)"));
    }

    fn deleting_app(running: &[(usize, &str, u64, u64)]) -> App {
        let mut app = test_app();
        for &(idx, path, total, done) in running {
            app.prune.delete_in_progress.push((idx, path.into()));
            let done = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(done));
            let progress = crate::app::FileProgress { total, done };
            app.prune.delete_files.insert(idx, progress);
        }
        app.mode = AppMode::Processing;
        app
    }

    #[test]
    fn test_processing_popup_lists_running_items_with_percent() {
        let mut app = deleting_app(&[
            (3, "/p/a/node_modules", 1_000_000, 250_000),
            (5, "/p/b/node_modules", 500_000, 500_000),
        ]);
        app.prune.delete_total = 10;
        app.prune.delete_progress = 6;

        let screen = render_screen(&mut app, 100, 30);
        assert!(screen.contains("Deleting 6/10"));
        assert!(screen.contains("750 000 / 1 500 000 files (50%)"));
        assert!(screen.contains("/p/a/node_modules"));
        assert!(screen.contains("25%"));
        assert!(screen.contains("/p/b/node_modules"));
        assert!(screen.contains("100%"));
    }

    /// (left, right, top, bottom) of the deletion popup's border
    fn processing_popup_rect(app: &mut App) -> (usize, usize, u16, u16) {
        let (width, height) = (100, 30);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| crate::ui::render(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let row = |y: u16| -> Vec<String> {
            (0..width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect()
        };
        let top = (0..height)
            .find(|&y| row(y).concat().contains("Deleting"))
            .unwrap();
        let left = row(top).iter().position(|s| s == "┌").unwrap();
        let right = row(top).iter().rposition(|s| s == "┐").unwrap();
        let bottom = (top..height)
            .find(|&y| buf[(left as u16, y)].symbol() == "└")
            .unwrap();
        (left, right, top, bottom)
    }

    #[test]
    fn test_processing_popup_keeps_its_size_while_items_finish() {
        // Its size changing whenever a deletion starts or ends made it flicker
        let paths = [
            "/p/a-much-longer-project-name/with/nested/dirs/node_modules",
            "/p/b/node_modules",
            "/p/c/node_modules",
        ];
        let mut app = deleting_app(&[
            (0, paths[0], 1_000, 500),
            (1, paths[1], 1_000, 10),
            (2, paths[2], 1_000, 10),
        ]);
        app.prune.items = paths
            .iter()
            .map(|p| ScanResult {
                path: p.into(),
                target_name: "node_modules".into(),
                size: 1,
                shared_size: 0,
                last_modified: None,
                file_count: 1_000,
                git_root: None,
            })
            .collect();
        app.prune.delete_total = 3;
        let before = processing_popup_rect(&mut app);

        // The long one is done: one line less, a shorter longest path
        app.prune.delete_in_progress.retain(|(i, _)| *i != 0);
        app.prune.delete_progress = 1;
        let after = processing_popup_rect(&mut app);

        assert_eq!(before, after);
    }

    #[test]
    fn test_processing_popup_keeps_percent_of_long_paths() {
        // The path gets cut, never the percentage
        let long = format!(
            "/{}my-project/node_modules",
            "very-long-dir-name/".repeat(6)
        );
        let mut app = deleting_app(&[(0, &long, 100, 42)]);
        app.prune.delete_total = 1;

        let screen = render_screen(&mut app, 70, 20);
        assert!(screen.contains("my-project/node_modules"));
        assert!(screen.contains("42%"));
    }

    /// Confirmation popup for one selected item, with the given server check
    fn confirm_screen(check: crate::app::ServerCheck) -> String {
        let mut app = test_app();
        app.prune.items = vec![ScanResult {
            path: "/p/foo/node_modules".into(),
            target_name: "node_modules".into(),
            size: 1,
            shared_size: 0,
            last_modified: None,
            file_count: 1,
            git_root: None,
        }];
        app.prune.selected = vec![true];
        app.prune.apply_filter();
        app.prune.server_check = Some(check);
        app.mode = AppMode::Confirm;
        render_screen(&mut app, 100, 30)
    }

    #[test]
    fn test_confirm_shows_running_servers() {
        let home = dirs::home_dir().unwrap();
        let screen = confirm_screen(crate::app::ServerCheck::Done(vec![
            crate::app::RunningServer {
                process: "node".into(),
                ports: vec![3000],
                cwd: home.join("x"),
            },
            crate::app::RunningServer {
                process: "vite".into(),
                ports: vec![5173, 5174],
                cwd: home.join("y"),
            },
        ]));
        assert!(screen.contains("Running in these projects"));
        assert!(screen.contains("node (port 3000) in ~/x"));
        assert!(screen.contains("vite (ports 5173, 5174) in ~/y"));
        assert!(screen.contains("Delete anyway"));
    }

    #[test]
    fn test_confirm_keeps_its_keys_on_a_small_terminal() {
        let mut app = test_app();
        app.prune.items = (0..20)
            .map(|i| ScanResult {
                path: format!("/p/project-{i}/node_modules").into(),
                target_name: "node_modules".into(),
                size: 1,
                shared_size: 0,
                last_modified: None,
                file_count: 1,
                git_root: None,
            })
            .collect();
        app.prune.selected = vec![true; 20];
        app.prune.apply_filter();
        let servers = (0..6)
            .map(|i| crate::app::RunningServer {
                process: "node".into(),
                ports: vec![3000 + i],
                cwd: format!("/p/project-{i}").into(),
            })
            .collect();
        app.prune.server_check = Some(crate::app::ServerCheck::Done(servers));
        app.mode = AppMode::Confirm;
        let screen = render_screen(&mut app, 100, 24);
        assert!(screen.contains("Delete anyway"), "keys still shown");
        assert!(screen.contains("Running in these projects"));
    }

    #[test]
    fn test_confirm_while_checking() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let screen = confirm_screen(crate::app::ServerCheck::Running { rx, found: vec![] });
        assert!(screen.contains("Checking for running dev servers"));
        assert!(!screen.contains("[Enter]"), "Enter waits for the check");
    }

    #[test]
    fn test_confirm_when_check_failed() {
        let screen = confirm_screen(crate::app::ServerCheck::Failed("lsof failed".into()));
        assert!(screen.contains("Couldn't check for running servers"));
        assert!(screen.contains("[Enter]"));
    }

    #[test]
    fn test_delete_confirm_keeps_the_end_of_long_paths() {
        // What gets deleted is at the end of the path: it must stay visible
        let mut app = test_app();
        let long = format!(
            "/{}my-project/node_modules",
            "very-long-dir-name/".repeat(6)
        );
        app.prune.items = vec![ScanResult {
            path: long.into(),
            target_name: "node_modules".into(),
            size: 1,
            shared_size: 0,
            last_modified: None,
            file_count: 1,
            git_root: None,
        }];
        app.prune.selected = vec![true];
        app.prune.apply_filter();
        app.mode = AppMode::Confirm;

        let screen = render_screen(&mut app, 80, 30);
        assert!(screen.contains("…"));
        assert!(screen.contains("my-project/node_modules"));
    }

    #[test]
    fn test_truncate_left_counts_chars_not_bytes() {
        assert_eq!(super::truncate_left("abc", 5), "abc");
        // Multi-byte chars must not be split
        assert_eq!(
            super::truncate_left("~/café 🚀/node_modules", 15),
            "…🚀/node_modules"
        );
    }

    #[test]
    fn test_delete_confirm_fits_narrow_terminal() {
        let mut app = test_app();
        app.prune.items = vec![ScanResult {
            path: "/p/node_modules".into(),
            target_name: "node_modules".into(),
            size: 1,
            shared_size: 0,
            last_modified: None,
            file_count: 1,
            git_root: None,
        }];
        app.prune.selected = vec![true];
        app.prune.apply_filter();
        app.mode = AppMode::Confirm;

        assert!(render_screen(&mut app, 50, 30).contains("Delete 1 items?"));
        render_screen(&mut app, 20, 30);
    }

    fn kill_confirm_app(ports_and_pids: &[(u16, u32)]) -> App {
        let mut ports = PortsState::new();
        ports.items = ports_and_pids
            .iter()
            .map(|&(port, pid)| PortInfo {
                port,
                protocol: Protocol::Tcp,
                pid,
                process_name: "node".into(),
                command: String::new(),
                user: "me".into(),
                state: "LISTEN".into(),
                connections: 0,
                details: Default::default(),
            })
            .collect();
        ports.selected = vec![true; ports_and_pids.len()];
        ports.scan_complete = true;
        ports.apply_filter();
        let mut app = test_app();
        app.ports = Some(ports);
        app.active_tool = Tool::Ports;
        app.mode = AppMode::Confirm;
        app
    }

    #[test]
    fn test_kill_confirm_fits_narrow_terminal() {
        let mut app = kill_confirm_app(&[(3000, 1)]);
        assert!(render_screen(&mut app, 50, 30).contains("Kill 1 process?"));
    }

    #[test]
    fn test_ports_help_keeps_keys_apart_from_actions() {
        let mut app = test_app();
        app.active_tool = crate::app::Tool::Ports;
        app.ports = Some(crate::ports::PortsState::new());
        app.mode = AppMode::Help;
        let screen = render_screen(&mut app, 100, 30);
        assert!(screen.contains("Space in Filters  Select ports, toggle dev"));
        assert!(screen.contains("j/k in Filters  "));
    }

    #[test]
    fn test_kill_confirm_counts_processes_not_ports() {
        // One process listening on two selected ports
        let mut app = kill_confirm_app(&[(3000, 7), (3001, 7)]);
        assert!(render_screen(&mut app, 100, 30).contains("Kill 1 process?"));
        let mut app = kill_confirm_app(&[(3000, 7), (3001, 8)]);
        assert!(render_screen(&mut app, 100, 30).contains("Kill 2 processes?"));
    }
}
