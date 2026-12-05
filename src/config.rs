use crate::targets::Target;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Clone)]
pub struct PortsConfig {
    pub dev_filter_enabled: bool,
    pub dev_filter: Vec<String>,
}

impl Default for PortsConfig {
    fn default() -> Self {
        Self {
            dev_filter_enabled: true,
            dev_filter: vec![
                "3000-3009".into(),
                "4000-4009".into(),
                "5173-5174".into(),
                "8080-8090".into(),
            ],
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default = "default_root")]
    pub root: String,
    #[serde(default)]
    pub skip: Vec<String>,
    /// Items smaller than this are hidden (e.g. "10M"; "0" shows all)
    #[serde(default)]
    pub min_size: String,
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default)]
    pub ports: PortsConfig,
}

/// Expand a list of port range strings (e.g. "3000-3009", "5173") into a set of u16 port numbers.
pub fn parse_port_filter(ranges: &[String]) -> HashSet<u16> {
    let mut ports = HashSet::new();
    for entry in ranges {
        if let Some((start, end)) = entry.split_once('-') {
            if let (Ok(s), Ok(e)) = (start.parse::<u16>(), end.parse::<u16>()) {
                for p in s..=e {
                    ports.insert(p);
                }
            }
        } else if let Ok(p) = entry.parse::<u16>() {
            ports.insert(p);
        }
    }
    ports
}

fn default_root() -> String {
    "~".to_string()
}

/// Expand a leading `~` (alone or followed by `/`) to the home dir
pub fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/'))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches('/'));
    }
    PathBuf::from(path)
}

/// ~/.config on macOS (instead of ~/Library/Application Support), XDG config dir elsewhere
fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        dirs::home_dir().map(|h| h.join(".config"))
    } else {
        dirs::config_dir()
    }
}

/// Use the legacy path only when it exists and the primary one doesn't
fn resolve_config_path(primary: PathBuf, legacy: Option<PathBuf>) -> PathBuf {
    match legacy {
        Some(legacy) if !primary.exists() && legacy.exists() => legacy,
        _ => primary,
    }
}

const DEFAULT_CONFIG: &str = include_str!("../config.default.toml");

impl Config {
    /// Load config: embedded defaults merged with user config if it exists.
    pub fn load(user_config_path: Option<&Path>) -> Result<Self, String> {
        let mut config: Config = toml::from_str(DEFAULT_CONFIG)
            .map_err(|e| format!("Failed to parse default config: {e}"))?;

        if let Some(path) = user_config_path
            && path.exists()
        {
            let user_str = std::fs::read_to_string(path)
                .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
            let user_config: UserConfigOverride = toml::from_str(&user_str)
                .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?;
            user_config.apply_to(&mut config);
        }

        Ok(config)
    }

    /// Resolve root path (expand ~)
    pub fn root_path(&self) -> PathBuf {
        expand_home(&self.root)
    }

    /// Return default config as string for --init-config
    pub fn default_config_string() -> &'static str {
        DEFAULT_CONFIG
    }

    /// Return config file path: ~/.config/lazyprune/config.toml.
    /// Falls back to the legacy macOS location (~/Library/Application Support) if only it exists.
    pub fn user_config_path() -> Option<PathBuf> {
        let primary = config_dir()?.join("lazyprune").join("config.toml");
        let legacy = dirs::config_dir().map(|d| d.join("lazyprune").join("config.toml"));
        Some(resolve_config_path(primary, legacy))
    }
}

/// Partial override: only fields present in user config are applied
#[derive(Debug, Deserialize, Default)]
struct UserConfigOverride {
    root: Option<String>,
    skip: Option<Vec<String>>,
    min_size: Option<String>,
    targets: Option<Vec<Target>>,
    #[serde(default)]
    ports: Option<UserPortsOverride>,
}

#[derive(Debug, Deserialize)]
struct UserPortsOverride {
    dev_filter_enabled: Option<bool>,
    dev_filter: Option<Vec<String>>,
}

