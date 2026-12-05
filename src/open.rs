//! Open paths and URLs with the desktop's default app (macOS `open`, Linux `xdg-open`)

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

/// Show `path` in the file manager: selected in its folder on macOS,
/// its folder opened elsewhere (`xdg-open` can't select a file)
pub fn reveal_command(path: &Path) -> Command {
    if cfg!(target_os = "macos") {
        let mut cmd = Command::new("open");
        cmd.arg("-R").arg(path);
        cmd
    } else {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(path.parent().unwrap_or(path));
        cmd
    }
}

/// Open a path or URL with its default app
pub fn open_command(target: &OsStr) -> Command {
    let mut cmd = Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    cmd.arg(target);
    cmd
}

/// Start the command without blocking nor letting it write over the TUI.
/// A thread waits for it so that it doesn't linger as a zombie.
/// Failures are ignored: opening is a convenience, never worth breaking the UI.
pub fn spawn_detached(mut cmd: Command) {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
pub fn command_args(cmd: &Command) -> Vec<String> {
    cmd.get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reveal_command() {
        let cmd = reveal_command(Path::new("/a/b"));
        #[cfg(target_os = "macos")]
        {
            assert_eq!(cmd.get_program(), "open");
            assert_eq!(command_args(&cmd), ["-R", "/a/b"]);
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(cmd.get_program(), "xdg-open");
            assert_eq!(command_args(&cmd), ["/a"]);
        }
    }

    #[test]
    fn test_spawn_detached_reaps_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("echo $$ > {}", pid_file.display()));
        spawn_detached(cmd);

        // `ps` prints nothing once the child is reaped, "Z" while it is a zombie
        let start = std::time::Instant::now();
        loop {
            let stat = std::fs::read_to_string(&pid_file)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|pid| {
                    let out = Command::new("ps")
                        .args(["-o", "stat=", "-p", pid.trim()])
                        .output()
                        .unwrap();
                    String::from_utf8_lossy(&out.stdout).trim().to_string()
                });
            if stat.as_deref() == Some("") {
                return;
            }
            assert!(
                start.elapsed().as_secs() < 3,
                "child not reaped (ps stat: {stat:?})"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn test_open_command() {
        let cmd = open_command("http://localhost:3000".as_ref());
        #[cfg(target_os = "macos")]
        assert_eq!(cmd.get_program(), "open");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(cmd.get_program(), "xdg-open");
        assert_eq!(command_args(&cmd), ["http://localhost:3000"]);
    }
}
