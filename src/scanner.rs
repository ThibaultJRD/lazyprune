use crate::targets::Target;
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub path: PathBuf,
    pub target_name: String,
    pub size: u64,
    pub shared_size: u64,
    pub last_modified: Option<SystemTime>,
    pub file_count: u64,
    pub git_root: Option<PathBuf>,
}

#[derive(Debug)]
pub enum ScanMessage {
    Found(ScanResult),
    Progress { dirs_scanned: u64 },
    Complete,
}

pub struct DirStats {
    /// Disk usage freed by deleting the directory
    pub size: u64,
    /// Disk usage of hard-linked files that also live outside the directory
    pub shared: u64,
    pub files: u64,
}

/// Compute disk usage and file count of a directory recursively, like `du`.
/// Uses rayon for parallelism on large directories.
pub fn compute_dir_stats(path: &Path) -> DirStats {
    let walk = walk_dir(path);
    let mut stats = DirStats {
        size: walk.size,
        shared: 0,
        files: walk.files,
    };
    // A hard-linked file is only freed once all its links are gone
    for link in walk.links.into_values() {
        if link.seen >= link.nlink {
            stats.size += link.bytes;
        } else {
            stats.shared += link.bytes;
        }
    }
    stats
}

#[derive(Default)]
struct Walk {
    size: u64,
    files: u64,
    /// Files with several hard links, keyed by (device, inode)
    links: HashMap<(u64, u64), Link>,
}

struct Link {
    nlink: u64,
    seen: u64,
    bytes: u64,
}

impl Walk {
    fn merge(mut self, other: Walk) -> Walk {
        self.size += other.size;
        self.files += other.files;
        for (key, link) in other.links {
            self.links
                .entry(key)
                .and_modify(|l| l.seen += link.seen)
                .or_insert(link);
        }
        self
    }
}

fn walk_dir(path: &Path) -> Walk {
    let entries: Vec<_> = match fs::read_dir(path) {
        Ok(rd) => rd.filter_map(|e| e.ok()).collect(),
        Err(_) => return Walk::default(),
    };

    entries
        .par_iter()
        .map(|entry| {
            let Ok(file_type) = entry.file_type() else {
                return Walk::default();
            };
            if file_type.is_symlink() {
                return Walk::default();
            }
            if file_type.is_dir() {
                return walk_dir(&entry.path());
            }
            let mut walk = Walk {
                files: 1,
                ..Walk::default()
            };
            let Ok(meta) = entry.metadata() else {
                return walk;
            };
            let bytes = meta.blocks() * 512;
            if meta.nlink() > 1 {
                let link = Link {
                    nlink: meta.nlink(),
                    seen: 1,
                    bytes,
                };
                walk.links.insert((meta.dev(), meta.ino()), link);
            } else {
                walk.size = bytes;
            }
            walk
        })
        .reduce(Walk::default, Walk::merge)
}

