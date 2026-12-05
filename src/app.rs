use crate::config::{Config, parse_port_filter};
use crate::ports::{PortInfo, PortScanMessage, PortsState};
use crate::scanner::{ScanMessage, ScanParams, ScanResult};
use ratatui::widgets::ListState;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

/// Files of one item being deleted: how many the scan saw, how many are gone
pub struct FileProgress {
    pub total: u64,
    pub done: Arc<AtomicU64>,
}

/// Delete a directory tree like `fs::remove_dir_all`, counting the files removed
/// (not dirs nor symlinks, like the scan) so that progress can be shown.
/// A symlink is removed, never followed. Read-only dirs are made writable first.
fn remove_dir_counting(path: &Path, files_done: &AtomicU64) -> std::io::Result<()> {
    make_owner_writable(path)?;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            remove_dir_counting(&entry.path(), files_done)?;
        } else {
            std::fs::remove_file(entry.path())?;
            if !file_type.is_symlink() {
                files_done.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    std::fs::remove_dir(path)
}

/// Delete one selected item, or nothing at all when its parent is read-only:
/// its contents would go but not the item itself (e.g. a `dist` inside a
/// read-only Go module), leaving it emptied and its owner broken.
fn delete_target(path: &Path, files_done: &AtomicU64) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        nix::unistd::access(parent, nix::unistd::AccessFlags::W_OK)
            .map_err(std::io::Error::from)?;
    }
    remove_dir_counting(path, files_done)
}

/// Let the owner remove a read-only directory's entries, like `go clean -modcache`
/// does for the Go module cache. Fails when the user isn't the owner.
fn make_owner_writable(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::symlink_metadata(dir)?.permissions().mode();
    if mode & 0o200 == 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode | 0o200))?;
    }
    Ok(())
}

