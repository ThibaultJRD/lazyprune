mod app;
mod config;
mod open;
mod ports;
mod scanner;
mod targets;
mod ui;

use app::{App, AppMode, FocusPanel, Tool};
use clap::Parser;
use config::Config;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::DefaultTerminal;
use scanner::ScanMessage;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;
use targets::Target;

#[derive(Parser)]
#[command(
    name = "lazyprune",
    version,
    about = "Scan and delete cache/dependency directories"
)]
struct Cli {
    /// Root directory to scan (default: $HOME)
    path: Option<PathBuf>,

    /// Generate default config file at ~/.config/lazyprune/config.toml
    #[arg(long)]
    init_config: bool,

    /// List findings without TUI (stdout)
    #[arg(short, long)]
    dry_run: bool,

    /// Filter to a specific target type
    #[arg(short, long)]
    target: Option<String>,

    /// Also scan hidden directories (e.g. ~/.cache, ~/.local)
    #[arg(short = 'H', long)]
    hidden: bool,

    /// Also show directories holding files tracked by git (e.g. a committed dist)
    #[arg(long)]
    include_tracked: bool,

    /// Scan for any directory with this name (ad-hoc, no config needed)
    #[arg(short = 'D', long, conflicts_with = "target")]
    dir: Option<Vec<String>>,

    /// Start in ports mode (list and kill processes by port)
    #[arg(short = 'p', long)]
    ports: bool,

    /// Hide directories smaller than this (e.g. 500K, 100M, 1.5G)
    #[arg(long, value_parser = parse_size)]
    min_size: Option<u64>,
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();

    // Handle --init-config
    if cli.init_config {
        let path = Config::user_config_path().expect("Could not determine config directory");
        if path.exists() {
            eprintln!("Config already exists at {}", path.display());
            std::process::exit(1);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, Config::default_config_string())?;
        println!("Config written to {}", path.display());
        return Ok(());
    }

    let config = Config::load(Config::user_config_path().as_deref()).unwrap_or_else(|e| {
        eprintln!("Config error: {e}");
        std::process::exit(1);
    });

    let root = resolve_root(cli.path.unwrap_or_else(|| config.root_path()));
    let skip = config.skip.clone();

    let mut targets = if let Some(ref dir_names) = cli.dir {
        dir_names
            .iter()
            .map(|d| Target {
                name: d.clone(),
                dirs: vec![d.clone()],
                indicators: vec![],
                paths: vec![],
            })
            .collect()
    } else {
        config.targets.clone()
    };

    // Apply --target filter (only when using config targets, not --dir)
    if let Some(ref target_filter) = cli.target {
        let filter_lower = target_filter.to_lowercase();
        targets.retain(|t| {
            t.name.to_lowercase().contains(&filter_lower)
                || t.dirs
                    .iter()
                    .any(|d| d.to_lowercase().contains(&filter_lower))
        });
        if targets.is_empty() {
            eprintln!("No targets matching '{}'", target_filter);
            std::process::exit(1);
        }
    }

    // Handle --dry-run --ports before starting the filesystem scan
    if cli.dry_run && cli.ports {
        let dev_filter = if config.ports.dev_filter_enabled {
            Some(config::parse_port_filter(&config.ports.dev_filter))
        } else {
            None
        };
        let (ptx, prx) = mpsc::channel();
        ports::scan_ports(ptx, dev_filter);
        let mut port_results: Vec<ports::PortInfo> = Vec::new();
        while let Ok(msg) = prx.recv() {
            match msg {
                ports::PortScanMessage::Found(info) => port_results.push(info),
                ports::PortScanMessage::Complete => break,
                ports::PortScanMessage::Error(e) => eprintln!("Error: {}", e),
            }
        }
        port_results.sort_by_key(|p| p.port);
        println!(
            "{:<8} {:<6} {:<8} {:<16} STATE",
            "PORT", "PROTO", "PID", "PROCESS"
        );
        for p in &port_results {
            let proto = match p.protocol {
                ports::Protocol::Tcp => "TCP",
                ports::Protocol::Udp => "UDP",
            };
            println!(
                "{:<8} {:<6} {:<8} {:<16} {}",
                p.port, proto, p.pid, p.process_name, p.state
            );
        }
        return Ok(());
    }

    let min_size = resolve_min_size(cli.min_size, &config.min_size).unwrap_or_else(|e| {
        eprintln!("Config error: {e}");
        std::process::exit(1);
    });
    let scan_params = scanner::ScanParams {
        root,
        targets,
        skip,
        include_hidden: cli.hidden,
        include_tracked: cli.include_tracked,
    };
    let rx = scanner::spawn_scan(scan_params.clone());

