use serde::{Deserialize, Deserializer};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Target {
    pub name: String,
    /// Directory names searched for while walking the tree
    #[serde(default)]
    pub dirs: Vec<String>,
    /// Files confirming a real target when one of them exists in the project dir.
    /// A single string or a list in TOML; empty means always match.
    #[serde(default, rename = "indicator", deserialize_with = "one_or_many")]
    pub indicators: Vec<String>,
    /// Fixed locations (e.g. global caches) checked directly instead of walked;
    /// `~` expands to the home dir
    #[serde(default)]
    pub paths: Vec<String>,
}

fn one_or_many<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
    })
}

impl Target {
    /// `paths` with `~` expanded
    pub fn fixed_paths(&self) -> Vec<PathBuf> {
        self.paths
            .iter()
            .map(|p| crate::config::expand_home(p))
            .collect()
    }

    /// True if `name` is a component of one of `dirs` (e.g. ".yarn" for ".yarn/cache"),
    /// so the scanner must descend into it even when hidden.
    pub fn mentions_dir(&self, name: &str) -> bool {
        self.dirs.iter().any(|d| d.split('/').any(|c| c == name))
    }

    /// True if `path` ends with one of `dirs` and, when indicators are set,
    /// one of them exists in the project dir containing it.
    pub fn matches(&self, path: &Path) -> bool {
        self.dirs.iter().any(|d| {
            let dir = Path::new(d);
            if !path.ends_with(dir) {
                return false;
            }
            if self.indicators.is_empty() {
                return true;
            }
            path.ancestors()
                .nth(dir.components().count())
                .is_some_and(|project| self.indicators.iter().any(|i| has_indicator(project, i)))
        })
    }
}

/// True if `indicator` exists in `project`. With a `*`, it is matched against
/// the names of the entries directly in `project` (e.g. `*.csproj`).
fn has_indicator(project: &Path, indicator: &str) -> bool {
    if !indicator.contains('*') {
        return project.join(indicator).exists();
    }
    let Ok(entries) = std::fs::read_dir(project) else {
        return false;
    };
    entries.filter_map(|e| e.ok()).any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|name| wildcard_match(indicator, name))
    })
}

/// Whole-name match where `*` stands for any run of characters, possibly empty
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if parts.len() == 1 {
        return pattern == name;
    }
    if name.len() < first.len() + last.len() || !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    // Middle parts must appear in order between the prefix and the suffix
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dotnet_target() -> Target {
        Target {
            name: ".NET build".to_string(),
            dirs: vec!["bin".to_string()],
            indicators: vec!["*.csproj".to_string()],
            paths: vec![],
        }
    }

    #[test]
    fn test_wildcard_match() {
        assert!(wildcard_match("*.csproj", "App.csproj"));
        assert!(!wildcard_match("*.csproj", "App.csproj.bak"));
        assert!(!wildcard_match("*.csproj", "csproj"));
        assert!(wildcard_match("*.tf", "main.tf"));
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("a*b*c", "aXXbYc"));
        assert!(wildcard_match("a*b", "ab"));
        assert!(wildcard_match("exact", "exact"));
        assert!(!wildcard_match("ab", "abc"));
    }

    #[test]
    fn test_matches_wildcard_indicator() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("app/bin")).unwrap();
        std::fs::write(dir.path().join("app/App.csproj"), "").unwrap();
        std::fs::create_dir_all(dir.path().join("other/bin")).unwrap();
        let target = dotnet_target();
        assert!(target.matches(&dir.path().join("app/bin")));
        assert!(!target.matches(&dir.path().join("other/bin")));
    }

    #[test]
    fn test_wildcard_indicator_in_unreadable_dir_does_not_match() {
        let target = dotnet_target();
        assert!(!target.matches(Path::new("/nonexistent/lazyprune/app/bin")));
    }

    #[test]
    fn test_matches_dir_name() {
        let target = Target {
            name: "node_modules".to_string(),
            dirs: vec!["node_modules".to_string()],
            indicators: vec![],
            paths: vec![],
        };
        assert!(target.matches(Path::new("/p/node_modules")));
        assert!(!target.matches(Path::new("/p/node_module")));
    }

    #[test]
    fn test_matches_multiple_dirs() {
        let target = Target {
            name: "Gradle cache".to_string(),
            dirs: vec![".gradle".to_string(), "build".to_string()],
            indicators: vec![],
            paths: vec![],
        };
        assert!(target.matches(Path::new("/p/.gradle")));
        assert!(target.matches(Path::new("/p/build")));
        assert!(!target.matches(Path::new("/p/gradle")));
    }

    #[test]
    fn test_matches_any_indicator_in_project_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.toml"), "").unwrap();
        let target = Target {
            name: "yarn".to_string(),
            dirs: vec![".yarn/cache".to_string()],
            indicators: vec!["a.toml".to_string(), "b.toml".to_string()],
            paths: vec![],
        };
        // Indicator is looked up next to `.yarn`, not inside it
        assert!(target.matches(&dir.path().join(".yarn/cache")));
        assert!(!target.matches(&dir.path().join("sub/.yarn/cache")));
    }

    #[test]
    fn test_mentions_dir_includes_intermediate_components() {
        let target = Target {
            name: "yarn".to_string(),
            dirs: vec![".yarn/cache".to_string()],
            indicators: vec![],
            paths: vec![],
        };
        assert!(target.mentions_dir(".yarn"));
        assert!(target.mentions_dir("cache"));
        assert!(!target.mentions_dir(".cache"));
    }

    #[test]
    fn test_paths_are_optional_and_dirs_too() {
        let fixed: Target = toml::from_str("name = 'npm'\npaths = ['~/.npm/_cacache']").unwrap();
        assert!(fixed.dirs.is_empty());
        assert_eq!(fixed.paths, vec!["~/.npm/_cacache"]);
        let walked: Target = toml::from_str("name = 'a'\ndirs = ['x']").unwrap();
        assert!(walked.paths.is_empty());
    }

    #[test]
    fn test_fixed_paths_expand_home() {
        let home = dirs::home_dir().unwrap();
        let target = Target {
            name: "npm".to_string(),
            dirs: vec![],
            indicators: vec![],
            paths: vec!["~/.npm/_cacache".to_string(), "/abs/cache".to_string()],
        };
        assert_eq!(
            target.fixed_paths(),
            vec![home.join(".npm/_cacache"), PathBuf::from("/abs/cache")]
        );
    }

    #[test]
    fn test_indicator_accepts_string_or_list() {
        let one: Target = toml::from_str("name = 'a'\ndirs = ['x']\nindicator = 'f'").unwrap();
        assert_eq!(one.indicators, vec!["f"]);
        let many: Target =
            toml::from_str("name = 'a'\ndirs = ['x']\nindicator = ['f', 'g']").unwrap();
        assert_eq!(many.indicators, vec!["f", "g"]);
        let none: Target = toml::from_str("name = 'a'\ndirs = ['x']").unwrap();
        assert!(none.indicators.is_empty());
    }
}