pub enum DeleteMessage {
    Deleting { idx: usize, path: String },
    Deleted { idx: usize, size: u64 },
    Error { idx: usize, err: String },
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SortMode {
    SizeDesc,
    SizeAsc,
    Name,
    DateDesc,
    DateAsc,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::SizeDesc => SortMode::SizeAsc,
            SortMode::SizeAsc => SortMode::Name,
            SortMode::Name => SortMode::DateDesc,
            SortMode::DateDesc => SortMode::DateAsc,
            SortMode::DateAsc => SortMode::SizeDesc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::SizeDesc => "Size \u{2193}",
            SortMode::SizeAsc => "Size \u{2191}",
            SortMode::Name => "Name",
            SortMode::DateDesc => "Date \u{2193}",
            SortMode::DateAsc => "Date \u{2191}",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AppMode {
    Normal,
    Filter,
    Confirm,
    Processing,
    Help,
    Errors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Prune,
    Ports,
}

impl Tool {
    pub fn other(self) -> Self {
        match self {
            Tool::Prune => Tool::Ports,
            Tool::Ports => Tool::Prune,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FocusPanel {
    /// The tool's side panel: Types (Prune) or Filters (Ports)
    Side,
    List,
    Details,
}

/// A process listening on ports from inside a project being deleted
#[derive(Debug, Clone, PartialEq)]
pub struct RunningServer {
    pub process: String,
    pub ports: Vec<u16>,
    pub cwd: std::path::PathBuf,
}

/// Looking for dev servers running in the projects about to be deleted
pub enum ServerCheck {
    Running {
        rx: mpsc::Receiver<PortScanMessage>,
        found: Vec<PortInfo>,
    },
    Done(Vec<RunningServer>),
    Failed(String),
}

/// The project an item belongs to: its git repo, else its parent dir. None
/// for home and the root: every process under them would seem to use it.
pub fn item_project_dir(item: &ScanResult, home: Option<&Path>) -> Option<std::path::PathBuf> {
    let is_top = |p: &Path| p.parent().is_none() || Some(p) == home;
    // A versioned home (dotfiles) is no project: back to the item's own dir
    let project = match &item.git_root {
        Some(root) if !is_top(root) => root.clone(),
        _ => item.path.parent()?.to_path_buf(),
    };
    (!is_top(&project)).then_some(project)
}

/// Processes whose working directory is inside one of `projects`, one per
/// process with its ports, by first port
pub fn servers_in(ports: &[PortInfo], projects: &[std::path::PathBuf]) -> Vec<RunningServer> {
    let mut by_pid: std::collections::BTreeMap<u32, RunningServer> = Default::default();
    for port in ports {
        let Some(cwd) = &port.details.cwd else {
            continue;
        };
        if !projects.iter().any(|p| cwd.starts_with(p)) {
            continue;
        }
        by_pid
            .entry(port.pid)
            .or_insert_with(|| RunningServer {
                process: port.process_name.clone(),
                ports: vec![],
                cwd: cwd.clone(),
            })
            .ports
            .push(port.port);
    }
    let mut servers: Vec<RunningServer> = by_pid.into_values().collect();
    for server in &mut servers {
        server.ports.sort_unstable();
        server.ports.dedup();
    }
    servers.sort_by_key(|s| s.ports.first().copied());
    servers
}

/// A line of the Types panel: all shown items (`name` None) or one type
#[derive(Debug, Clone, PartialEq)]
pub struct TypeRow {
    pub name: Option<String>,
    pub count: usize,
    pub size: u64,
}

/// A row of the prune list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Row {
    /// Project header, followed by the project's items (project grouping)
    Group,
    /// Index into `PruneState::items`
    Item(usize),
}

impl Row {
    /// Item indices of the group whose header is at `rows[header]`.
    pub fn group_members(rows: &[Row], header: usize) -> Vec<usize> {
        rows.iter()
            .skip(header + 1)
            .map_while(|row| match row {
                Row::Item(i) => Some(*i),
                Row::Group => None,
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct TreeEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_last: bool,
    pub parent_is_last: Vec<bool>,
}

#[derive(Debug, Clone)]
pub struct TreeData {
    pub entries: Vec<TreeEntry>,
    pub top_dirs: Vec<(String, u64)>,
    pub project_type: Option<String>,
}

pub struct GroupInfo {
    pub name: String,
    pub path: std::path::PathBuf,
    pub total_size: u64,
    pub targets: Vec<(String, String, u64)>, // (target_name, relative_path, size)
}

pub struct PruneState {
    pub items: Vec<ScanResult>,
    /// Visible rows in display order: filtered, sorted, optionally grouped
    pub rows: Vec<Row>,
    pub selected: Vec<bool>,
    pub list_state: ListState,
    pub sort_mode: SortMode,
    pub filter_text: String,
    pub type_filter: Option<String>,
    pub scan_rx: Option<mpsc::Receiver<ScanMessage>>,
    pub scan_complete: bool,
    pub dirs_scanned: u64,
    pub total_deleted: u64,
    pub items_deleted: usize,
    pub scan_tick: u8,
    pub available_types: Vec<String>,
    pub delete_rx: Option<mpsc::Receiver<DeleteMessage>>,
    pub delete_total: usize,
    pub delete_progress: usize,
    /// Deletions started but not finished (index, path), oldest first.
    /// Deletions run in parallel, so several can be in progress at once.
    pub delete_in_progress: Vec<(usize, String)>,
    /// Files to delete and deleted so far, per item being deleted (by index)
    pub delete_files: std::collections::HashMap<usize, FileProgress>,
    pub delete_errors: Vec<String>,
    pub delete_done_indices: Vec<usize>,
    pub project_grouping: bool,
    pub tree_cache: std::collections::HashMap<std::path::PathBuf, TreeData>,
    pub tree_rx: Option<mpsc::Receiver<(std::path::PathBuf, TreeData)>>,
    pub tree_loading: bool,
    pub tree_scroll: u16,
    /// Rows of the tree preview, measured at render time
    pub tree_view_height: std::cell::Cell<u16>,
    pub tree_debounce_at: Option<std::time::Instant>,
    pub tree_requested_path: Option<std::path::PathBuf>,
    /// Parameters of the running scan, to run it again (None in tests)
    pub scan_params: Option<ScanParams>,
    /// Items smaller than this (in bytes) are hidden, unless `show_small`
    pub min_size: u64,
    /// Show the items under `min_size` too (toggled with `a`)
    pub show_small: bool,
    /// Dev servers running in the projects of the selection, checked when
    /// the delete confirmation opens
    pub server_check: Option<ServerCheck>,
    /// Free space on the disk holding the scan root (None when unknown)
    pub disk_free: Option<u64>,
}

pub struct App {
    pub active_tool: Tool,
    pub prune: PruneState,
    pub ports: Option<PortsState>,
    pub mode: AppMode,
    pub focus: FocusPanel,
    pub exit: bool,
    pub config: Config,
}

impl PruneState {
    pub fn new(scan_rx: mpsc::Receiver<ScanMessage>) -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(0));
        *list_state.offset_mut() = 0;
        Self {
            items: Vec::new(),
            rows: Vec::new(),
            selected: Vec::new(),
            list_state,
            sort_mode: SortMode::SizeDesc,
            filter_text: String::new(),
            type_filter: None,
            scan_rx: Some(scan_rx),
            scan_complete: false,
            dirs_scanned: 0,
            total_deleted: 0,
            items_deleted: 0,
            scan_tick: 0,
            available_types: Vec::new(),
            delete_rx: None,
            delete_total: 0,
            delete_progress: 0,
            delete_in_progress: Vec::new(),
            delete_files: std::collections::HashMap::new(),
            delete_errors: Vec::new(),
            delete_done_indices: Vec::new(),
            project_grouping: false,
            tree_cache: std::collections::HashMap::new(),
            tree_rx: None,
            tree_loading: false,
            tree_scroll: 0,
            tree_view_height: std::cell::Cell::new(0),
            tree_debounce_at: None,
            tree_requested_path: None,
            scan_params: None,
            min_size: 0,
            show_small: false,
            server_check: None,
            disk_free: None,
        }
    }

    /// Run the scan again with the same parameters, starting over like at startup.
    /// View settings (sort, grouping, text filter) and the freed total are kept.
    /// Returns false when ignored: no parameters, or a scan still running.
    pub fn rescan(&mut self) -> bool {
        let Some(params) = self.scan_params.clone() else {
            return false;
        };
        if !self.scan_complete {
            return false;
        }
        self.items.clear();
        self.selected.clear();
        self.rows.clear();
        self.available_types.clear();
        self.type_filter = None;
        self.dirs_scanned = 0;
        self.scan_complete = false;
        self.tree_cache.clear();
        self.tree_requested_path = None;
        self.tree_scroll = 0;
        self.list_state.select(Some(0));
        self.scan_rx = Some(crate::scanner::spawn_scan(params));
        self.refresh_disk_free();
        true
    }

    /// Command opening the row under the cursor: an item is revealed in the
    /// file manager, a project header opens the project dir
    pub fn open_command(&self) -> Option<std::process::Command> {
        if let Some(item) = self.current_item() {
            return Some(crate::open::reveal_command(&item.path));
        }
        let group = self.current_group_info()?;
        Some(crate::open::open_command(group.path.as_os_str()))
    }

    /// Read the free space of the disk holding the scan root again
    pub fn refresh_disk_free(&mut self) {
        self.disk_free = self
            .scan_params
            .as_ref()
            .and_then(|p| crate::scanner::free_space(&p.root));
    }

    /// Drain the scan channel non-blocking, adding results and tracking progress.
    pub fn poll_scan_results(&mut self) {
        let rx = match self.scan_rx.as_ref() {
            Some(rx) => rx,
            None => return,
        };

        // Grouped rows can't be appended in place: rebuild once per batch
        let mut regroup = false;
        loop {
            match rx.try_recv() {
                Ok(msg) => match msg {
                    ScanMessage::Found(result) => {
                        if self.shows_size(&result)
                            && !self.available_types.contains(&result.target_name)
                        {
                            self.available_types.push(result.target_name.clone());
                        }
                        let idx = self.items.len();
                        self.items.push(result);
                        self.selected.push(false);
                        // Append the row if it passes the filter (no sort yet)
                        let item = &self.items[idx];
                        if self.project_grouping {
                            regroup = true;
                        } else if self.item_passes_filter(item) {
                            self.rows.push(Row::Item(idx));
                            // ratatui clears the selection while the list is empty
                            if self.list_state.selected().is_none() {
                                self.list_state.select(Some(0));
                            }
                        }
                    }
                    ScanMessage::Complete => {
                        self.scan_complete = true;
                        self.scan_rx = None;
                        self.apply_filter();
                        return;
                    }
                    ScanMessage::Progress { dirs_scanned } => {
                        self.dirs_scanned = dirs_scanned;
                    }
                },
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.scan_complete = true;
                    self.scan_rx = None;
                    self.apply_filter();
                    return;
                }
            }
        }

        if regroup {
            self.apply_filter();
        }
    }

    /// Get the item currently under the cursor.
    pub fn current_item(&self) -> Option<&ScanResult> {
        match self.rows.get(self.list_state.selected()?)? {
            Row::Item(i) => self.items.get(*i),
            Row::Group => None,
        }
    }

    fn is_group(&self, pos: usize) -> bool {
        self.rows.get(pos) == Some(&Row::Group)
    }

    /// Get group info when cursor is on a separator.
    pub fn current_group_info(&self) -> Option<GroupInfo> {
        let idx = self.list_state.selected()?;
        if !self.is_group(idx) {
            return None;
        }

        let group_item_indices = Row::group_members(&self.rows, idx);

        if group_item_indices.is_empty() {
            return None;
        }

        let first_item = &self.items[group_item_indices[0]];

        let project_path = first_item.git_root.clone().unwrap_or_else(|| {
            first_item
                .path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default()
        });

        let name = project_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
            .to_string();

        let total_size: u64 = group_item_indices.iter().map(|&i| self.items[i].size).sum();

        let targets: Vec<(String, String, u64)> = group_item_indices
            .iter()
            .map(|&i| {
                let item = &self.items[i];
                let rel_path = item
                    .path
                    .strip_prefix(&project_path)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| item.path.to_string_lossy().to_string());
                (item.target_name.clone(), rel_path, item.size)
            })
            .collect();

        Some(GroupInfo {
            name,
            path: project_path,
            total_size,
            targets,
        })
    }

    /// Move cursor down with bounds clamping.
    pub fn next(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let current = self.list_state.selected().unwrap_or(0);
        self.list_state
            .select(Some((current + 1).min(self.rows.len() - 1)));
        self.request_preview();
    }

    /// Move cursor up with bounds clamping.
    pub fn previous(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let current = self.list_state.selected().unwrap_or(0);
        self.list_state.select(Some(current.saturating_sub(1)));
        self.request_preview();
    }

    /// Jump to top of list.
    pub fn go_top(&mut self) {
        if !self.rows.is_empty() {
            self.list_state.select(Some(0));
        }
        self.request_preview();
    }

    /// Jump to bottom of list.
    pub fn go_bottom(&mut self) {
        if !self.rows.is_empty() {
            self.list_state.select(Some(self.rows.len() - 1));
        }
        self.request_preview();
    }

    /// Reset the tree preview and request the one of the row under the cursor.
    fn request_preview(&mut self) {
        self.tree_scroll = 0;
        if self.is_group(self.list_state.selected().unwrap_or(0)) {
            self.request_group_tree_scan();
        } else {
            self.request_tree_scan();
        }
    }

    /// Toggle selection of the current item.
    pub fn toggle_selection(&mut self) {
        let Some(pos) = self.list_state.selected() else {
            return;
        };
        match self.rows.get(pos) {
            Some(Row::Group) => {
                // Toggle the whole group
                let group_items = Row::group_members(&self.rows, pos);
                let all_selected = group_items.iter().all(|&i| self.selected[i]);
                for i in group_items {
                    self.selected[i] = !all_selected;
                }
            }
            Some(&Row::Item(i)) => self.selected[i] = !self.selected[i],
            None => {}
        }
    }

    /// Select all visible (filtered) items, or deselect them when they all already are.
    pub fn toggle_select_all(&mut self) {
        let visible: Vec<usize> = self
            .rows
            .iter()
            .filter_map(|&row| match row {
                Row::Item(i) => Some(i),
                _ => None,
            })
            .collect();
        let select = !visible.iter().all(|&i| self.selected[i]);
        for i in visible {
            self.selected[i] = select;
        }
    }

    /// Invert selection of all visible (filtered) items.
    pub fn invert_selection(&mut self) {
        for &row in &self.rows {
            if let Row::Item(i) = row {
                self.selected[i] = !self.selected[i];
            }
        }
    }

    /// Cycle to the next sort mode, re-sort, and re-filter.
    pub fn cycle_sort(&mut self) {
        self.sort_mode = self.sort_mode.next();
        self.apply_filter();
    }

    /// Toggle project grouping on/off, re-sort and re-filter.
    pub fn toggle_project_grouping(&mut self) {
        self.project_grouping = !self.project_grouping;
        self.apply_filter();
    }

    /// Return references to all selected items.
    pub fn selected_items(&self) -> Vec<&ScanResult> {
        self.items
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected.get(*i).copied().unwrap_or(false))
            .map(|(_, item)| item)
            .collect()
    }

    /// Total size of all selected items.
    pub fn selected_size(&self) -> u64 {
        self.selected_items().iter().map(|r| r.size).sum()
    }

    /// Start the deletion process: spawn a background thread that sends progress via channel.
    /// Indices are processed in descending order so that `items.remove(idx)` doesn't
    /// invalidate remaining indices.
    /// Returns false when nothing is selected.
    pub fn start_deleting(&mut self) -> bool {
        let mut indices: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.selected[i])
            .collect();
        indices.reverse();

        if indices.is_empty() {
            return false;
        }

        self.delete_total = indices.len();
        self.delete_progress = 0;
        self.delete_in_progress = Vec::new();
        self.delete_files.clear();
        self.delete_errors = Vec::new();
        self.delete_done_indices = Vec::new();

        let items_to_delete: Vec<(usize, std::path::PathBuf, u64, Arc<AtomicU64>)> = indices
            .iter()
            .map(|&i| {
                let done = Arc::new(AtomicU64::new(0));
                let total = self.items[i].file_count;
                let progress = FileProgress {
                    total,
                    done: Arc::clone(&done),
                };
                self.delete_files.insert(i, progress);
                (i, self.items[i].path.clone(), self.items[i].size, done)
            })
            .collect();

        let (tx, rx) = mpsc::channel();
        self.delete_rx = Some(rx);

        std::thread::spawn(move || {
            use rayon::prelude::*;
            items_to_delete
                .par_iter()
                .for_each(|(idx, path, size, done)| {
                    let path_str = path.to_string_lossy().to_string();
                    let _ = tx.send(DeleteMessage::Deleting {
                        idx: *idx,
                        path: path_str,
                    });
                    match delete_target(path, done) {
                        Ok(()) => {
                            let _ = tx.send(DeleteMessage::Deleted {
                                idx: *idx,
                                size: *size,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(DeleteMessage::Error {
                                idx: *idx,
                                err: format!("{}: {e}", path.display()),
                            });
                        }
                    }
                });
            let _ = tx.send(DeleteMessage::Complete);
        });
        true
    }

    /// Files deleted so far and files to delete, over the whole deletion
    pub fn delete_files_progress(&self) -> (u64, u64) {
        self.delete_files.values().fold((0, 0), |(done, total), f| {
            let item_done = f.done.load(Ordering::Relaxed).min(f.total);
            (done + item_done, total + f.total)
        })
    }

    /// Share of an item's files already deleted, in percent (capped: the scan may be stale)
    pub fn item_delete_pct(&self, idx: usize) -> u64 {
        self.delete_files.get(&idx).map_or(0, |f| {
            f.done.load(Ordering::Relaxed).min(f.total) * 100 / f.total.max(1)
        })
    }

    /// Poll the deletion channel. Returns true once the deletion is over.
    pub fn poll_delete_results(&mut self) -> bool {
        let rx = match self.delete_rx.as_ref() {
            Some(rx) => rx,
            None => return false,
        };

        loop {
            match rx.try_recv() {
                Ok(msg) => match msg {
                    DeleteMessage::Deleting { idx, path } => {
                        self.delete_in_progress.push((idx, path));
                    }
                    DeleteMessage::Deleted { idx, size } => {
                        self.total_deleted += size;
                        self.items_deleted += 1;
                        self.delete_progress += 1;
                        self.delete_done_indices.push(idx);
                        self.delete_in_progress.retain(|(i, _)| *i != idx);
                    }
                    DeleteMessage::Error { idx, err } => {
                        self.delete_progress += 1;
                        self.delete_errors.push(err);
                        self.delete_in_progress.retain(|(i, _)| *i != idx);
                    }
                    DeleteMessage::Complete => {
                        self.delete_rx = None;
                        // Remove deleted items from highest index to lowest
                        self.delete_done_indices.sort_unstable();
                        self.delete_done_indices.dedup();
                        for &idx in self.delete_done_indices.iter().rev() {
                            self.items.remove(idx);
                            self.selected.remove(idx);
                        }
                        // Deselect all items (errored items stay in list but unselected)
                        self.selected.fill(false);
                        // apply_filter also drops types left without items, and a filter on one
                        self.tree_cache.clear();
                        self.apply_filter();
                        self.refresh_disk_free();
                        return true;
                    }
                },
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.delete_rx = None;
                    self.apply_filter();
                    self.refresh_disk_free();
                    return true;
                }
            }
        }

        false
    }

    /// False for an item hidden for being under `min_size`
    pub fn shows_size(&self, item: &ScanResult) -> bool {
        self.show_small || item.size >= self.min_size
    }

    /// Items hidden for being under `min_size`
    pub fn hidden_small_count(&self) -> usize {
        self.items.iter().filter(|i| !self.shows_size(i)).count()
    }

    /// Lines of the Types panel: All first, then each type by size, largest
    /// first; counts and sizes over the items `shows_size` keeps
    pub fn type_rows(&self) -> Vec<TypeRow> {
        let shown: Vec<&ScanResult> = self.items.iter().filter(|i| self.shows_size(i)).collect();
        let mut rows: Vec<TypeRow> = self
            .available_types
            .iter()
            .map(|name| {
                let of_type = shown.iter().filter(|i| &i.target_name == name);
                TypeRow {
                    name: Some(name.clone()),
                    count: of_type.clone().count(),
                    size: of_type.map(|i| i.size).sum(),
                }
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.size));
        rows.insert(
            0,
            TypeRow {
                name: None,
                count: shown.len(),
                size: shown.iter().map(|i| i.size).sum(),
            },
        );
        rows
    }

    /// Row of the Types panel matching the type filter (0, All, when there is
    /// none or its type is gone)
    pub fn type_cursor(&self) -> usize {
        self.type_rows()
            .iter()
            .position(|row| row.name == self.type_filter)
            .unwrap_or(0)
    }

    /// Filter the list by the type of a Types panel row (clamped)
    pub fn select_type_row(&mut self, row: usize) {
        let rows = self.type_rows();
        let row = row.min(rows.len() - 1);
        self.type_filter = rows[row].name.clone();
        self.apply_filter();
    }

    /// Selected items the filters keep out of the list
    pub fn hidden_selected_count(&self) -> usize {
        let visible: std::collections::HashSet<usize> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Item(i) => Some(*i),
                Row::Group => None,
            })
            .collect();
        self.selected
            .iter()
            .enumerate()
            .filter(|&(i, &selected)| selected && !visible.contains(&i))
            .count()
    }