    // Handle --dry-run: accumulate results with stats, then print
    if cli.dry_run {
        let mut results: Vec<scanner::ScanResult> = Vec::new();
        for msg in rx {
            match msg {
                ScanMessage::Found(r) => results.push(r),
                ScanMessage::Complete => break,
                _ => {}
            }
        }
        results.retain(|r| r.size >= min_size);
        results.sort_by_key(|r| std::cmp::Reverse(r.size));
        for result in &results {
            println!(
                "{}\t{}\t{}",
                format_size(result.size),
                result.target_name,
                result.path.display()
            );
        }
        return Ok(());
    }

    let mut terminal = ratatui::init();
    let mut app = App::new(rx, config);
    app.prune.scan_params = Some(scan_params);
    app.prune.refresh_disk_free();
    app.prune.min_size = min_size;
    if cli.ports {
        app.active_tool = Tool::Ports;
        app.ensure_ports_initialized();
    }
    let result = run(&mut terminal, &mut app);
    ratatui::restore();

    if app.prune.items_deleted > 0 {
        println!(
            "lazyprune: deleted {} items, freed {}",
            app.prune.items_deleted,
            format_size(app.prune.total_deleted),
        );
    }

    result
}

/// Absolute, canonical root: global caches (`~/...`) are only shown when under it,
/// which a relative root like `.` would never match. Kept as is when it doesn't exist.
fn resolve_root(root: PathBuf) -> PathBuf {
    std::fs::canonicalize(&root).unwrap_or(root)
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    while !app.exit {
        match (app.active_tool, app.mode == AppMode::Processing) {
            (Tool::Prune, true) => app.poll_delete_results(),
            (Tool::Ports, true) => app.poll_kill_results(),
            (Tool::Prune, false) => {
                if app.mode == AppMode::Confirm {
                    app.prune.poll_server_check();
                }
                app.prune.poll_scan_results();
                app.prune.poll_tree_results();
                app.prune.maybe_start_tree_scan();
                if !app.prune.scan_complete || app.prune.tree_loading {
                    app.prune.scan_tick = app.prune.scan_tick.wrapping_add(1);
                }
            }
            (Tool::Ports, false) => {
                if let Some(ports) = app.ports.as_mut() {
                    ports.poll_scan_results();
                    if !ports.scan_complete {
                        ports.scan_tick = ports.scan_tick.wrapping_add(1);
                    }
                }
            }
        }

        terminal.draw(|frame| ui::render(frame, app))?;

        if event::poll(Duration::from_millis(50))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            handle_key(app, key);
        }
    }
    Ok(())
}

fn handle_key(app: &mut App, key: KeyEvent) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.exit = true;
        return;
    }
    match app.mode {
        AppMode::Normal => handle_normal_key(app, key),
        AppMode::Filter => match app.active_tool {
            Tool::Prune => handle_prune_filter_key(app, key.code),
            Tool::Ports => handle_ports_filter_key(app, key.code),
        },
        AppMode::Confirm => handle_confirm_key(app, key.code),
        AppMode::Help => handle_help_key(app, key.code),
        AppMode::Errors => handle_errors_key(app, key.code),
        // Only Ctrl+C is handled while deleting or killing
        AppMode::Processing => {}
    }
}

/// Keys shared by both tools, then the active panel's own keys.
fn handle_normal_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Tab => switch_tool(app, app.active_tool.other()),
        KeyCode::Char('1') => switch_tool(app, Tool::Prune),
        KeyCode::Char('2') => switch_tool(app, Tool::Ports),
        KeyCode::Char('q') => app.exit = true,
        KeyCode::Char('?') => app.mode = AppMode::Help,
        // Esc only closes things: quitting by accident is too easy otherwise
        KeyCode::Esc => app.focus = FocusPanel::List,
        // Panels, left to right: Side (Types/Filters), List, Details
        KeyCode::Char('h') | KeyCode::Left if app.focus == FocusPanel::Details => {
            app.focus = FocusPanel::List;
        }
        KeyCode::Char('h') | KeyCode::Left if app.focus == FocusPanel::List => {
            app.focus = FocusPanel::Side;
        }
        KeyCode::Char('l') | KeyCode::Right if app.focus == FocusPanel::Side => {
            app.focus = FocusPanel::List;
        }
        _ => match (app.active_tool, app.focus) {
            (Tool::Prune, FocusPanel::Side) => handle_prune_types_key(app, key),
            (Tool::Ports, FocusPanel::Side) => handle_ports_filters_key(app, key),
            (Tool::Prune, FocusPanel::List) => handle_prune_list_key(app, key),
            (Tool::Prune, FocusPanel::Details) => handle_prune_details_key(app, key.code),
            (Tool::Ports, FocusPanel::List) => handle_ports_list_key(app, key),
            (Tool::Ports, FocusPanel::Details) => {
                if key.code == KeyCode::Char('o') {
                    open_ports_current(app);
                }
            }
        },
    }
}