/// Walk up from `path` looking for a `.git` directory.
fn find_git_root(path: &Path) -> Option<PathBuf> {
    let mut current = path.parent()?;
    loop {
        if current.join(".git").exists() {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

/// True if git tracks at least one file inside `path` (a committed `dist`, a Yarn
/// zero-install cache...): deleting it would change the repo. False when git can't tell.
fn has_tracked_files(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    std::process::Command::new("git")
        .arg("-C")
        .arg(parent)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(name)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

struct ScanContext {
    root: PathBuf,
    targets: Vec<Target>,
    skip: Vec<String>,
    include_hidden: bool,
    /// Also report targets holding files tracked by git (excluded by default)
    include_tracked: bool,
    tx: mpsc::Sender<ScanMessage>,
    dirs_scanned: Arc<AtomicU64>,
    /// Fixed target locations with their target name: reported directly, never walked
    fixed: Vec<(PathBuf, String)>,
}

/// Space left for an unprivileged user on the filesystem holding `path`
pub fn free_space(path: &Path) -> Option<u64> {
    let stats = nix::sys::statvfs::statvfs(path).ok()?;
    Some(stats.blocks_available() as u64 * stats.fragment_size() as u64)
}

/// Everything a scan needs, kept so that the same scan can be run again
#[derive(Debug, Clone)]
pub struct ScanParams {
    pub root: PathBuf,
    pub targets: Vec<Target>,
    pub skip: Vec<String>,
    pub include_hidden: bool,
    pub include_tracked: bool,
}

/// Run a scan in a background thread, returning the channel its results arrive on
pub fn spawn_scan(params: ScanParams) -> mpsc::Receiver<ScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        scan(
            params.root,
            params.targets,
            params.skip,
            params.include_hidden,
            params.include_tracked,
            tx,
        );
    });
    rx
}

/// Run the scan synchronously. Sends results via channel as they're found.
/// Called from a spawned thread.
pub fn scan(
    root: PathBuf,
    targets: Vec<Target>,
    skip: Vec<String>,
    include_hidden: bool,
    include_tracked: bool,
    tx: mpsc::Sender<ScanMessage>,
) {
    let fixed = targets
        .iter()
        .flat_map(|t| t.fixed_paths().into_iter().map(|p| (p, t.name.clone())))
        .collect();
    let ctx = ScanContext {
        root: root.clone(),
        targets,
        skip,
        include_hidden,
        include_tracked,
        tx,
        dirs_scanned: Arc::new(AtomicU64::new(0)),
        fixed,
    };

    rayon::scope(|s| {
        for (path, name) in &ctx.fixed {
            // symlink_metadata: a symlink is never followed, like in the walk
            let is_real_dir = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
            if path.starts_with(&ctx.root) && is_real_dir {
                let ctx = &ctx;
                s.spawn(move |_| report(path.clone(), name, ctx));
            }
        }
        scan_dir(root, &ctx, s);
    });

    let _ = ctx.tx.send(ScanMessage::Complete);
}

/// Compute the stats of a found target and send it, unless git tracks files in it
fn report(path: PathBuf, target_name: &str, ctx: &ScanContext) {
    let git_root = find_git_root(&path);
    if !ctx.include_tracked && git_root.is_some() && has_tracked_files(&path) {
        return;
    }
    let stats = compute_dir_stats(&path);
    let last_modified = fs::metadata(&path).and_then(|m| m.modified()).ok();

    let _ = ctx.tx.send(ScanMessage::Found(ScanResult {
        path,
        target_name: target_name.to_string(),
        size: stats.size,
        shared_size: stats.shared,
        last_modified,
        file_count: stats.files,
        git_root,
    }));
}

fn scan_dir<'scope>(path: PathBuf, ctx: &'scope ScanContext, scope: &rayon::Scope<'scope>) {
    let entries = match fs::read_dir(&path) {
        Ok(rd) => rd,
        Err(_) => return,
    };

    for entry in entries.filter_map(|e| e.ok()) {
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };

        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }

        let name = entry.file_name();
        let name_str = match name.to_str() {
            Some(n) => n,
            None => continue,
        };

        let entry_path = entry.path();

        // Fixed paths are reported by `scan`, never walked into
        if ctx.fixed.iter().any(|(p, _)| *p == entry_path) {
            continue;
        }

        // Skip entries with '/' match by relative path from root: the user points
        // at one precise place, hidden even when it is a target
        if ctx.skip.iter().any(|s| {
            s.contains('/')
                && entry_path
                    .strip_prefix(&ctx.root)
                    .is_ok_and(|rel| rel == Path::new(s))
        }) {
            continue;
        }

        let matched_target = ctx.targets.iter().find(|t| t.matches(&entry_path));

        if let Some(target) = matched_target {
            // Found a target — compute stats in this branch (single-pass)
            // Nested targets are inherently excluded: we don't descend further.
            // Reported even when skipped by name (a Unity `Library` vs `~/Library`)
            report(entry_path, &target.name, ctx);
            continue;
        }

        // Skip entries without '/' match by dir name: never walked into
        if ctx.skip.iter().any(|s| !s.contains('/') && s == name_str) {
            continue;
        }

        // Skip hidden dirs that don't match any target (unless --hidden)
        if !ctx.include_hidden
            && name_str.starts_with('.')
            && !ctx.targets.iter().any(|t| t.mentions_dir(name_str))
        {
            continue;
        }

        // Not a target — spawn parallel exploration of this subtree
        let count = ctx.dirs_scanned.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_multiple_of(500) {
            let _ = ctx.tx.send(ScanMessage::Progress {
                dirs_scanned: count,
            });
        }

        scope.spawn(move |s| {
            scan_dir(entry_path, ctx, s);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;
    use tempfile::TempDir;

    #[test]
    fn test_free_space() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).is_some_and(|b| b > 0));
        assert_eq!(free_space(Path::new("/nonexistent/lazyprune")), None);
    }

    fn collect_scan_results(rx: mpsc::Receiver<ScanMessage>) -> Vec<ScanResult> {
        let mut results = Vec::new();
        for msg in rx {
            match msg {
                ScanMessage::Found(r) => results.push(r),
                ScanMessage::Complete => break,
                _ => {}
            }
        }
        results
    }

    fn setup_test_tree() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // project-a with node_modules and package.json
        fs::create_dir_all(root.join("project-a/node_modules/some-pkg")).unwrap();
        fs::write(root.join("project-a/package.json"), "{}").unwrap();
        fs::write(
            root.join("project-a/node_modules/some-pkg/index.js"),
            "x".repeat(1000),
        )
        .unwrap();

        // project-b with Pods and Podfile
        fs::create_dir_all(root.join("project-b/Pods/SomePod")).unwrap();
        fs::write(root.join("project-b/Podfile"), "").unwrap();
        fs::write(root.join("project-b/Pods/SomePod/lib.a"), "x".repeat(5000)).unwrap();

        // random dir called "build" with NO indicator -> should be ignored
        fs::create_dir_all(root.join("random/build")).unwrap();
        fs::write(root.join("random/build/output.txt"), "hello").unwrap();

        dir
    }

    #[test]
    fn test_scan_finds_targets_with_indicators() {
        let dir = setup_test_tree();
        let targets = vec![
            Target {
                name: "node_modules".to_string(),
                dirs: vec!["node_modules".to_string()],
                indicators: vec!["package.json".to_string()],
                paths: vec![],
            },
            Target {
                name: "Pods".to_string(),
                dirs: vec!["Pods".to_string()],
                indicators: vec!["Podfile".to_string()],
                paths: vec![],
            },
            Target {
                name: "Gradle cache".to_string(),
                dirs: vec!["build".to_string()],
                indicators: vec!["build.gradle".to_string()],
                paths: vec![],
            },
        ];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(dir.path().to_path_buf(), targets, vec![], false, false, tx);

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 2);
        let names: Vec<&str> = results.iter().map(|r| r.target_name.as_str()).collect();
        assert!(names.contains(&"node_modules"));
        assert!(names.contains(&"Pods"));
    }

    #[test]
    fn test_scan_target_without_indicator_always_matches() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("project/.pnpm-store/v3")).unwrap();
        fs::write(
            dir.path().join("project/.pnpm-store/v3/data"),
            "x".repeat(100),
        )
        .unwrap();

        let targets = vec![Target {
            name: "pnpm store".to_string(),
            dirs: vec![".pnpm-store".to_string()],
            indicators: vec![],
            paths: vec![],
        }];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(dir.path().to_path_buf(), targets, vec![], false, false, tx);

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].target_name, "pnpm store");
    }

    #[test]
    fn test_scan_skips_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("skip-me/node_modules")).unwrap();
        fs::write(dir.path().join("skip-me/package.json"), "{}").unwrap();

        let targets = vec![Target {
            name: "node_modules".to_string(),
            dirs: vec!["node_modules".to_string()],
            indicators: vec!["package.json".to_string()],
            paths: vec![],
        }];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(
            dir.path().to_path_buf(),
            targets,
            vec!["skip-me".to_string()],
            false,
            false,
            tx,
        );

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 0);
    }

    /// A Unity project next to a home-like `Library` holding a JS project
    fn unity_tree() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("game/ProjectSettings")).unwrap();
        fs::write(root.join("game/ProjectSettings/ProjectVersion.txt"), "").unwrap();
        fs::create_dir_all(root.join("game/Library")).unwrap();
        fs::write(root.join("game/Library/f"), "x").unwrap();
        fs::create_dir_all(root.join("Library/p/node_modules")).unwrap();
        fs::write(root.join("Library/p/package.json"), "{}").unwrap();
        dir
    }

    fn unity_and_node_targets() -> Vec<Target> {
        vec![
            Target {
                name: "Unity Library".to_string(),
                dirs: vec!["Library".to_string()],
                indicators: vec!["ProjectSettings/ProjectVersion.txt".to_string()],
                paths: vec![],
            },
            Target {
                name: "node_modules".to_string(),
                dirs: vec!["node_modules".to_string()],
                indicators: vec!["package.json".to_string()],
                paths: vec![],
            },
        ]
    }

    fn scan_relative(root: &Path, skip: &[&str]) -> Vec<PathBuf> {
        let (tx, rx) = std::sync::mpsc::channel();
        let skip = skip.iter().map(|s| s.to_string()).collect();
        scan(
            root.to_path_buf(),
            unity_and_node_targets(),
            skip,
            false,
            false,
            tx,
        );
        let mut found: Vec<PathBuf> = collect_scan_results(rx)
            .into_iter()
            .map(|r| r.path.strip_prefix(root).unwrap().to_path_buf())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn test_scan_reports_name_skipped_dir_matching_target() {
        let dir = unity_tree();
        // `Library` at the root is no Unity project: skipped, never walked into
        let found = scan_relative(dir.path(), &["Library"]);
        assert_eq!(found, vec![PathBuf::from("game/Library")]);
    }

    #[test]
    fn test_scan_path_skip_hides_matching_target() {
        let dir = unity_tree();
        let found = scan_relative(dir.path(), &["game/Library", "Library"]);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn test_scan_skips_hidden_non_target_dirs() {
        let dir = tempfile::tempdir().unwrap();
        // Hidden dir that IS a target -> should be found
        fs::create_dir_all(dir.path().join("project/.pnpm-store/data")).unwrap();
        fs::write(
            dir.path().join("project/.pnpm-store/data/file"),
            "x".repeat(100),
        )
        .unwrap();
        // Hidden dir that is NOT a target -> should be skipped
        fs::create_dir_all(dir.path().join("project/.cache/some-tool/node_modules")).unwrap();
        fs::write(
            dir.path().join("project/.cache/some-tool/package.json"),
            "{}",
        )
        .unwrap();

        let targets = vec![
            Target {
                name: "pnpm store".to_string(),
                dirs: vec![".pnpm-store".to_string()],
                indicators: vec![],
                paths: vec![],
            },
            Target {
                name: "node_modules".to_string(),
                dirs: vec!["node_modules".to_string()],
                indicators: vec!["package.json".to_string()],
                paths: vec![],
            },
        ];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(dir.path().to_path_buf(), targets, vec![], false, false, tx);

        let results = collect_scan_results(rx);

        // Should find .pnpm-store but NOT the node_modules inside .cache
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].target_name, "pnpm store");
    }

    fn disk_usage(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).unwrap().blocks() * 512
    }

    #[test]
    fn test_dir_size_counts_disk_blocks() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        // A 1-byte file still occupies a full block on disk
        fs::write(dir.path().join("a.txt"), "x").unwrap();
        fs::write(dir.path().join("sub/b.txt"), "x".repeat(10_000)).unwrap();
        let expected =
            disk_usage(&dir.path().join("a.txt")) + disk_usage(&dir.path().join("sub/b.txt"));

        let stats = compute_dir_stats(dir.path());
        assert_eq!(stats.size, expected);
        assert_eq!(stats.files, 2);
        assert_eq!(stats.shared, 0);
    }

    #[test]
    fn test_hardlink_inside_dir_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.bin");
        fs::write(&a, "x".repeat(50_000)).unwrap();
        fs::hard_link(&a, dir.path().join("b.bin")).unwrap();

        let stats = compute_dir_stats(dir.path());
        assert_eq!(stats.size, disk_usage(&a));
        assert_eq!(stats.files, 2);
        assert_eq!(stats.shared, 0);
    }

    #[test]
    fn test_hardlink_outside_dir_is_shared() {
        // pnpm-style: node_modules files hard-linked from a store elsewhere
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("store")).unwrap();
        fs::create_dir_all(dir.path().join("project/node_modules")).unwrap();
        let stored = dir.path().join("store/pkg.bin");
        fs::write(&stored, "x".repeat(50_000)).unwrap();
        fs::hard_link(&stored, dir.path().join("project/node_modules/pkg.bin")).unwrap();

        // Deleting node_modules alone frees nothing: the store keeps the data
        let stats = compute_dir_stats(&dir.path().join("project/node_modules"));
        assert_eq!(stats.size, 0);
        assert_eq!(stats.shared, disk_usage(&stored));
    }

    #[test]
    fn test_scan_reports_shared_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("store")).unwrap();
        fs::create_dir_all(root.join("app/node_modules")).unwrap();
        fs::write(root.join("app/package.json"), "{}").unwrap();
        let stored = root.join("store/pkg.bin");
        fs::write(&stored, "x".repeat(50_000)).unwrap();
        fs::hard_link(&stored, root.join("app/node_modules/pkg.bin")).unwrap();

        let targets = vec![Target {
            name: "node_modules".to_string(),
            dirs: vec!["node_modules".to_string()],
            indicators: vec!["package.json".to_string()],
            paths: vec![],
        }];
        let (tx, rx) = std::sync::mpsc::channel();
        scan(root.to_path_buf(), targets, vec![], false, false, tx);

        let results = collect_scan_results(rx);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].size, 0);
        assert_eq!(results[0].shared_size, disk_usage(&stored));
    }

    #[test]
    fn test_find_git_root_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("src/deep/path")).unwrap();
        let result = find_git_root(&root.join("src/deep/path"));
        assert_eq!(result, Some(root.to_path_buf()));
    }

    #[test]
    fn test_find_git_root_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/deep")).unwrap();
        let result = find_git_root(&root.join("src/deep"));
        assert_ne!(result, Some(root.join("src/deep")));
    }

    #[test]
    fn test_scan_populates_git_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Create a project with .git
        fs::create_dir_all(root.join("my-app/.git")).unwrap();
        fs::create_dir_all(root.join("my-app/node_modules/pkg")).unwrap();
        fs::write(root.join("my-app/package.json"), "{}").unwrap();
        fs::write(
            root.join("my-app/node_modules/pkg/index.js"),
            "x".repeat(100),
        )
        .unwrap();

        // Create a project without .git
        fs::create_dir_all(root.join("no-git/node_modules/pkg")).unwrap();
        fs::write(root.join("no-git/package.json"), "{}").unwrap();
        fs::write(
            root.join("no-git/node_modules/pkg/index.js"),
            "y".repeat(50),
        )
        .unwrap();

        let targets = vec![Target {
            name: "node_modules".to_string(),
            dirs: vec!["node_modules".to_string()],
            indicators: vec!["package.json".to_string()],
            paths: vec![],
        }];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(root.to_path_buf(), targets, vec![], false, false, tx);

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 2);

        let with_git = results
            .iter()
            .find(|r| r.path.to_string_lossy().contains("my-app"))
            .unwrap();
        assert_eq!(with_git.git_root, Some(root.join("my-app")));

        let no_git = results
            .iter()
            .find(|r| r.path.to_string_lossy().contains("no-git"))
            .unwrap();
        // no-git dir has no .git, so git_root should NOT be the no-git dir itself
        assert_ne!(no_git.git_root, Some(root.join("no-git")));
    }

    #[test]
    fn test_scan_adhoc_dir_no_indicator() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("project-a/src/utils")).unwrap();
        fs::write(root.join("project-a/src/utils/mod.rs"), "x".repeat(200)).unwrap();
        fs::create_dir_all(root.join("project-b/src")).unwrap();
        fs::write(root.join("project-b/src/main.rs"), "x".repeat(100)).unwrap();
        // Non-matching dir
        fs::create_dir_all(root.join("project-c/lib")).unwrap();
        fs::write(root.join("project-c/lib/foo.rs"), "x".repeat(50)).unwrap();

        let targets = vec![Target {
            name: "src".to_string(),
            dirs: vec!["src".to_string()],
            indicators: vec![],
            paths: vec![],
        }];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(root.to_path_buf(), targets, vec![], false, false, tx);

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.target_name == "src"));
    }

    #[test]
    fn test_scan_adhoc_hidden_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // .cache is hidden but IS our ad-hoc target
        fs::create_dir_all(root.join("project/.cache/stuff")).unwrap();
        fs::write(root.join("project/.cache/stuff/data"), "x".repeat(100)).unwrap();

        let targets = vec![Target {
            name: ".cache".to_string(),
            dirs: vec![".cache".to_string()],
            indicators: vec![],
            paths: vec![],
        }];

        // Without --hidden: should still find .cache because it matches a target
        let (tx, rx) = std::sync::mpsc::channel();
        scan(
            root.to_path_buf(),
            targets.clone(),
            vec![],
            false,
            false,
            tx,
        );

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].target_name, ".cache");
    }

    #[test]
    fn test_scan_skips_by_relative_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Target inside a nested path that should be skipped
        fs::create_dir_all(root.join(".local/share/Steam/node_modules")).unwrap();
        fs::write(root.join(".local/share/Steam/package.json"), "{}").unwrap();

        // Target outside the skip path that should still be found
        fs::create_dir_all(root.join("project/node_modules/pkg")).unwrap();
        fs::write(root.join("project/package.json"), "{}").unwrap();
        fs::write(
            root.join("project/node_modules/pkg/index.js"),
            "x".repeat(100),
        )
        .unwrap();

        let targets = vec![Target {
            name: "node_modules".to_string(),
            dirs: vec!["node_modules".to_string()],
            indicators: vec!["package.json".to_string()],
            paths: vec![],
        }];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(
            root.to_path_buf(),
            targets,
            vec![".local/share/Steam".to_string()],
            true, // --hidden to enter .local
            false,
            tx,
        );

        let results = collect_scan_results(rx);

        assert_eq!(results.len(), 1);
        assert!(results[0].path.to_string_lossy().contains("project"));
    }

    #[test]
    fn test_scan_skip_path_requires_exact_match() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // "share/Steam" exists at root but skip is "a/share/Steam"
        // — should NOT be skipped because the relative path doesn't match
        fs::create_dir_all(root.join("share/Steam/node_modules")).unwrap();
        fs::write(root.join("share/Steam/package.json"), "{}").unwrap();
        fs::write(
            root.join("share/Steam/node_modules/index.js"),
            "x".repeat(100),
        )
        .unwrap();

        let targets = vec![Target {
            name: "node_modules".to_string(),
            dirs: vec!["node_modules".to_string()],
            indicators: vec!["package.json".to_string()],
            paths: vec![],
        }];

        let (tx, rx) = std::sync::mpsc::channel();
        scan(
            root.to_path_buf(),
            targets,
            vec!["a/share/Steam".to_string()],
            false,
            false,
            tx,
        );

        let results = collect_scan_results(rx);

        // "share/Steam" != "a/share/Steam", so the target inside should be found
        assert_eq!(results.len(), 1);
    }

    fn fixed_target(name: &str, paths: &[PathBuf]) -> Target {
        Target {
            name: name.to_string(),
            dirs: vec![],
            indicators: vec![],
            paths: paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        }
    }

    fn found_relative(root: &Path, rx: mpsc::Receiver<ScanMessage>) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = collect_scan_results(rx)
            .into_iter()
            .map(|r| {
                let rel = r.path.strip_prefix(root).unwrap();
                (rel.to_string_lossy().into_owned(), r.target_name)
            })
            .collect();
        found.sort();
        found
    }

    #[test]
    fn test_scan_reports_fixed_paths_even_if_hidden_or_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".npm/_cacache")).unwrap();
        fs::write(root.join(".npm/_cacache/data"), "x".repeat(100)).unwrap();
        fs::create_dir_all(root.join("Library/Caches/pnpm")).unwrap();

        let targets = vec![
            fixed_target("npm cache", &[root.join(".npm/_cacache")]),
            // The missing Linux location is ignored
            fixed_target(
                "pnpm cache",
                &[root.join("Library/Caches/pnpm"), root.join(".cache/pnpm")],
            ),
        ];
        let (tx, rx) = mpsc::channel();
        scan(
            root.to_path_buf(),
            targets,
            vec!["Library".to_string()],
            false,
            false,
            tx,
        );

        assert_eq!(
            found_relative(root, rx),
            vec![
                (".npm/_cacache".to_string(), "npm cache".to_string()),
                ("Library/Caches/pnpm".to_string(), "pnpm cache".to_string()),
            ]
        );
    }

    #[test]
    fn test_scan_ignores_fixed_paths_outside_root() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("outside/cache")).unwrap();
        fs::create_dir_all(dir.path().join("root")).unwrap();

        let targets = vec![fixed_target("cache", &[dir.path().join("outside/cache")])];
        let (tx, rx) = mpsc::channel();
        scan(dir.path().join("root"), targets, vec![], false, false, tx);

        assert!(collect_scan_results(rx).is_empty());
    }

    #[test]
    fn test_scan_does_not_walk_into_fixed_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A cache holding project-looking dirs must not yield them
        fs::create_dir_all(root.join("cache/pkg/node_modules")).unwrap();
        fs::write(root.join("cache/pkg/package.json"), "{}").unwrap();
        // A fixed path also matching `dirs` is reported once
        fs::create_dir_all(root.join(".pnpm-store/v3")).unwrap();

        let targets = vec![
            Target {
                name: "node_modules".to_string(),
                dirs: vec!["node_modules".to_string()],
                indicators: vec!["package.json".to_string()],
                paths: vec![],
            },
            Target {
                name: "pnpm store".to_string(),
                dirs: vec![".pnpm-store".to_string()],
                indicators: vec![],
                paths: vec![root.join(".pnpm-store").to_string_lossy().into_owned()],
            },
            fixed_target("some cache", &[root.join("cache")]),
        ];
        let (tx, rx) = mpsc::channel();
        scan(root.to_path_buf(), targets, vec![], false, false, tx);

        assert_eq!(
            found_relative(root, rx),
            vec![
                (".pnpm-store".to_string(), "pnpm store".to_string()),
                ("cache".to_string(), "some cache".to_string()),
            ]
        );
    }

    #[test]
    fn test_scan_excludes_dirs_tracked_by_git() {
        // e.g. a committed `dist` (JS GitHub Actions) or Yarn zero-install cache
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::write(root.join("dist/index.js"), "x").unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "package.json", "dist"]);
        git(&["commit", "-qm", "init"]);

        let targets = vec![
            Target {
                name: "node_modules".to_string(),
                dirs: vec!["node_modules".to_string()],
                indicators: vec!["package.json".to_string()],
                paths: vec![],
            },
            Target {
                name: "dist".to_string(),
                dirs: vec!["dist".to_string()],
                indicators: vec!["package.json".to_string()],
                paths: vec![],
            },
        ];

        let (tx, rx) = mpsc::channel();
        scan(
            root.to_path_buf(),
            targets.clone(),
            vec![],
            false,
            false,
            tx,
        );
        assert_eq!(
            found_relative(root, rx),
            vec![("node_modules".to_string(), "node_modules".to_string())]
        );

        // --include-tracked shows it again
        let (tx, rx) = mpsc::channel();
        scan(root.to_path_buf(), targets, vec![], false, true, tx);
        assert_eq!(
            found_relative(root, rx),
            vec![
                ("dist".to_string(), "dist".to_string()),
                ("node_modules".to_string(), "node_modules".to_string()),
            ]
        );
    }

    #[test]
    fn test_scan_ignores_symlinked_fixed_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("real")).unwrap();
        fs::write(root.join("real/data"), "x".repeat(100)).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();

        let targets = vec![fixed_target("cache", &[root.join("link")])];
        let (tx, rx) = mpsc::channel();
        scan(root.to_path_buf(), targets, vec![], false, false, tx);

        assert!(collect_scan_results(rx).is_empty());
    }

    #[test]
    fn test_default_targets_detect_common_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // (project, indicator file, target dir)
        let layouts = [
            ("yarn-app", ".yarnrc.yml", ".yarn/cache"),
            ("next-app", "next.config.mjs", ".next"),
            ("nuxt-app", "nuxt.config.js", ".nuxt"),
            ("kts-app", "build.gradle.kts", "build"),
            ("maven-app", "pom.xml", "target"),
            ("rust-app", "Cargo.toml", "target"),
            ("dotnet-app", "App.csproj", "bin"),
            ("tf-infra", "main.tf", ".terraform"),
            (
                "unity-game",
                "ProjectSettings/ProjectVersion.txt",
                "Library",
            ),
            ("flutter-app", "pubspec.yaml", "build"),
            ("cmake-app", "build/CMakeCache.txt", "build"),
            ("clion-app", "CMakeLists.txt", "cmake-build-debug"),
            // A `build` next to CMakeLists.txt that CMake never configured: sources
            ("cmake-src", "CMakeLists.txt", "build"),
            ("expo-app", "app.json", ".expo"),
            // A home-like dir with a package.json: its .expo is Expo's global state
            ("js-home", "package.json", ".expo"),
            ("php-app", "composer.json", "vendor"),
            ("go-app", "go.mod", "vendor"),
            ("rails-app", "Gemfile", "vendor/bundle"),
            ("py-app", "pyproject.toml", ".venv"),
            ("py-lint", "setup.py", ".mypy_cache"),
            ("swift-pkg", "Package.swift", ".build"),
            ("ex-app", "mix.exs", "_build"),
            ("hs-app", "app.cabal", "dist-newstyle"),
            ("zig-app", "build.zig", ".zig-cache"),
            ("ng-app", "angular.json", ".angular/cache"),
            ("godot-game", "project.godot", ".godot"),
            ("rn-app/android/app", "build.gradle", ".cxx"),
        ];
        for (project, indicator, target_dir) in layouts {
            fs::create_dir_all(root.join(project).join(target_dir)).unwrap();
            let indicator = root.join(project).join(indicator);
            fs::create_dir_all(indicator.parent().unwrap()).unwrap();
            fs::write(indicator, "").unwrap();
        }

        // Default skip list too: it holds "Library", which must not hide Unity's
        let config = crate::config::Config::load(None).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        scan(
            root.to_path_buf(),
            config.targets,
            config.skip,
            false,
            false,
            tx,
        );

        let mut found: Vec<(String, String)> = collect_scan_results(rx)
            .into_iter()
            .map(|r| {
                let rel = r.path.strip_prefix(root).unwrap();
                (rel.to_string_lossy().into_owned(), r.target_name)
            })
            .collect();
        found.sort();
        let mut expected = vec![
            ("kts-app/build", "Gradle cache"),
            ("next-app/.next", "Next.js build"),
            ("nuxt-app/.nuxt", "Nuxt build"),
            ("yarn-app/.yarn/cache", "Yarn cache"),
            ("maven-app/target", "Maven target"),
            ("rust-app/target", "Rust target"),
            ("dotnet-app/bin", ".NET build"),
            ("tf-infra/.terraform", "Terraform cache"),
            ("unity-game/Library", "Unity Library"),
            ("flutter-app/build", "Flutter build"),
            ("cmake-app/build", "CMake build"),
            ("clion-app/cmake-build-debug", "CMake build"),
            ("expo-app/.expo", "Expo cache"),
            ("php-app/vendor", "Composer vendor"),
            ("go-app/vendor", "Go vendor"),
            ("rails-app/vendor/bundle", "Bundler vendor"),
            ("py-app/.venv", "Python venv"),
            ("py-lint/.mypy_cache", "Python tool caches"),
            ("swift-pkg/.build", "SwiftPM build"),
            ("ex-app/_build", "Elixir build"),
            ("hs-app/dist-newstyle", "Cabal build"),
            ("zig-app/.zig-cache", "Zig build"),
            ("ng-app/.angular/cache", "Angular cache"),
            ("godot-game/.godot", "Godot cache"),
            ("rn-app/android/app/.cxx", "Gradle cache"),
        ];
        expected.sort();
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(p, n)| (p.to_string(), n.to_string()))
            .collect();
        assert_eq!(found, expected);
    }
}