    /// Look for dev servers running in the selection's projects (all listening
    /// ports, not only the dev range), in the background
    pub fn start_server_check(&mut self) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || crate::ports::scan_ports(tx, None));
        self.server_check = Some(ServerCheck::Running { rx, found: vec![] });
    }

    /// Collect the port scan; once over, keep the servers in the selection's projects
    pub fn poll_server_check(&mut self) {
        let Some(ServerCheck::Running { rx, found }) = self.server_check.as_mut() else {
            return;
        };
        let over = loop {
            match rx.try_recv() {
                Ok(PortScanMessage::Found(info)) => found.push(info),
                Ok(PortScanMessage::Error(err)) => break Some(Err(err)),
                Ok(PortScanMessage::Complete) | Err(mpsc::TryRecvError::Disconnected) => {
                    break Some(Ok(std::mem::take(found)));
                }
                Err(mpsc::TryRecvError::Empty) => break None,
            }
        };
        self.server_check = match over {
            None => return,
            Some(Err(err)) => Some(ServerCheck::Failed(err)),
            Some(Ok(ports)) => {
                // lsof gives resolved cwds, $HOME may go through a symlink
                let home = dirs::home_dir().map(|h| h.canonicalize().unwrap_or(h));
                let projects: Vec<std::path::PathBuf> = self
                    .selected_items()
                    .into_iter()
                    .filter_map(|item| item_project_dir(item, home.as_deref()))
                    .collect();
                Some(ServerCheck::Done(servers_in(&ports, &projects)))
            }
        };
    }

    /// False while the server check is still running
    pub fn server_check_done(&self) -> bool {
        !matches!(self.server_check, Some(ServerCheck::Running { .. }))
    }

    /// Show or hide the items under `min_size`
    pub fn toggle_show_small(&mut self) {
        self.show_small = !self.show_small;
        self.apply_filter();
    }

    /// Types with at least one shown item, in first-seen order; a type filter
    /// on a type no longer listed is cleared
    fn refresh_available_types(&mut self) {
        let mut types: Vec<String> = Vec::new();
        for item in self.items.iter().filter(|i| self.shows_size(i)) {
            if !types.contains(&item.target_name) {
                types.push(item.target_name.clone());
            }
        }
        self.available_types = types;
        if let Some(ref tf) = self.type_filter
            && !self.available_types.contains(tf)
        {
            self.type_filter = None;
        }
    }

    /// Count of selected items.
    pub fn selected_count(&self) -> usize {
        self.selected.iter().filter(|&&s| s).count()
    }

    /// Check if a single item passes the current text and type filters.
    fn item_passes_filter(&self, item: &ScanResult) -> bool {
        if !self.shows_size(item) {
            return false;
        }
        if !self.filter_text.is_empty() {
            let path_str = item.path.to_string_lossy().to_lowercase();
            if !path_str.contains(&self.filter_text.to_lowercase()) {
                return false;
            }
        }
        if let Some(ref tf) = self.type_filter
            && item.target_name != *tf
        {
            return false;
        }
        true
    }

    /// Rebuild rows: filter, sort, and optionally group.
    pub fn apply_filter(&mut self) {
        self.refresh_available_types();
        let mut base_indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.item_passes_filter(item))
            .map(|(i, _)| i)
            .collect();

        // Sort filtered indices by current sort mode (no item cloning)
        match self.sort_mode {
            SortMode::SizeDesc => {
                base_indices.sort_unstable_by(|&a, &b| self.items[b].size.cmp(&self.items[a].size))
            }
            SortMode::SizeAsc => {
                base_indices.sort_unstable_by(|&a, &b| self.items[a].size.cmp(&self.items[b].size))
            }
            SortMode::Name => base_indices.sort_unstable_by(|&a, &b| {
                self.items[a]
                    .path
                    .to_string_lossy()
                    .cmp(&self.items[b].path.to_string_lossy())
            }),
            SortMode::DateDesc => base_indices.sort_unstable_by(|&a, &b| {
                self.items[b]
                    .last_modified
                    .cmp(&self.items[a].last_modified)
            }),
            SortMode::DateAsc => base_indices.sort_unstable_by(|&a, &b| {
                self.items[a]
                    .last_modified
                    .cmp(&self.items[b].last_modified)
            }),
        }

        if self.project_grouping && !base_indices.is_empty() {
            use std::collections::HashMap;

            // Group indices by project key (git_root or parent).
            // Iterating sorted base_indices preserves sort order within each group.
            let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
            for &idx in &base_indices {
                let item = &self.items[idx];
                let key = item
                    .git_root
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| {
                        item.path
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default()
                    });
                groups.entry(key).or_default().push(idx);
            }

            // Sort groups by active sort mode
            let mut group_list: Vec<(String, Vec<usize>)> = groups.into_iter().collect();
            match self.sort_mode {
                SortMode::SizeDesc => {
                    group_list.sort_unstable_by(|a, b| {
                        let size_a: u64 = a.1.iter().map(|&i| self.items[i].size).sum();
                        let size_b: u64 = b.1.iter().map(|&i| self.items[i].size).sum();
                        size_b.cmp(&size_a).then_with(|| a.0.cmp(&b.0))
                    });
                }
                SortMode::SizeAsc => {
                    group_list.sort_unstable_by(|a, b| {
                        let size_a: u64 = a.1.iter().map(|&i| self.items[i].size).sum();
                        let size_b: u64 = b.1.iter().map(|&i| self.items[i].size).sum();
                        size_a.cmp(&size_b).then_with(|| a.0.cmp(&b.0))
                    });
                }
                SortMode::Name => {
                    group_list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                }
                SortMode::DateDesc => {
                    group_list.sort_unstable_by(|a, b| {
                        let date_a =
                            a.1.iter()
                                .filter_map(|&i| self.items[i].last_modified)
                                .max();
                        let date_b =
                            b.1.iter()
                                .filter_map(|&i| self.items[i].last_modified)
                                .max();
                        date_b.cmp(&date_a).then_with(|| a.0.cmp(&b.0))
                    });
                }
                SortMode::DateAsc => {
                    group_list.sort_unstable_by(|a, b| {
                        let date_a =
                            a.1.iter()
                                .filter_map(|&i| self.items[i].last_modified)
                                .min();
                        let date_b =
                            b.1.iter()
                                .filter_map(|&i| self.items[i].last_modified)
                                .min();
                        date_a.cmp(&date_b).then_with(|| a.0.cmp(&b.0))
                    });
                }
            }

            // Each group: a header row, then its items
            self.rows = Vec::new();
            for (_, group_indices) in &group_list {
                self.rows.push(Row::Group);
                self.rows
                    .extend(group_indices.iter().map(|&i| Row::Item(i)));
            }
        } else {
            self.rows = base_indices.into_iter().map(Row::Item).collect();
        }

        // Clamp cursor
        if self.rows.is_empty() {
            self.list_state.select(Some(0));
        } else {
            // Also restores a selection ratatui cleared while the list was empty
            let current = self.list_state.selected().unwrap_or(0);
            let last = self.rows.len() - 1;
            self.list_state.select(Some(current.min(last)));
        }
    }

    /// Request a tree scan for the current item with debounce.
    pub fn request_tree_scan(&mut self) {
        let item = match self.current_item() {
            Some(item) => item,
            None => return,
        };
        let path = item.path.clone();

        if self.tree_cache.contains_key(&path) {
            return;
        }

        self.tree_debounce_at =
            Some(std::time::Instant::now() + std::time::Duration::from_millis(200));
        self.tree_requested_path = Some(path);
    }

    /// Request a tree scan for the current group's project root.
    pub fn request_group_tree_scan(&mut self) {
        let info = match self.current_group_info() {
            Some(info) => info,
            None => return,
        };

        if self.tree_cache.contains_key(&info.path) {
            return;
        }

        self.tree_debounce_at =
            Some(std::time::Instant::now() + std::time::Duration::from_millis(200));
        self.tree_requested_path = Some(info.path);
    }

    /// Check if debounce timer has elapsed and launch the tree scan thread.
    pub fn maybe_start_tree_scan(&mut self) {
        let deadline = match self.tree_debounce_at {
            Some(d) => d,
            None => return,
        };

        // Keep the request pending until the running scan ends
        if std::time::Instant::now() < deadline || self.tree_loading {
            return;
        }

        let path = match self.tree_requested_path.take() {
            Some(p) => p,
            None => return,
        };
        self.tree_debounce_at = None;

        if self.tree_cache.contains_key(&path) {
            return;
        }

        self.tree_loading = true;
        let (tx, rx) = mpsc::channel();
        self.tree_rx = Some(rx);

        let scan_path = path.clone();
        std::thread::spawn(move || {
            let data = build_tree_data(&scan_path);
            let _ = tx.send((scan_path, data));
        });
    }

    /// Tree preview of the item or group under the cursor.
    fn current_tree(&self) -> Option<&TreeData> {
        match self.current_item() {
            Some(item) => self.tree_cache.get(&item.path),
            None => self.tree_cache.get(&self.current_group_info()?.path),
        }
    }

    /// Scroll offset that shows the last tree line at the bottom of the view.
    fn tree_max_scroll(&self) -> u16 {
        let total = self.current_tree().map_or(0, |d| d.entries.len()) as u16;
        total.saturating_sub(self.tree_view_height.get())
    }

    pub fn tree_scroll_down(&mut self) {
        self.tree_scroll = self
            .tree_scroll
            .saturating_add(1)
            .min(self.tree_max_scroll());
    }

    pub fn tree_scroll_up(&mut self) {
        self.tree_scroll = self.tree_scroll.saturating_sub(1);
    }

    pub fn tree_scroll_top(&mut self) {
        self.tree_scroll = 0;
    }

    pub fn tree_scroll_bottom(&mut self) {
        self.tree_scroll = self.tree_max_scroll();
    }

    pub fn copy_path_to_clipboard(&self) {
        if let Some(item) = self.current_item() {
            let path_str = item.path.to_string_lossy();
            let encoded = base64_encode(path_str.as_bytes());
            print!("\x1b]52;c;{}\x07", encoded);
        }
    }

    /// Poll for completed tree scan results.
    pub fn poll_tree_results(&mut self) {
        let rx = match self.tree_rx.as_ref() {
            Some(rx) => rx,
            None => return,
        };

        match rx.try_recv() {
            Ok((path, data)) => {
                self.tree_cache.insert(path, data);
                self.tree_loading = false;
                self.tree_rx = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.tree_loading = false;
                self.tree_rx = None;
            }
        }
    }
}