fn open_prune_current(app: &App) {
    if let Some(cmd) = app.prune.open_command() {
        open::spawn_detached(cmd);
    }
}

fn open_ports_current(app: &App) {
    if let Some(cmd) = app.ports.as_ref().and_then(|p| p.open_command()) {
        open::spawn_detached(cmd);
    }
}

fn switch_tool(app: &mut App, tool: Tool) {
    // Clear any active filter on the tool we're leaving
    match app.active_tool {
        Tool::Prune => {
            if !app.prune.filter_text.is_empty() {
                app.prune.filter_text.clear();
                app.prune.apply_filter();
            }
        }
        Tool::Ports => {
            if let Some(ref mut ports) = app.ports
                && !ports.filter_text.is_empty()
            {
                ports.filter_text.clear();
                ports.apply_filter();
            }
        }
    }
    app.active_tool = tool;
    app.mode = AppMode::Normal;
    app.focus = FocusPanel::List;
    if tool == Tool::Ports {
        app.ensure_ports_initialized();
    }
}

fn handle_confirm_key(app: &mut App, code: KeyCode) {
    match code {
        // Not before the check for running dev servers is over: its warning
        // must not be skipped by a quick Enter
        KeyCode::Enter => match app.active_tool {
            Tool::Prune if app.prune.server_check_done() => app.start_deleting(),
            Tool::Prune => {}
            Tool::Ports => app.start_killing(),
        },
        KeyCode::Esc => {
            app.mode = AppMode::Normal;
            app.prune.server_check = None;
        }
        _ => {}
    }
}

fn handle_help_key(app: &mut App, code: KeyCode) {
    if matches!(code, KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')) {
        app.mode = AppMode::Normal;
    }
}

fn handle_errors_key(app: &mut App, code: KeyCode) {
    if matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
        app.mode = AppMode::Normal;
    }
}

// ── Prune key handlers ──────────────────────────────────────────────────────

/// Keys acting on the whole Prune view or on the selection: the same in the
/// list and in the Types panel. False when `key` isn't one of them.
fn handle_prune_view_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.prune.toggle_select_all()
        }
        KeyCode::Char('v') => app.prune.invert_selection(),
        KeyCode::Char('s') => app.prune.cycle_sort(),
        KeyCode::Char('p') => app.prune.toggle_project_grouping(),
        KeyCode::Char('r') => {
            app.prune.rescan();
        }
        KeyCode::Char('a') => app.prune.toggle_show_small(),
        KeyCode::Char('/') => app.mode = AppMode::Filter,
        KeyCode::Char('d') if app.prune.selected_count() > 0 => {
            app.mode = AppMode::Confirm;
            app.prune.start_server_check();
        }
        _ => return false,
    }
    true
}

fn handle_prune_list_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => app.prune.next(),
        KeyCode::Char('k') | KeyCode::Up => app.prune.previous(),
        KeyCode::Char('g') | KeyCode::Home => app.prune.go_top(),
        KeyCode::Char('G') | KeyCode::End => app.prune.go_bottom(),
        KeyCode::Char(' ') => app.prune.toggle_selection(),
        KeyCode::Char('o') => open_prune_current(app),
        KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter => {
            if app.prune.current_item().is_some() {
                app.focus = FocusPanel::Details;
                app.prune.request_tree_scan();
            } else if app.prune.current_group_info().is_some() {
                app.focus = FocusPanel::Details;
                app.prune.request_group_tree_scan();
            }
        }
        _ => {
            handle_prune_view_key(app, key);
        }
    }
}

fn handle_prune_details_key(app: &mut App, code: KeyCode) {
    match code {
        KeyCode::Char('j') | KeyCode::Down => app.prune.tree_scroll_down(),
        KeyCode::Char('k') | KeyCode::Up => app.prune.tree_scroll_up(),
        KeyCode::Char('g') => app.prune.tree_scroll_top(),
        KeyCode::Char('G') => app.prune.tree_scroll_bottom(),
        KeyCode::Char('y') => app.prune.copy_path_to_clipboard(),
        KeyCode::Char('o') => open_prune_current(app),
        _ => {}
    }
}