impl UserConfigOverride {
    fn apply_to(self, config: &mut Config) {
        if let Some(root) = self.root {
            config.root = root;
        }
        if let Some(skip) = self.skip {
            config.skip = skip;
        }
        if let Some(min_size) = self.min_size {
            config.min_size = min_size;
        }
        if let Some(targets) = self.targets {
            config.targets = targets;
        }
        if let Some(ref ports) = self.ports {
            if let Some(enabled) = ports.dev_filter_enabled {
                config.ports.dev_filter_enabled = enabled;
            }
            if let Some(ref filter) = ports.dev_filter {
                config.ports.dev_filter = filter.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_defaults() {
        let config = Config::load(None).unwrap();
        assert_eq!(config.root, "~");
        assert!(!config.targets.is_empty());
        assert!(config.targets.iter().any(|t| t.name == "node_modules"));
    }

    #[test]
    fn test_load_with_user_override() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"
            root = "~/Projects"
            skip = [".Trash"]
        "#,
        )
        .unwrap();

        let config = Config::load(Some(&config_path)).unwrap();
        assert_eq!(config.root, "~/Projects");
        assert_eq!(config.skip, vec![".Trash"]);
        assert!(!config.targets.is_empty());
    }

    #[test]
    fn test_user_targets_replace_default_targets() {
        // Listing targets means "only these": no default target is added back
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"
            [[targets]]
            name = "node_modules"
            dirs = ["node_modules"]
        "#,
        )
        .unwrap();

        let config = Config::load(Some(&config_path)).unwrap();
        let names: Vec<&str> = config.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["node_modules"]);
        // Sections left out keep their defaults
        assert_eq!(config.skip, Config::load(None).unwrap().skip);
    }

    #[test]
    fn test_min_size_defaults_to_10m() {
        assert_eq!(Config::load(None).unwrap().min_size, "10M");
    }

    #[test]
    fn test_user_config_overrides_min_size() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(&config_path, "min_size = \"0\"\n").unwrap();
        let config = Config::load(Some(&config_path)).unwrap();
        assert_eq!(config.min_size, "0");
        assert_eq!(config.root, "~");
    }

    #[test]
    fn test_load_nonexistent_user_config() {
        let path = Path::new("/tmp/nonexistent_prune_config.toml");
        let config = Config::load(Some(path)).unwrap();
        assert_eq!(config.root, "~");
    }

    #[test]
    fn test_root_path_expands_tilde() {
        let config = Config::load(None).unwrap();
        let path = config.root_path();
        assert!(!path.to_string_lossy().contains('~'));
        assert!(path.is_absolute());
    }

    #[test]
    fn test_root_path_only_expands_home_tilde() {
        let home = dirs::home_dir().unwrap();
        let root = |r: &str| {
            let mut config = Config::load(None).unwrap();
            config.root = r.to_string();
            config.root_path()
        };
        assert_eq!(root("~"), home);
        assert_eq!(root("~/Projects"), home.join("Projects"));
        // Not a home reference: kept as is
        assert_eq!(root("~foo"), PathBuf::from("~foo"));
    }

    #[test]
    fn test_default_fixed_paths_spare_user_data() {
        // Data a default cache must never hold: deleting the cache would lose it
        let home = dirs::home_dir().unwrap();
        let user_data = [
            "Library/Caches/deno/location_data", // Deno KV and localStorage
            ".cache/deno/location_data",
            ".ccache/ccache.conf", // ccache settings in the legacy dir
            ".pub-cache/bin",      // tools from `pub global activate`
        ];
        let config = Config::load(None).unwrap();
        for path in config.targets.iter().flat_map(|t| t.fixed_paths()) {
            for data in user_data {
                assert!(
                    !home.join(data).starts_with(&path),
                    "{} would delete {data}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn test_default_fixed_paths_stay_inside_home() {
        // Deleting a default cache must never reach the home dir itself or outside it
        let home = dirs::home_dir().unwrap();
        let config = Config::load(None).unwrap();
        let paths: Vec<PathBuf> = config
            .targets
            .iter()
            .flat_map(|t| t.fixed_paths())
            .collect();
        assert!(!paths.is_empty());
        for path in paths {
            let no_parent = path
                .components()
                .all(|c| c != std::path::Component::ParentDir);
            assert!(
                path.starts_with(&home) && path != home && no_parent,
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn test_ports_config_defaults() {
        let config = Config::load(None).unwrap();
        assert!(config.ports.dev_filter_enabled);
        assert!(!config.ports.dev_filter.is_empty());
    }

    #[test]
    fn test_ports_config_parse_range() {
        let ranges = parse_port_filter(&["3000-3009".to_string(), "5173".to_string()]);
        assert!(ranges.contains(&3000));
        assert!(ranges.contains(&3009));
        assert!(ranges.contains(&5173));
        assert!(!ranges.contains(&3010));
    }

    #[test]
    fn test_ports_config_user_override_partial() {
        // User overrides only dev_filter, dev_filter_enabled keeps default
        let default = Config::load(None).unwrap();
        let toml_str = r#"
[ports]
dev_filter = ["8080"]
"#;
        let user: UserConfigOverride = toml::from_str(toml_str).unwrap();
        let mut config = default;
        user.apply_to(&mut config);
        assert!(config.ports.dev_filter_enabled); // kept default
        assert_eq!(config.ports.dev_filter, vec!["8080"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_config_dir_is_dot_config_on_macos() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(config_dir(), Some(home.join(".config")));
    }

    #[test]
    fn test_resolve_config_path_falls_back_to_legacy() {
        // Only the legacy file exists: keep reading it
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.toml");
        let legacy = dir.path().join("legacy.toml");
        std::fs::write(&legacy, "").unwrap();
        assert_eq!(resolve_config_path(primary, Some(legacy.clone())), legacy);
    }

    #[test]
    fn test_resolve_config_path_prefers_primary() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.toml");
        let legacy = dir.path().join("legacy.toml");
        std::fs::write(&primary, "").unwrap();
        std::fs::write(&legacy, "").unwrap();
        assert_eq!(resolve_config_path(primary.clone(), Some(legacy)), primary);
    }

    #[test]
    fn test_resolve_config_path_defaults_to_primary() {
        // Neither exists: --init-config must write to the primary location
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.toml");
        let legacy = dir.path().join("legacy.toml");
        assert_eq!(resolve_config_path(primary.clone(), Some(legacy)), primary);
    }
}