impl App {
    pub fn new(scan_rx: mpsc::Receiver<ScanMessage>, config: Config) -> Self {
        Self {
            prune: PruneState::new(scan_rx),
            active_tool: Tool::Prune,
            ports: None,
            mode: AppMode::Normal,
            focus: FocusPanel::List,
            exit: false,
            config,
        }
    }

    /// Lazily initialize PortsState and start the port scan if not yet done.
    pub fn ensure_ports_initialized(&mut self) {
        if self.ports.is_some() {
            return;
        }

        let dev_filter = if self.config.ports.dev_filter_enabled {
            Some(parse_port_filter(&self.config.ports.dev_filter))
        } else {
            None
        };

        let mut state = PortsState::new();
        if let Some(ref ports) = dev_filter {
            state.dev_filter_active = true;
            state.dev_filter_ports = ports.clone();
        }
        state.start_scan(dev_filter);
        self.ports = Some(state);
    }

    /// Start deleting the selected directories.
    pub fn start_deleting(&mut self) {
        if self.prune.start_deleting() {
            self.mode = AppMode::Processing;
        }
    }

    /// Poll the deletion channel and leave Processing mode once done.
    pub fn poll_delete_results(&mut self) {
        if self.prune.poll_delete_results() {
            self.mode = if self.prune.delete_errors.is_empty() {
                AppMode::Normal
            } else {
                AppMode::Errors
            };
        }
    }

    /// Start killing the selected ports' processes.
    pub fn start_killing(&mut self) {
        if let Some(ports) = self.ports.as_mut() {
            ports.start_killing();
            self.mode = AppMode::Processing;
        }
    }

    /// Poll the ports kill channel and leave Processing mode once done.
    pub fn poll_kill_results(&mut self) {
        let Some(ports) = self.ports.as_mut() else {
            return;
        };
        if ports.poll_kill_results() {
            self.mode = if ports.kill_errors.is_empty() {
                AppMode::Normal
            } else {
                AppMode::Errors
            };
        }
    }
}

/// Build tree data for a directory: depth-2 tree entries, top 3 sub-dirs, project type.
pub fn build_tree_data(path: &std::path::Path) -> TreeData {
    let mut entries = Vec::new();
    let mut dir_sizes: Vec<(String, u64)> = Vec::new();

    // Read depth-0 entries
    let mut children: Vec<(String, bool)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(path) {
        for entry in rd.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            children.push((name, is_dir));
        }
    }

    // Sort: dirs first, then files, alphabetical within each group
    children.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let max_entries = 15;
    let total_children = children.len();
    let truncated = total_children > max_entries;
    let show_children = if truncated {
        max_entries
    } else {
        total_children
    };

    for (i, (name, is_dir)) in children.iter().take(show_children).enumerate() {
        let is_last = !truncated && i == total_children - 1;
        entries.push(TreeEntry {
            name: name.clone(),
            is_dir: *is_dir,
            is_last,
            parent_is_last: vec![],
        });

        if *is_dir {
            let child_path = path.join(name);
            let size = crate::scanner::compute_dir_stats(&child_path).size;
            dir_sizes.push((name.clone(), size));

            let mut subchildren: Vec<(String, bool)> = Vec::new();
            if let Ok(rd) = std::fs::read_dir(&child_path) {
                for entry in rd.filter_map(|e| e.ok()) {
                    let sname = entry.file_name().to_string_lossy().to_string();
                    let sis_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
                    subchildren.push((sname, sis_dir));
                }
            }
            subchildren.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            let total_sub = subchildren.len();
            let sub_truncated = total_sub > max_entries;
            let show_sub = if sub_truncated {
                max_entries
            } else {
                total_sub
            };

            for (j, (sname, sis_dir)) in subchildren.iter().take(show_sub).enumerate() {
                let sub_is_last = !sub_truncated && j == total_sub - 1;
                entries.push(TreeEntry {
                    name: sname.clone(),
                    is_dir: *sis_dir,
                    is_last: sub_is_last,
                    parent_is_last: vec![is_last],
                });
            }
            if sub_truncated {
                let remaining = total_sub - max_entries;
                entries.push(TreeEntry {
                    name: format!("... ({} more)", remaining),
                    is_dir: false,
                    is_last: true,
                    parent_is_last: vec![is_last],
                });
            }
        }
    }
    if truncated {
        let remaining = total_children - max_entries;
        entries.push(TreeEntry {
            name: format!("... ({} more)", remaining),
            is_dir: false,
            is_last: true,
            parent_is_last: vec![],
        });
    }

    dir_sizes.sort_by_key(|d| std::cmp::Reverse(d.1));
    dir_sizes.truncate(3);

    let project_type = detect_project_type(path.parent().unwrap_or(path));

    TreeData {
        entries,
        top_dirs: dir_sizes,
        project_type,
    }
}