/// Types panel: moving to a type filters the list at once
fn handle_prune_types_key(app: &mut App, key: KeyEvent) {
    let cursor = app.prune.type_cursor();
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => app.prune.select_type_row(cursor + 1),
        KeyCode::Char('k') | KeyCode::Up => app.prune.select_type_row(cursor.saturating_sub(1)),
        KeyCode::Char('g') | KeyCode::Home => app.prune.select_type_row(0),
        // Clamped to the last row
        KeyCode::Char('G') | KeyCode::End => app.prune.select_type_row(usize::MAX),
        // The list shows only this type: select or deselect all of it
        KeyCode::Char(' ') => app.prune.toggle_select_all(),
        _ => {
            handle_prune_view_key(app, key);
        }
    }
}

fn handle_prune_filter_key(app: &mut App, code: KeyCode) {
    match code {
        KeyCode::Esc => {
            app.prune.filter_text.clear();
            app.prune.apply_filter();
            app.mode = AppMode::Normal;
        }
        KeyCode::Enter => app.mode = AppMode::Normal,
        KeyCode::Backspace => {
            app.prune.filter_text.pop();
            app.prune.apply_filter();
        }
        KeyCode::Char(c) => {
            app.prune.filter_text.push(c);
            app.prune.apply_filter();
        }
        _ => {}
    }
}

// ── Ports key handlers ──────────────────────────────────────────────────────

/// Keys acting on the whole Ports view or on the selection: the same in the
/// list and in the Filters panel. False when `key` isn't one of them.
fn handle_ports_view_key(app: &mut App, key: KeyEvent) -> bool {
    let Some(ports) = app.ports.as_mut() else {
        return false;
    };
    match key.code {
        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            ports.toggle_select_all()
        }
        KeyCode::Char('v') => ports.invert_selection(),
        KeyCode::Char('s') => ports.cycle_sort(),
        KeyCode::Char('a') => ports.toggle_dev_filter(),
        KeyCode::Char('r') => ports.rescan(),
        KeyCode::Char('/') => app.mode = AppMode::Filter,
        KeyCode::Char('d') if ports.selected_count() > 0 => app.mode = AppMode::Confirm,
        _ => return false,
    }
    true
}

fn handle_ports_list_key(app: &mut App, key: KeyEvent) {
    let Some(ports) = app.ports.as_mut() else {
        return;
    };
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => ports.next(),
        KeyCode::Char('k') | KeyCode::Up => ports.previous(),
        KeyCode::Char('g') | KeyCode::Home => ports.go_top(),
        KeyCode::Char('G') | KeyCode::End => ports.go_bottom(),
        KeyCode::Char(' ') => {
            let pos = ports.list_state.selected().unwrap_or(0);
            ports.toggle_selection(pos);
        }
        KeyCode::Char('o') => open_ports_current(app),
        KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter if ports.current_item().is_some() => {
            app.focus = FocusPanel::Details;
        }
        _ => {
            handle_ports_view_key(app, key);
        }
    }
}

/// Filters panel: moving to a protocol filters the list at once; the dev
/// ports line toggles with Space or Enter
fn handle_ports_filters_key(app: &mut App, key: KeyEvent) {
    let Some(ports) = app.ports.as_mut() else {
        return;
    };
    let cursor = ports.filters_cursor;
    let on_dev_line = cursor == ports::PortsState::FILTERS_DEV_LINE;
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => ports.move_filters_cursor(cursor + 1),
        KeyCode::Char('k') | KeyCode::Up => ports.move_filters_cursor(cursor.saturating_sub(1)),
        KeyCode::Char('g') | KeyCode::Home => ports.move_filters_cursor(0),
        KeyCode::Char('G') | KeyCode::End => {
            ports.move_filters_cursor(ports::PortsState::FILTERS_DEV_LINE)
        }
        KeyCode::Char(' ') | KeyCode::Enter if on_dev_line => ports.toggle_dev_filter(),
        // The list shows only this protocol: select or deselect all of it
        KeyCode::Char(' ') => ports.toggle_select_all(),
        _ => {
            handle_ports_view_key(app, key);
        }
    }
}

fn handle_ports_filter_key(app: &mut App, code: KeyCode) {
    let Some(ports) = app.ports.as_mut() else {
        return;
    };
    match code {
        KeyCode::Esc => {
            ports.filter_text.clear();
            ports.apply_filter();
            app.mode = AppMode::Normal;
        }
        KeyCode::Enter => app.mode = AppMode::Normal,
        KeyCode::Backspace => {
            ports.filter_text.pop();
            ports.apply_filter();
        }
        KeyCode::Char(c) => {
            ports.filter_text.push(c);
            ports.apply_filter();
        }
        _ => {}
    }
}