fn base64_encode(data: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        result.push(CHARS[((triple >> 18) & 0x3F) as usize] as char);
        result.push(CHARS[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            result.push(CHARS[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
        if chunk.len() > 2 {
            result.push(CHARS[(triple & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
    }
    result
}

pub(crate) fn detect_project_type(dir: &std::path::Path) -> Option<String> {
    let checks: &[(&str, &str)] = &[
        ("package.json", "Node.js"),
        ("Cargo.toml", "Rust"),
        ("Podfile", "iOS (CocoaPods)"),
        ("build.gradle", "Android/Java"),
        ("build.gradle.kts", "Android/Kotlin"),
        ("pyproject.toml", "Python"),
        ("requirements.txt", "Python"),
        ("go.mod", "Go"),
        ("Gemfile", "Ruby"),
    ];
    for (file, label) in checks {
        if dir.join(file).exists() {
            return Some(label.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc;

    /// Item indices in display order, without group headers.
    fn visible(app: &App) -> Vec<usize> {
        app.prune
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Item(i) => Some(*i),
                Row::Group => None,
            })
            .collect()
    }

    fn group_count(app: &App) -> usize {
        app.prune
            .rows
            .iter()
            .filter(|row| **row == Row::Group)
            .count()
    }

    fn make_result(name: &str, path: &str, size: u64) -> ScanResult {
        ScanResult {
            path: PathBuf::from(path),
            target_name: name.to_string(),
            size,
            shared_size: 0,
            last_modified: None,
            file_count: 0,
            git_root: None,
        }
    }

    fn tree_with(n: usize) -> TreeData {
        TreeData {
            entries: (0..n)
                .map(|i| TreeEntry {
                    name: format!("e{i}"),
                    is_dir: false,
                    is_last: i == n - 1,
                    parent_is_last: vec![],
                })
                .collect(),
            top_dirs: vec![],
            project_type: None,
        }
    }

    #[test]
    fn test_tree_scroll_stops_at_end() {
        let mut app = make_test_app(vec![make_result("node_modules", "/a/node_modules", 1)]);
        app.prune
            .tree_cache
            .insert(PathBuf::from("/a/node_modules"), tree_with(30));
        app.prune.tree_view_height.set(10);
        for _ in 0..100 {
            app.prune.tree_scroll_down();
        }
        assert_eq!(app.prune.tree_scroll, 20);
    }

    #[test]
    fn test_tree_scroll_bottom_uses_view_height() {
        let mut app = make_test_app(vec![make_result("node_modules", "/a/node_modules", 1)]);
        app.prune
            .tree_cache
            .insert(PathBuf::from("/a/node_modules"), tree_with(30));
        app.prune.tree_view_height.set(12);
        app.prune.tree_scroll_bottom();
        assert_eq!(app.prune.tree_scroll, 18);
    }

    #[test]
    fn test_tree_scroll_bottom_on_group() {
        let mut app = make_test_app(vec![make_result("node_modules", "/a/node_modules", 1)]);
        app.prune.toggle_project_grouping();
        app.prune.list_state.select(Some(0)); // group header of /a
        app.prune
            .tree_cache
            .insert(PathBuf::from("/a"), tree_with(30));
        app.prune.tree_view_height.set(10);
        app.prune.tree_scroll_bottom();
        assert_eq!(app.prune.tree_scroll, 20);
    }

    #[test]
    fn test_grouping_during_scan_keeps_projects_apart() {
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        tx.send(ScanMessage::Found(make_result(
            "node_modules",
            "/a/node_modules",
            2,
        )))
        .unwrap();
        app.prune.poll_scan_results();
        app.prune.toggle_project_grouping();

        // Another project's result streams in while grouping is on
        tx.send(ScanMessage::Found(make_result(
            "node_modules",
            "/b/node_modules",
            1,
        )))
        .unwrap();
        app.prune.poll_scan_results();
        assert_eq!(group_count(&app), 2);

        // Selecting project /a must not select /b
        // items[0] is /a, the first result
        let a_header = (0..app.prune.rows.len())
            .find(|&pos| {
                app.prune.rows[pos] == Row::Group && app.prune.rows[pos + 1] == Row::Item(0)
            })
            .unwrap();
        app.prune.list_state.select(Some(a_header));
        app.prune.toggle_selection();
        let selected: Vec<_> = app
            .prune
            .selected_items()
            .iter()
            .map(|i| i.path.clone())
            .collect();
        assert_eq!(selected, vec![PathBuf::from("/a/node_modules")]);
    }

    #[test]
    fn test_first_item_selected_once_results_arrive() {
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        // The first frame is drawn before the scan finds anything
        let backend = ratatui::backend::TestBackend::new(80, 20);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::render(f, &mut app)).unwrap();

        for path in ["/a/node_modules", "/b/node_modules"] {
            let result = make_result("node_modules", path, 1);
            tx.send(ScanMessage::Found(result)).unwrap();
        }
        app.prune.poll_scan_results();
        let current = |app: &App| app.prune.current_item().map(|i| i.path.clone());
        assert_eq!(current(&app), Some(PathBuf::from("/a/node_modules")));
        app.prune.next();
        assert_eq!(current(&app), Some(PathBuf::from("/b/node_modules")));
    }

    #[test]
    fn test_tree_request_waits_for_running_scan() {
        let mut app = make_test_app(vec![]);
        let b = PathBuf::from("/b/node_modules");
        // A tree scan for another item is still running when B's debounce expires
        app.prune.tree_loading = true;
        app.prune.tree_requested_path = Some(b.clone());
        app.prune.tree_debounce_at = Some(std::time::Instant::now());

        app.prune.maybe_start_tree_scan();
        assert_eq!(app.prune.tree_requested_path, Some(b));

        // Once the running scan ends, B's scan starts
        app.prune.tree_loading = false;
        app.prune.maybe_start_tree_scan();
        assert!(app.prune.tree_loading);
        assert_eq!(app.prune.tree_requested_path, None);
    }

    #[test]
    fn test_deleting_last_item_of_a_type_drops_the_type() {
        let dir = tempfile::tempdir().unwrap();
        let pods = dir.path().join("ios/Pods");
        let nm = dir.path().join("web/node_modules");
        std::fs::create_dir_all(&pods).unwrap();
        std::fs::create_dir_all(&nm).unwrap();
        let mut app = make_test_app(vec![
            make_result("node_modules", nm.to_str().unwrap(), 1),
            make_result("Pods", pods.to_str().unwrap(), 1),
        ]);
        app.prune.available_types = vec!["node_modules".into(), "Pods".into()];
        app.prune.type_filter = Some("Pods".into());
        app.prune.selected[1] = true;

        app.start_deleting();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.mode == AppMode::Processing && std::time::Instant::now() < deadline {
            app.poll_delete_results();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(!pods.exists());
        assert_eq!(app.prune.available_types, vec!["node_modules".to_string()]);
        assert_eq!(app.prune.type_filter, None);
        assert_eq!(visible(&app).len(), 1);
    }

    #[test]
    fn test_failed_delete_shows_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone/node_modules");
        let missing_str = missing.to_str().unwrap();
        let mut app = make_test_app(vec![make_result("node_modules", missing_str, 10)]);
        app.prune.selected[0] = true;
        app.start_deleting();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.mode == AppMode::Processing && std::time::Instant::now() < deadline {
            app.poll_delete_results();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(app.mode, AppMode::Errors);
        assert_eq!(app.prune.delete_errors.len(), 1);
        assert!(app.prune.delete_errors[0].contains(missing_str));
    }

    #[test]
    fn test_delete_progress_tracks_items_still_running() {
        // Parallel deletions all start at once, then finish in any order
        let mut app = make_test_app(vec![]);
        let (tx, rx) = mpsc::channel();
        app.prune.delete_rx = Some(rx);
        let running = |app: &App| -> Vec<String> {
            let in_progress = &app.prune.delete_in_progress;
            in_progress.iter().map(|(_, p)| p.clone()).collect()
        };
        for (idx, path) in [(2, "/a"), (1, "/b"), (0, "/c")] {
            let path = path.to_string();
            tx.send(DeleteMessage::Deleting { idx, path }).unwrap();
        }
        app.prune.poll_delete_results();
        assert_eq!(running(&app), vec!["/a", "/b", "/c"]);

        // The last one started finishes first: it is no longer shown
        tx.send(DeleteMessage::Deleted { idx: 0, size: 1 }).unwrap();
        app.prune.poll_delete_results();
        assert_eq!(running(&app), vec!["/a", "/b"]);

        // A failure ends an item too
        let err = "/a: Permission denied".to_string();
        tx.send(DeleteMessage::Error { idx: 2, err }).unwrap();
        app.prune.poll_delete_results();
        assert_eq!(running(&app), vec!["/b"]);
    }

    #[test]
    fn test_delete_target_leaves_it_whole_when_parent_is_read_only() {
        use std::os::unix::fs::PermissionsExt;
        // A `dist` inside a read-only Go module: emptying it would corrupt the module
        let tmp = tempfile::tempdir().unwrap();
        let module = tmp.path().join("pkg@v1");
        std::fs::create_dir_all(module.join("dist")).unwrap();
        std::fs::write(module.join("dist/app.js"), "x").unwrap();
        std::fs::set_permissions(&module, std::fs::Permissions::from_mode(0o555)).unwrap();

        let done = AtomicU64::new(0);
        let result = delete_target(&module.join("dist"), &done);
        let still_there = module.join("dist/app.js").exists();
        std::fs::set_permissions(&module, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(result.is_err());
        assert!(still_there);
        assert_eq!(done.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn test_remove_dir_counting_handles_read_only_dirs() {
        use std::os::unix::fs::PermissionsExt;
        // Go module cache layout: read-only module dirs holding read-only files
        let tmp = tempfile::tempdir().unwrap();
        let module = tmp.path().join("mod/pkg@v1");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("f.go"), "package f").unwrap();
        std::fs::set_permissions(module.join("f.go"), std::fs::Permissions::from_mode(0o444))
            .unwrap();
        std::fs::set_permissions(&module, std::fs::Permissions::from_mode(0o555)).unwrap();

        let done = AtomicU64::new(0);
        remove_dir_counting(&tmp.path().join("mod"), &done).unwrap();
        assert!(!tmp.path().join("mod").exists());
        assert_eq!(done.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_remove_dir_counting_counts_files_and_keeps_symlink_targets() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("node_modules");
        std::fs::create_dir_all(target.join("a/b")).unwrap();
        for f in ["x", "a/y", "a/b/z"] {
            std::fs::write(target.join(f), "1").unwrap();
        }
        // A symlink is removed, never followed: its target must survive
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep"), "1").unwrap();
        std::os::unix::fs::symlink(&outside, target.join("a/link")).unwrap();

        let done = AtomicU64::new(0);
        remove_dir_counting(&target, &done).unwrap();

        assert!(!target.exists());
        assert!(outside.join("keep").exists());
        // Files only, like the scan's file count: no dirs, no symlinks
        assert_eq!(done.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn test_delete_files_progress_is_bounded() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicU64;
        let mut app = make_test_app(vec![]);
        let progress = |total, done| FileProgress {
            total,
            done: Arc::new(AtomicU64::new(done)),
        };
        // More files than the scan saw (it may be stale): capped at 100%
        app.prune.delete_files.insert(0, progress(10, 25));
        app.prune.delete_files.insert(1, progress(200, 50));
        // An empty dir has nothing to count
        app.prune.delete_files.insert(2, progress(0, 0));

        assert_eq!(app.prune.delete_files_progress(), (60, 210));
        assert_eq!(app.prune.item_delete_pct(0), 100);
        assert_eq!(app.prune.item_delete_pct(1), 25);
        assert_eq!(app.prune.item_delete_pct(2), 0);
    }

    #[test]
    fn test_delete_tracks_files_until_done() {
        let dir = tempfile::tempdir().unwrap();
        let nm = dir.path().join("web/node_modules");
        std::fs::create_dir_all(&nm).unwrap();
        for f in ["a", "b", "c"] {
            std::fs::write(nm.join(f), "1").unwrap();
        }
        let mut item = make_result("node_modules", nm.to_str().unwrap(), 1);
        item.file_count = 3;
        let mut app = make_test_app(vec![item]);
        app.prune.selected[0] = true;

        app.start_deleting();
        assert_eq!(app.prune.delete_files_progress().1, 3);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.mode == AppMode::Processing && std::time::Instant::now() < deadline {
            app.poll_delete_results();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(!nm.exists());
        assert_eq!(app.prune.delete_files_progress(), (3, 3));
    }

    #[test]
    fn test_failed_kill_shows_errors() {
        let mut ports = PortsState::new();
        let (tx, rx) = mpsc::channel();
        ports.kill_rx = Some(rx);
        tx.send(crate::ports::KillMessage::Error {
            port: 3000,
            pid: 1,
            error: "EPERM".into(),
        })
        .unwrap();
        drop(tx);
        let mut app = make_test_app(vec![]);
        app.ports = Some(ports);
        app.active_tool = Tool::Ports;
        app.mode = AppMode::Processing;
        app.poll_kill_results();
        assert_eq!(app.mode, AppMode::Errors);
    }

    /// Poll the scan channel until the scan completes (fails after 5 s).
    fn wait_for_scan(app: &mut App) {
        let start = std::time::Instant::now();
        while !app.prune.scan_complete {
            assert!(start.elapsed().as_secs() < 5, "scan did not complete");
            app.prune.poll_scan_results();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A project `p` with a package.json and a node_modules holding one file.
    fn tree_with_one_target() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("p/node_modules")).unwrap();
        std::fs::write(dir.path().join("p/package.json"), "{}").unwrap();
        std::fs::write(dir.path().join("p/node_modules/f"), "x").unwrap();
        dir
    }

    fn params_for(root: &std::path::Path) -> crate::scanner::ScanParams {
        crate::scanner::ScanParams {
            root: root.canonicalize().unwrap(),
            targets: vec![crate::targets::Target {
                name: "node_modules".into(),
                dirs: vec!["node_modules".into()],
                indicators: vec!["package.json".into()],
                paths: vec![],
            }],
            skip: vec![],
            include_hidden: false,
            include_tracked: false,
        }
    }

    fn item_paths(app: &App) -> Vec<PathBuf> {
        app.prune.items.iter().map(|i| i.path.clone()).collect()
    }

    #[test]
    fn test_rescan_replaces_items_and_clears_selection() {
        let tmp = tree_with_one_target();
        let mut app = make_test_app(vec![make_result("node_modules", "/gone/node_modules", 1)]);
        app.prune.selected = vec![true];
        app.prune.scan_complete = true;
        app.prune.total_deleted = 42;
        app.prune.type_filter = Some("node_modules".into());
        app.prune.scan_params = Some(params_for(tmp.path()));

        assert!(app.prune.rescan());
        assert!(!app.prune.scan_complete);
        wait_for_scan(&mut app);

        let root = tmp.path().canonicalize().unwrap();
        assert_eq!(item_paths(&app), vec![root.join("p/node_modules")]);
        assert_eq!(app.prune.selected, vec![false]);
        assert_eq!(app.prune.total_deleted, 42);
        assert_eq!(app.prune.type_filter, None);
    }

    #[test]
    fn test_rescan_ignored_while_scanning() {
        let tmp = tree_with_one_target();
        let mut app = make_test_app(vec![]);
        app.prune.scan_complete = false;
        app.prune.scan_params = Some(params_for(tmp.path()));
        assert!(!app.prune.rescan());
    }

    /// Prune state with a 500-byte node_modules and a 10-byte dist, min size 100
    fn app_with_small_item() -> App {
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(rx, Config::load(None).unwrap());
        app.prune.min_size = 100;
        tx.send(ScanMessage::Found(make_result(
            "node_modules",
            "/a/node_modules",
            500,
        )))
        .unwrap();
        tx.send(ScanMessage::Found(make_result("dist", "/a/dist", 10)))
            .unwrap();
        tx.send(ScanMessage::Complete).unwrap();
        app.prune.poll_scan_results();
        app
    }

    #[test]
    fn test_min_size_hides_small_items_and_their_type() {
        let app = app_with_small_item();
        assert_eq!(app.prune.items.len(), 2);
        assert_eq!(visible(&app).len(), 1);
        assert_eq!(app.prune.available_types, vec!["node_modules".to_string()]);
        assert_eq!(app.prune.hidden_small_count(), 1);
    }

    #[test]
    fn test_toggle_show_small_reveals_hidden_items() {
        let mut app = app_with_small_item();
        app.prune.toggle_show_small();
        assert_eq!(visible(&app).len(), 2);
        assert_eq!(app.prune.available_types.len(), 2);
        assert_eq!(app.prune.hidden_small_count(), 0);
        app.prune.toggle_show_small();
        assert_eq!(visible(&app).len(), 1);
    }

    #[test]
    fn test_hiding_small_items_clears_a_filter_on_their_type() {
        let mut app = app_with_small_item();
        app.prune.toggle_show_small();
        app.prune.type_filter = Some("dist".into());
        app.prune.apply_filter();
        app.prune.toggle_show_small();
        assert_eq!(app.prune.type_filter, None);
    }

    #[test]
    fn test_open_command_on_item_reveals_it() {
        let app = make_test_app(vec![make_result("node_modules", "/a/node_modules", 1)]);
        let cmd = app.prune.open_command().unwrap();
        let expected = crate::open::reveal_command(std::path::Path::new("/a/node_modules"));
        assert_eq!(cmd.get_program(), expected.get_program());
        assert_eq!(
            crate::open::command_args(&cmd),
            crate::open::command_args(&expected)
        );
    }

    #[test]
    fn test_open_command_on_group_opens_project() {
        let mut item = make_result("node_modules", "/projects/my-app/node_modules", 1);
        item.git_root = Some(PathBuf::from("/projects/my-app"));
        let mut app = make_test_app(vec![item]);
        app.prune.project_grouping = true;
        app.prune.apply_filter();
        app.prune.list_state.select(Some(0));
        assert!(app.prune.current_group_info().is_some());

        let cmd = app.prune.open_command().unwrap();
        let expected = crate::open::open_command("/projects/my-app".as_ref());
        assert_eq!(cmd.get_program(), expected.get_program());
        assert_eq!(
            crate::open::command_args(&cmd),
            crate::open::command_args(&expected)
        );
    }

    #[test]
    fn test_open_command_on_empty_list_is_none() {
        let app = make_test_app(vec![]);
        assert!(app.prune.open_command().is_none());
    }

    fn three_items_app() -> App {
        make_test_app(vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("dist", "/b/dist", 300),
            make_result("node_modules", "/c/node_modules", 50),
        ])
    }

    fn row_names(app: &App) -> Vec<Option<String>> {
        app.prune.type_rows().into_iter().map(|r| r.name).collect()
    }

    #[test]
    fn test_type_rows_all_first_then_by_size() {
        let app = three_items_app();
        let rows = app.prune.type_rows();
        assert_eq!(
            row_names(&app),
            vec![None, Some("dist".into()), Some("node_modules".into())]
        );
        assert_eq!((rows[0].count, rows[0].size), (3, 450));
        assert_eq!((rows[1].count, rows[1].size), (1, 300));
        assert_eq!((rows[2].count, rows[2].size), (2, 150));
    }

    #[test]
    fn test_select_type_row_filters_and_all_clears() {
        let mut app = three_items_app();
        app.prune.select_type_row(1);
        assert_eq!(app.prune.type_filter.as_deref(), Some("dist"));
        assert_eq!(visible(&app), vec![1]);
        app.prune.select_type_row(0);
        assert_eq!(app.prune.type_filter, None);
        assert_eq!(visible(&app).len(), 3);
        // Out of range is clamped to the last row
        app.prune.select_type_row(99);
        assert_eq!(app.prune.type_filter.as_deref(), Some("node_modules"));
    }

    #[test]
    fn test_type_cursor_follows_filter_when_order_changes() {
        let mut app = three_items_app();
        app.prune.select_type_row(1); // dist, the largest type
        app.prune.items[0].size = 1000; // node_modules grows past it
        assert_eq!(row_names(&app)[1].as_deref(), Some("node_modules"));
        assert_eq!(app.prune.type_cursor(), 2);
        assert_eq!(row_names(&app)[2].as_deref(), Some("dist"));
    }

    #[test]
    fn test_type_cursor_on_vanished_type_is_all() {
        let mut app = three_items_app();
        app.prune.type_filter = Some("gone".into());
        assert_eq!(app.prune.type_cursor(), 0);
        app.prune.apply_filter();
        assert_eq!(app.prune.type_filter, None);
    }

    #[test]
    fn test_hidden_selected_count() {
        let mut app = three_items_app();
        app.prune.selected[0] = true;
        assert_eq!(app.prune.hidden_selected_count(), 0);
        app.prune.filter_text = "/b/".into();
        app.prune.apply_filter();
        assert_eq!(app.prune.hidden_selected_count(), 1);
    }

    fn listening(pid: u32, port: u16, process: &str, cwd: &str) -> crate::ports::PortInfo {
        crate::ports::PortInfo {
            port,
            protocol: crate::ports::Protocol::Tcp,
            pid,
            process_name: process.into(),
            command: String::new(),
            user: "me".into(),
            state: "LISTEN".into(),
            connections: 0,
            details: crate::ports::ProcessDetails {
                cwd: Some(PathBuf::from(cwd)),
                ..Default::default()
            },
        }
    }

    #[test]
    fn test_item_project_dir() {
        let home = PathBuf::from("/home/me");
        let mut item = make_result("node_modules", "/p/foo/apps/web/node_modules", 1);
        assert_eq!(
            item_project_dir(&item, Some(&home)),
            Some(PathBuf::from("/p/foo/apps/web"))
        );
        item.git_root = Some(PathBuf::from("/p/foo"));
        assert_eq!(
            item_project_dir(&item, Some(&home)),
            Some(PathBuf::from("/p/foo"))
        );
        // A project at home or at the root would match every process under it
        let stray = make_result("node_modules", "/home/me/node_modules", 1);
        assert_eq!(item_project_dir(&stray, Some(&home)), None);
        let at_root = make_result("node_modules", "/node_modules", 1);
        assert_eq!(item_project_dir(&at_root, Some(&home)), None);
        // A versioned home is no project: back to the item's own dir
        let mut in_dotfiles = make_result("node_modules", "/home/me/proj/node_modules", 1);
        in_dotfiles.git_root = Some(home.clone());
        assert_eq!(
            item_project_dir(&in_dotfiles, Some(&home)),
            Some(PathBuf::from("/home/me/proj"))
        );
    }

    #[test]
    fn test_servers_in_projects() {
        let ports = vec![
            listening(1, 3001, "node", "/p/foo"),
            listening(1, 3000, "node", "/p/foo"),
            listening(2, 5173, "vite", "/p/bar/apps/web"),
            listening(3, 8080, "java", "/q"),
            // Same prefix, other dir: no match
            listening(4, 9000, "node", "/p/foobar"),
        ];
        let projects = vec![PathBuf::from("/p/foo"), PathBuf::from("/p/bar")];
        assert_eq!(
            servers_in(&ports, &projects),
            vec![
                RunningServer {
                    process: "node".into(),
                    ports: vec![3000, 3001],
                    cwd: PathBuf::from("/p/foo"),
                },
                RunningServer {
                    process: "vite".into(),
                    ports: vec![5173],
                    cwd: PathBuf::from("/p/bar/apps/web"),
                },
            ]
        );
    }

    #[test]
    fn test_poll_server_check_matches_selected_items() {
        let mut item = make_result("node_modules", "/p/foo/node_modules", 1);
        item.git_root = Some(PathBuf::from("/p/foo"));
        let mut app = make_test_app(vec![item, make_result("dist", "/p/other/dist", 1)]);
        app.prune.selected = vec![true, false];
        let (tx, rx) = mpsc::channel();
        app.prune.server_check = Some(ServerCheck::Running { rx, found: vec![] });
        assert!(!app.prune.server_check_done());
        tx.send(PortScanMessage::Found(listening(
            7,
            3000,
            "node",
            "/p/foo/web",
        )))
        .unwrap();
        tx.send(PortScanMessage::Found(listening(
            8, 4000, "node", "/p/other",
        )))
        .unwrap();
        tx.send(PortScanMessage::Complete).unwrap();
        app.prune.poll_server_check();
        assert!(app.prune.server_check_done());
        match &app.prune.server_check {
            Some(ServerCheck::Done(servers)) => {
                assert_eq!(servers.len(), 1);
                assert_eq!(servers[0].ports, vec![3000]);
            }
            _ => panic!("check not done"),
        }
    }

    #[test]
    fn test_poll_server_check_reports_scan_error() {
        let mut app = make_test_app(vec![make_result("dist", "/p/x/dist", 1)]);
        let (tx, rx) = mpsc::channel();
        app.prune.server_check = Some(ServerCheck::Running { rx, found: vec![] });
        tx.send(PortScanMessage::Error("lsof failed".into()))
            .unwrap();
        app.prune.poll_server_check();
        assert!(matches!(
            app.prune.server_check,
            Some(ServerCheck::Failed(_))
        ));
        assert!(app.prune.server_check_done());
    }

    #[test]
    fn test_rescan_ignored_without_params() {
        let mut app = make_test_app(vec![]);
        app.prune.scan_complete = true;
        assert!(!app.prune.rescan());
    }

    #[test]
    fn test_rescan_with_grouping_selects_a_row() {
        let tmp = tree_with_one_target();
        let mut app = make_test_app(vec![]);
        app.prune.scan_complete = true;
        app.prune.project_grouping = true;
        app.prune.scan_params = Some(params_for(tmp.path()));

        assert!(app.prune.rescan());
        wait_for_scan(&mut app);

        assert!(app.prune.list_state.selected().is_some());
        assert!(app.prune.current_group_info().is_some() || app.prune.current_item().is_some());
    }

    fn make_test_app(items: Vec<ScanResult>) -> App {
        let (tx, rx) = mpsc::channel();
        drop(tx);
        let n = items.len();
        let config = Config::load(None).unwrap();
        let mut app = App::new(rx, config);
        app.prune.items = items;
        app.prune.selected = vec![false; n];
        app.prune.apply_filter();
        app
    }

    #[test]
    fn test_sort_by_size_desc() {
        let mut app = make_test_app(vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("node_modules", "/b/node_modules", 500),
            make_result("node_modules", "/c/node_modules", 200),
        ]);

        app.prune.sort_mode = SortMode::SizeDesc;
        app.prune.apply_filter();

        assert_eq!(app.prune.items[visible(&app)[0]].size, 500);
        assert_eq!(app.prune.items[visible(&app)[1]].size, 200);
        assert_eq!(app.prune.items[visible(&app)[2]].size, 100);
    }

    #[test]
    fn test_filter_by_text() {
        let mut app = make_test_app(vec![
            make_result("node_modules", "/projects/web/node_modules", 100),
            make_result("node_modules", "/projects/api/node_modules", 200),
            make_result("Pods", "/projects/ios/Pods", 300),
        ]);

        app.prune.filter_text = "api".to_string();
        app.prune.apply_filter();

        assert_eq!(visible(&app).len(), 1);
        assert_eq!(
            app.prune.items[visible(&app)[0]].path.to_string_lossy(),
            "/projects/api/node_modules"
        );
    }

    #[test]
    fn test_filter_by_type() {
        let mut app = make_test_app(vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("Pods", "/b/Pods", 200),
            make_result("node_modules", "/c/node_modules", 300),
        ]);

        app.prune.type_filter = Some("Pods".to_string());
        app.prune.apply_filter();

        assert_eq!(visible(&app).len(), 1);
        assert_eq!(app.prune.items[visible(&app)[0]].target_name, "Pods");
    }

    #[test]
    fn test_toggle_selection() {
        let mut app = make_test_app(vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("node_modules", "/b/node_modules", 200),
        ]);

        // Cursor is at 0
        app.prune.list_state.select(Some(0));
        app.prune.toggle_selection();
        let idx = visible(&app)[0];
        assert!(app.prune.selected[idx]);

        // Toggle again to deselect
        app.prune.toggle_selection();
        assert!(!app.prune.selected[idx]);
    }

    #[test]
    fn test_toggle_select_all_only_touches_visible_items() {
        let mut app = make_test_app(vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("node_modules", "/b/node_modules", 200),
            make_result("Pods", "/c/Pods", 300),
        ]);
        // /c/Pods is selected, then hidden by a filter
        let pods = app.prune.items.iter().position(|i| i.target_name == "Pods");
        let pods = pods.unwrap();
        app.prune.selected[pods] = true;
        app.prune.filter_text = "node_modules".to_string();
        app.prune.apply_filter();

        app.prune.toggle_select_all();
        assert_eq!(app.prune.selected_count(), 3);
        // All visible items selected: deselect them, keep the hidden one
        app.prune.toggle_select_all();
        assert_eq!(app.prune.selected_count(), 1);
        assert!(app.prune.selected[pods]);
    }

    #[test]
    fn test_invert_selection() {
        let mut app = make_test_app(vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("node_modules", "/b/node_modules", 200),
            make_result("Pods", "/c/Pods", 300),
        ]);

        // Select first item
        let first_idx = visible(&app)[0];
        app.prune.selected[first_idx] = true;

        app.prune.invert_selection();

        assert!(!app.prune.selected[visible(&app)[0]]);
        assert!(app.prune.selected[visible(&app)[1]]);
        assert!(app.prune.selected[visible(&app)[2]]);
    }

    #[test]
    fn test_tree_data_from_dir() {
        use tempfile::TempDir;
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("alpha/sub1")).unwrap();
        std::fs::create_dir_all(dir.path().join("beta")).unwrap();
        std::fs::write(dir.path().join("alpha/sub1/file.txt"), "x".repeat(1000)).unwrap();
        std::fs::write(dir.path().join("gamma.txt"), "y".repeat(500)).unwrap();

        let data = build_tree_data(dir.path());
        assert!(!data.entries.is_empty());
        assert!(!data.top_dirs.is_empty());
        assert_eq!(data.top_dirs[0].0, "alpha");
    }

    #[test]
    fn test_base64_encode() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(
            base64_encode(b"/Users/test/path"),
            "L1VzZXJzL3Rlc3QvcGF0aA=="
        );
    }

    #[test]
    fn test_tree_cache_persists_across_navigation() {
        let mut app = make_test_app(vec![make_result("node_modules", "/a/node_modules", 100)]);
        app.prune.tree_cache.insert(
            std::path::PathBuf::from("/a/node_modules"),
            TreeData {
                entries: vec![],
                top_dirs: vec![],
                project_type: None,
            },
        );
        assert!(!app.prune.tree_cache.is_empty());
        assert!(
            app.prune
                .tree_cache
                .contains_key(&std::path::PathBuf::from("/a/node_modules"))
        );
    }

    #[test]
    fn test_detect_project_type_node() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let result = detect_project_type(dir.path());
        assert_eq!(result, Some("Node.js".to_string()));
    }

    #[test]
    fn test_detect_project_type_rust() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        let result = detect_project_type(dir.path());
        assert_eq!(result, Some("Rust".to_string()));
    }

    #[test]
    fn test_detect_project_type_none() {
        let dir = tempfile::tempdir().unwrap();
        let result = detect_project_type(dir.path());
        assert_eq!(result, None);
    }

    #[test]
    fn test_project_grouping_by_git_root() {
        let mut items = vec![
            make_result("node_modules", "/projects/my-app/node_modules", 100),
            make_result("Pods", "/projects/my-app/ios/Pods", 500),
            make_result("node_modules", "/projects/other/node_modules", 200),
        ];
        items[0].git_root = Some(PathBuf::from("/projects/my-app"));
        items[1].git_root = Some(PathBuf::from("/projects/my-app"));
        items[2].git_root = Some(PathBuf::from("/projects/other"));

        let mut app = make_test_app(items);
        app.prune.project_grouping = true;
        app.prune.apply_filter();

        // my-app group (600) first, then other (200)
        assert_eq!(group_count(&app), 2);

        let real = visible(&app);
        // my-app items first (sorted by size desc: 500, 100), then other (200)
        assert_eq!(app.prune.items[real[0]].size, 500);
        assert_eq!(app.prune.items[real[1]].size, 100);
        assert_eq!(app.prune.items[real[2]].size, 200);
    }

    #[test]
    fn test_project_grouping_fallback_no_git() {
        let items = vec![
            make_result("node_modules", "/a/node_modules", 100),
            make_result("node_modules", "/b/node_modules", 300),
        ];

        let mut app = make_test_app(items);
        app.prune.project_grouping = true;
        app.prune.apply_filter();

        // Two separate groups (different parents)
        assert_eq!(group_count(&app), 2);
    }

    #[test]
    fn test_project_grouping_off_no_separators() {
        let mut items = vec![
            make_result("node_modules", "/projects/my-app/node_modules", 100),
            make_result("Pods", "/projects/my-app/ios/Pods", 500),
        ];
        items[0].git_root = Some(PathBuf::from("/projects/my-app"));
        items[1].git_root = Some(PathBuf::from("/projects/my-app"));

        let mut app = make_test_app(items);
        app.prune.project_grouping = false;
        app.prune.apply_filter();

        assert_eq!(group_count(&app), 0);
    }

    #[test]
    fn test_toggle_selection_on_separator_selects_group() {
        let mut items = vec![
            make_result("node_modules", "/projects/my-app/node_modules", 100),
            make_result("Pods", "/projects/my-app/ios/Pods", 500),
            make_result("node_modules", "/projects/other/node_modules", 200),
        ];
        items[0].git_root = Some(PathBuf::from("/projects/my-app"));
        items[1].git_root = Some(PathBuf::from("/projects/my-app"));
        items[2].git_root = Some(PathBuf::from("/projects/other"));

        let mut app = make_test_app(items);
        app.prune.project_grouping = true;
        app.prune.apply_filter();

        // Cursor on first separator (position 0)
        app.prune.list_state.select(Some(0));
        assert_eq!(app.prune.rows[0], Row::Group);

        // Toggle selects all items in the first group
        app.prune.toggle_selection();

        let group_items: Vec<usize> = app.prune.rows[1..]
            .iter()
            .map_while(|row| match row {
                Row::Item(i) => Some(*i),
                Row::Group => None,
            })
            .collect();
        assert!(group_items.iter().all(|&i| app.prune.selected[i]));

        // Second group items should NOT be selected
        let second_group_item = *visible(&app).last().unwrap();
        assert!(!app.prune.selected[second_group_item]);

        // Toggle again deselects all items in the group
        app.prune.toggle_selection();
        assert!(group_items.iter().all(|&i| !app.prune.selected[i]));
    }

    #[test]
    fn test_poll_scan_results_streaming() {
        let (tx, rx) = mpsc::channel();
        let config = Config::load(None).unwrap();
        let mut app = App::new(rx, config);

        tx.send(ScanMessage::Found(ScanResult {
            path: PathBuf::from("/a/node_modules"),
            target_name: "node_modules".to_string(),
            size: 500,
            shared_size: 0,
            last_modified: None,
            file_count: 10,
            git_root: None,
        }))
        .unwrap();
        tx.send(ScanMessage::Found(ScanResult {
            path: PathBuf::from("/b/node_modules"),
            target_name: "node_modules".to_string(),
            size: 200,
            shared_size: 0,
            last_modified: None,
            file_count: 5,
            git_root: None,
        }))
        .unwrap();
        tx.send(ScanMessage::Complete).unwrap();
        drop(tx);

        app.prune.poll_scan_results();

        assert_eq!(app.prune.items.len(), 2);
        assert_eq!(app.prune.items[0].size, 500);
        assert_eq!(app.prune.items[1].size, 200);
        assert!(app.prune.scan_complete);
        // Sorted by size desc after Complete triggered apply_filter
        assert_eq!(app.prune.items[visible(&app)[0]].size, 500);
        assert_eq!(app.prune.items[visible(&app)[1]].size, 200);
    }

    #[test]
    fn test_project_grouping_sorted_by_name() {
        let mut items = vec![
            make_result("node_modules", "/projects/zebra/node_modules", 500),
            make_result("node_modules", "/projects/alpha/node_modules", 100),
        ];
        items[0].git_root = Some(PathBuf::from("/projects/zebra"));
        items[1].git_root = Some(PathBuf::from("/projects/alpha"));

        let mut app = make_test_app(items);
        app.prune.sort_mode = SortMode::Name;
        app.prune.project_grouping = true;
        app.prune.apply_filter();

        // alpha group first, then zebra
        assert_eq!(group_count(&app), 2);
        let real = visible(&app);
        assert_eq!(app.prune.items[real[0]].size, 100); // alpha
        assert_eq!(app.prune.items[real[1]].size, 500); // zebra
    }
}