pub fn format_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs >= 86400 * 365 {
        format!("{}y", secs / (86400 * 365))
    } else if secs >= 86400 * 30 {
        format!("{}mo", secs / (86400 * 30))
    } else if secs >= 86400 {
        format!("{}d", secs / 86400)
    } else if secs >= 3600 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}m", secs / 60)
    }
}

/// Parse a size like `1024`, `500K`, `100M`, `100MB` or `1.5G` (powers of 1024,
/// case-insensitive). A fraction needs a unit: bytes are whole.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let err = || format!("invalid size '{s}' (examples: 500K, 100M, 1.5G)");
    let lower = s.trim().to_lowercase();
    let without_b = lower.strip_suffix('b').unwrap_or(&lower);
    let (number, multiplier) = match without_b.char_indices().last() {
        Some((i, 'k')) => (&without_b[..i], 1u64 << 10),
        Some((i, 'm')) => (&without_b[..i], 1 << 20),
        Some((i, 'g')) => (&without_b[..i], 1 << 30),
        _ => return without_b.parse::<u64>().map_err(|_| err()),
    };
    match number.parse::<f64>() {
        Ok(n) if n.is_finite() && n >= 0.0 => Ok((n * multiplier as f64) as u64),
        _ => Err(err()),
    }
}

/// Minimum size in bytes: `--min-size` when given, else the config's `min_size`
pub fn resolve_min_size(cli: Option<u64>, config: &str) -> Result<u64, String> {
    match cli {
        Some(size) => Ok(size),
        None => parse_size(config).map_err(|e| format!("invalid min_size in config: {e}")),
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;

    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_size_bytes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(500), "500 B");
        assert_eq!(format_size(1023), "1023 B");
    }

    #[test]
    fn test_format_size_kb() {
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
    }

    #[test]
    fn test_format_size_mb() {
        assert_eq!(format_size(1_048_576), "1.0 MB");
        assert_eq!(format_size(524_288_000), "500.0 MB");
    }

    #[test]
    fn test_format_size_gb() {
        assert_eq!(format_size(1_073_741_824), "1.0 GB");
        assert_eq!(format_size(2_684_354_560), "2.5 GB");
    }

    #[test]
    fn test_cli_parses_dir_option() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["lazyprune", "-D", "src"]).unwrap();
        assert_eq!(cli.dir, Some(vec!["src".to_string()]));
    }

    #[test]
    fn test_cli_parses_multiple_dir_options() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["lazyprune", "-D", "src", "-D", "docs"]).unwrap();
        assert_eq!(cli.dir, Some(vec!["src".to_string(), "docs".to_string()]));
    }

    #[test]
    fn test_resolve_root_makes_path_canonical() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        // A relative root (`.`, `..`) must still contain the global caches under it
        let canonical = dir.path().canonicalize().unwrap();
        assert_eq!(resolve_root(dir.path().join("a/..")), canonical);
        // A missing path is kept as is: the scan then finds nothing
        let missing = PathBuf::from("/nonexistent/lazyprune");
        assert_eq!(resolve_root(missing.clone()), missing);
    }

    #[test]
    fn test_parse_size() {
        assert_eq!(parse_size("1024"), Ok(1024));
        assert_eq!(parse_size("0"), Ok(0));
        assert_eq!(parse_size("500k"), Ok(512_000));
        assert_eq!(parse_size("100M"), Ok(104_857_600));
        assert_eq!(parse_size("100MB"), Ok(104_857_600));
        assert_eq!(parse_size("1.5G"), Ok(1_610_612_736));
        assert_eq!(parse_size(" 2g "), Ok(2_147_483_648));
        for bad in ["", "abc", "-1M", "1T", "M", "1.5"] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_cli_parses_min_size() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["lazyprune", "--min-size", "1K"]).unwrap();
        assert_eq!(cli.min_size, Some(1024));
    }

    #[test]
    fn test_cli_dir_and_target_conflict() {
        use clap::Parser;
        let result = Cli::try_parse_from(["lazyprune", "-D", "src", "-t", "node"]);
        assert!(result.is_err());
    }

    use ports::{PortInfo, PortsState, Protocol};

    fn press(app: &mut App, code: KeyCode) {
        handle_key(app, KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// App with two prune items and two ports, no background scans running.
    fn test_app(tool: Tool) -> App {
        let (_tx, rx) = mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        app.prune.items = ["/a/node_modules", "/b/node_modules"]
            .iter()
            .map(|p| scanner::ScanResult {
                path: PathBuf::from(p),
                target_name: "node_modules".into(),
                size: 1,
                shared_size: 0,
                last_modified: None,
                file_count: 1,
                git_root: None,
            })
            .collect();
        app.prune.selected = vec![false; 2];
        app.prune.available_types = vec!["node_modules".into()];
        app.prune.apply_filter();

        let mut ports = PortsState::new();
        ports.items = [(3000, 1), (3001, 2)]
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
        ports.selected = vec![false; 2];
        ports.scan_complete = true;
        ports.apply_filter();
        app.ports = Some(ports);
        app.active_tool = tool;
        app
    }

    #[test]
    fn test_tool_switch_keys_from_every_panel() {
        for tool in [Tool::Prune, Tool::Ports] {
            for focus in [FocusPanel::Side, FocusPanel::List, FocusPanel::Details] {
                for (code, expected) in [
                    (
                        KeyCode::Tab,
                        if tool == Tool::Prune {
                            Tool::Ports
                        } else {
                            Tool::Prune
                        },
                    ),
                    (KeyCode::Char('1'), Tool::Prune),
                    (KeyCode::Char('2'), Tool::Ports),
                ] {
                    let mut app = test_app(tool);
                    app.focus = focus;
                    press(&mut app, code);
                    assert_eq!(app.active_tool, expected, "{tool:?} {focus:?} {code:?}");
                    assert_eq!(app.focus, FocusPanel::List);
                    assert_eq!(app.mode, AppMode::Normal);
                }
            }
        }
    }

    #[test]
    fn test_quit_and_back_keys() {
        for tool in [Tool::Prune, Tool::Ports] {
            for focus in [FocusPanel::Side, FocusPanel::List, FocusPanel::Details] {
                let mut app = test_app(tool);
                app.focus = focus;
                press(&mut app, KeyCode::Char('q'));
                assert!(app.exit, "q quits ({tool:?} {focus:?})");
            }
            // Esc closes things, it never quits: only q and Ctrl+C do
            let mut app = test_app(tool);
            press(&mut app, KeyCode::Esc);
            assert!(!app.exit, "Esc does not quit from the list ({tool:?})");
            for back in [KeyCode::Esc, KeyCode::Char('h'), KeyCode::Left] {
                let mut app = test_app(tool);
                app.focus = FocusPanel::Details;
                press(&mut app, back);
                assert!(!app.exit);
                assert_eq!(app.focus, FocusPanel::List, "{tool:?} {back:?}");
            }
        }
    }

    #[test]
    fn test_ctrl_a_toggles_select_all() {
        let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        for tool in [Tool::Prune, Tool::Ports] {
            let mut app = test_app(tool);
            let selected = |app: &App| match tool {
                Tool::Prune => app.prune.selected.clone(),
                Tool::Ports => app.ports.as_ref().unwrap().selected.clone(),
            };
            press(&mut app, KeyCode::Char(' '));
            handle_key(&mut app, ctrl_a);
            assert_eq!(
                selected(&app),
                vec![true, true],
                "{tool:?}: selects the rest"
            );
            handle_key(&mut app, ctrl_a);
            assert_eq!(selected(&app), vec![false, false], "{tool:?}: all -> none");
            handle_key(&mut app, ctrl_a);
            assert_eq!(selected(&app), vec![true, true], "{tool:?}: none -> all");
        }
    }

    #[test]
    fn test_ports_list_keys() {
        let mut app = test_app(Tool::Ports);
        let cursor = |app: &App| app.ports.as_ref().unwrap().list_state.selected();
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(cursor(&app), Some(1));
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(cursor(&app), Some(0));
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(cursor(&app), Some(1));
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(cursor(&app), Some(0));

        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Normal, "d needs a selection");
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.ports.as_ref().unwrap().selected, vec![true, false]);
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(app.ports.as_ref().unwrap().selected, vec![false, true]);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.ports.as_ref().unwrap().selected, vec![true, true]);
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Confirm);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, AppMode::Normal);

        press(&mut app, KeyCode::Char('s'));
        assert_eq!(
            app.ports.as_ref().unwrap().sort_mode,
            ports::PortsSortMode::PortDesc
        );

        press(&mut app, KeyCode::Char('t'));
        assert_eq!(
            app.mode,
            AppMode::Normal,
            "t is gone: the Filters panel filters"
        );

        press(&mut app, KeyCode::Char('/'));
        assert_eq!(app.mode, AppMode::Filter);
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('0'));
        press(&mut app, KeyCode::Char('0'));
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(app.ports.as_ref().unwrap().filter_text, "3001");
        assert_eq!(app.ports.as_ref().unwrap().filtered_indices.len(), 1);
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ports.as_ref().unwrap().filter_text, "300");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.ports.as_ref().unwrap().filter_text, "");

        press(&mut app, KeyCode::Char('?'));
        assert_eq!(app.mode, AppMode::Help);
        press(&mut app, KeyCode::Char('q'));
        assert_eq!(app.mode, AppMode::Normal);
        assert!(!app.exit, "q closes help");

        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, FocusPanel::Details);
    }

    #[test]
    fn test_resolve_min_size() {
        assert_eq!(resolve_min_size(None, "10M"), Ok(10 * 1024 * 1024));
        assert_eq!(resolve_min_size(Some(0), "10M"), Ok(0));
        assert!(resolve_min_size(None, "big").is_err());
    }

    #[test]
    fn test_a_toggles_small_items_in_prune() {
        let mut app = test_app(Tool::Prune);
        press(&mut app, KeyCode::Char('a'));
        assert!(app.prune.show_small);
        press(&mut app, KeyCode::Char('a'));
        assert!(!app.prune.show_small);
    }

    #[test]
    fn test_ports_filters_panel_keys() {
        let mut app = test_app(Tool::Ports);
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.focus, FocusPanel::Side);
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(
            app.ports.as_ref().unwrap().protocol_filter,
            Some(Protocol::Tcp)
        );
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(app.ports.as_ref().unwrap().filters_cursor, 3);
        let before = app.ports.as_ref().unwrap().dev_filter_active;
        press(&mut app, KeyCode::Char(' '));
        let ports = app.ports.as_ref().unwrap();
        assert_eq!(ports.dev_filter_active, !before);
        assert!(!ports.scan_complete, "toggling the dev filter rescans");
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.focus, FocusPanel::List);
    }

    #[test]
    fn test_ports_rescan_keys() {
        let mut app = test_app(Tool::Ports);
        press(&mut app, KeyCode::Char('r'));
        assert!(!app.ports.as_ref().unwrap().scan_complete);
        let before = app.ports.as_ref().unwrap().dev_filter_active;
        press(&mut app, KeyCode::Char('a'));
        assert_eq!(app.ports.as_ref().unwrap().dev_filter_active, !before);
    }

    #[test]
    fn test_prune_focus_moves_between_panels() {
        let mut app = test_app(Tool::Prune);
        let steps = [
            (KeyCode::Char('h'), FocusPanel::Side),
            (KeyCode::Char('h'), FocusPanel::Side),
            (KeyCode::Char('l'), FocusPanel::List),
            (KeyCode::Char('l'), FocusPanel::Details),
            (KeyCode::Char('h'), FocusPanel::List),
            (KeyCode::Left, FocusPanel::Side),
            (KeyCode::Right, FocusPanel::List),
        ];
        for (code, expected) in steps {
            press(&mut app, code);
            assert_eq!(app.focus, expected, "{code:?}");
        }
        app.focus = FocusPanel::Side;
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.focus, FocusPanel::List);
        assert!(!app.exit);
    }

    #[test]
    fn test_prune_types_panel_keys_filter_live() {
        let mut app = test_app(Tool::Prune);
        // Two types: node_modules (seen first), then dist; same size
        app.prune.items[1].target_name = "dist".into();
        app.prune.apply_filter();
        app.focus = FocusPanel::Side;
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.prune.type_filter.as_deref(), Some("node_modules"));
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.prune.type_filter, None);
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(app.prune.type_filter.as_deref(), Some("dist"));
        press(&mut app, KeyCode::Char('g'));
        assert_eq!(app.prune.type_filter, None);
    }

    #[test]
    fn test_space_in_types_selects_the_whole_type() {
        let mut app = test_app(Tool::Prune);
        app.prune.items[1].target_name = "dist".into();
        app.prune.apply_filter();
        app.focus = FocusPanel::Side;
        press(&mut app, KeyCode::Char('j')); // node_modules
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.prune.selected, vec![true, false]);
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.prune.selected, vec![false, false]);
        press(&mut app, KeyCode::Char('g')); // All
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.prune.selected, vec![true, true]);
    }

    #[test]
    fn test_space_in_types_never_selects_hidden_items() {
        let mut app = test_app(Tool::Prune);
        app.prune.filter_text = "/a/".into(); // hides /b/node_modules
        app.prune.apply_filter();
        app.focus = FocusPanel::Side;
        press(&mut app, KeyCode::Char(' ')); // on All
        assert_eq!(app.prune.selected, vec![true, false]);
    }

    #[test]
    fn test_view_keys_work_from_types_panel() {
        let mut app = test_app(Tool::Prune);
        app.focus = FocusPanel::Side;
        press(&mut app, KeyCode::Char('s'));
        assert_eq!(app.prune.sort_mode, app::SortMode::SizeAsc);
        press(&mut app, KeyCode::Char('a'));
        assert!(app.prune.show_small);
        press(&mut app, KeyCode::Char('p'));
        assert!(app.prune.project_grouping);
        press(&mut app, KeyCode::Char('/'));
        assert_eq!(app.mode, AppMode::Filter);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, AppMode::Normal);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Confirm);
        assert_eq!(app.focus, FocusPanel::Side);
    }

    #[test]
    fn test_view_keys_work_from_filters_panel() {
        let mut app = test_app(Tool::Ports);
        // One TCP port (3000) and one UDP port (3001)
        app.ports.as_mut().unwrap().items[1].protocol = Protocol::Udp;
        app.ports.as_mut().unwrap().apply_filter();
        press(&mut app, KeyCode::Char('h'));
        press(&mut app, KeyCode::Char('s'));
        assert_eq!(
            app.ports.as_ref().unwrap().sort_mode,
            ports::PortsSortMode::PortDesc
        );
        press(&mut app, KeyCode::Char('j')); // TCP
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.ports.as_ref().unwrap().selected, vec![true, false]);
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Confirm);
    }

    #[test]
    fn test_enter_waits_for_server_check() {
        let mut app = test_app(Tool::Prune);
        press(&mut app, KeyCode::Char(' '));
        app.mode = AppMode::Confirm;
        let (_tx, rx) = mpsc::channel();
        app.prune.server_check = Some(app::ServerCheck::Running { rx, found: vec![] });
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.mode, AppMode::Confirm, "still checking");
        app.prune.server_check = Some(app::ServerCheck::Done(vec![]));
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.mode, AppMode::Processing);
    }

    #[test]
    fn test_d_starts_a_fresh_server_check() {
        let mut app = test_app(Tool::Prune);
        press(&mut app, KeyCode::Char(' '));
        app.prune.server_check = Some(app::ServerCheck::Done(vec![]));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Confirm);
        assert!(matches!(
            app.prune.server_check,
            Some(app::ServerCheck::Running { .. })
        ));
        press(&mut app, KeyCode::Esc);
        assert!(app.prune.server_check.is_none(), "Esc drops the check");
    }

    #[test]
    fn test_prune_list_keys() {
        let mut app = test_app(Tool::Prune);
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Normal, "d needs a selection");
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, AppMode::Confirm);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, AppMode::Normal);

        press(&mut app, KeyCode::Char('t'));
        assert_eq!(
            app.mode,
            AppMode::Normal,
            "t is gone: the Types panel filters"
        );

        press(&mut app, KeyCode::Char('p'));
        assert!(app.prune.project_grouping);
        press(&mut app, KeyCode::Char('s'));
        assert_eq!(app.prune.sort_mode, app::SortMode::SizeAsc);

        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Char('b'));
        press(&mut app, KeyCode::Char('/'));
        assert_eq!(app.prune.filter_text, "b/");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.prune.filter_text, "b/", "Enter keeps the filter");

        press(&mut app, KeyCode::Char('?'));
        assert_eq!(app.mode, AppMode::Help);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, AppMode::Normal);

        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.focus, FocusPanel::Details);
    }

    #[test]
    fn test_errors_popup_keys() {
        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')] {
            let mut app = test_app(Tool::Prune);
            app.mode = AppMode::Errors;
            press(&mut app, code);
            assert_eq!(app.mode, AppMode::Normal, "{code:?}");
            assert!(!app.exit);
        }
    }

    #[test]
    fn test_ctrl_c_quits_from_any_mode() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for tool in [Tool::Prune, Tool::Ports] {
            for mode in [
                AppMode::Normal,
                AppMode::Filter,
                AppMode::Confirm,
                AppMode::Processing,
                AppMode::Help,
                AppMode::Errors,
            ] {
                let (_tx, rx) = mpsc::channel();
                let mut app = App::new(rx, Config::load(None).unwrap());
                app.active_tool = tool;
                app.mode = mode;
                handle_key(&mut app, ctrl_c);
                assert!(app.exit, "Ctrl+C should quit ({tool:?}, {mode:?})");
            }
        }
    }
}
