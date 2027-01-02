//! Machine-local footage path mappings and search directories.
//!
//! Unlike `manifest.path_mappings` in `project.json` (which travels with the
//! project and syncs between collaborators), this JSON file lives only on this
//! computer (default `<config>/local-paths.json`, or overridden by
//! [`LOCAL_PATHS_ENV`]). It is hot-reloaded on access at most once every two
//! seconds so artists can update mappings without restarting BAE.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::{PathMapping, from_slash};

/// Environment variable that overrides the local path mapping file location.
pub const LOCAL_PATHS_ENV: &str = "BAE_LOCAL_PATHS";

const RELOAD_INTERVAL: Duration = Duration::from_secs(2);
const MAX_SEARCH_DEPTH: usize = 12;

static EMPTY: LazyLock<Arc<LocalPathConfig>> =
    LazyLock::new(|| Arc::new(LocalPathConfig::default()));
static LOCAL_PATHS: RwLock<Option<LocalPaths>> = RwLock::new(None);

/// Machine-local rules applied when resolving external footage files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPathConfig {
    /// Prefix rewrites tried before project-level mappings (against `original`,
    /// known local path, and `relative`).
    #[serde(default)]
    pub mappings: Vec<PathMapping>,
    /// Extra local directories searched by file name and size when explicit
    /// references and mappings miss.
    #[serde(default)]
    pub search_dirs: Vec<PathBuf>,
    /// Optional search depth override (clamped to 12).
    #[serde(default)]
    pub search_depth: Option<usize>,
}

#[derive(Deserialize)]
struct RawLocalPathConfig {
    #[serde(default)]
    mappings: Vec<PathMapping>,
    #[serde(default)]
    search_dirs: Vec<String>,
    #[serde(default)]
    search_depth: Option<usize>,
}

impl LocalPathConfig {
    /// Parse a `local-paths.json` document and normalize separators.
    ///
    /// Accepts a leading UTF-8 BOM (common with Windows editors), converts `\`
    /// to `/` in mappings, trims whitespace, drops empty entries, converts
    /// `search_dirs` to native separators, and clamps `search_depth` to 12.
    pub fn parse_json(text: &str) -> Result<Self, serde_json::Error> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let raw: RawLocalPathConfig = serde_json::from_str(text)?;
        let mappings = raw
            .mappings
            .into_iter()
            .filter_map(|m| {
                let from = normalize_mapping_part(&m.from);
                let to = normalize_mapping_part(&m.to);
                (!from.is_empty() && !to.is_empty()).then_some(PathMapping { from, to })
            })
            .collect();
        let search_dirs = raw
            .search_dirs
            .into_iter()
            .filter_map(|dir| {
                let trimmed = dir.trim();
                (!trimmed.is_empty()).then(|| PathBuf::from(from_slash(trimmed)))
            })
            .collect();
        let search_depth = raw.search_depth.map(|d| d.min(MAX_SEARCH_DEPTH));
        Ok(LocalPathConfig {
            mappings,
            search_dirs,
            search_depth,
        })
    }

    fn is_empty(&self) -> bool {
        self.mappings.is_empty() && self.search_dirs.is_empty() && self.search_depth.is_none()
    }
}

fn normalize_mapping_part(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(share) = trimmed.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", share.replace('\\', "/"));
    }
    let trimmed = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    trimmed.replace('\\', "/")
}

type FileStamp = (Option<SystemTime>, u64);

struct LocalPaths {
    path: PathBuf,
    config: Arc<LocalPathConfig>,
    stamp: Option<FileStamp>,
    bad_stamp: Option<FileStamp>,
    looked: Option<Instant>,
}

impl LocalPaths {
    fn new(path: PathBuf) -> Self {
        LocalPaths {
            path,
            config: Arc::clone(&EMPTY),
            stamp: None,
            bad_stamp: None,
            looked: None,
        }
    }

    fn snapshot(&mut self) -> Arc<LocalPathConfig> {
        if self.looked.is_none_or(|at| at.elapsed() >= RELOAD_INTERVAL) {
            self.refresh();
        }
        Arc::clone(&self.config)
    }

    fn refresh(&mut self) {
        self.looked = Some(Instant::now());
        let Ok(meta) = fs::metadata(&self.path) else {
            if self.stamp.is_some() || !self.config.is_empty() {
                self.config = Arc::clone(&EMPTY);
                self.stamp = None;
                self.bad_stamp = None;
            }
            return;
        };
        let stamp = (meta.modified().ok(), meta.len());
        if self.stamp == Some(stamp) || self.bad_stamp == Some(stamp) {
            return;
        }
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(
                    "{}: cannot read local paths config: {error}",
                    self.path.display()
                );
                self.bad_stamp = Some(stamp);
                return;
            }
        };
        match LocalPathConfig::parse_json(&text) {
            Ok(config) => {
                self.config = Arc::new(config);
                self.stamp = Some(stamp);
                self.bad_stamp = None;
            }
            Err(error) => {
                tracing::warn!(
                    "{}: invalid local paths JSON (use '/' or '\\\\' for Windows paths): {error}",
                    self.path.display()
                );
                self.bad_stamp = Some(stamp);
            }
        }
    }
}

/// Enable machine-local path mappings from [`LOCAL_PATHS_ENV`] (when non-empty)
/// or `default_path`. For the whole process.
pub fn use_local_paths(default_path: &Path) {
    let path = std::env::var_os(LOCAL_PATHS_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_path.to_owned());
    let mut store = LocalPaths::new(path);
    store.refresh();
    *LOCAL_PATHS.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
}

pub(super) fn snapshot() -> Arc<LocalPathConfig> {
    {
        let guard = LOCAL_PATHS.read().unwrap_or_else(|e| e.into_inner());
        let Some(store) = guard.as_ref() else {
            return Arc::clone(&EMPTY);
        };
        if store
            .looked
            .is_some_and(|at| at.elapsed() < RELOAD_INTERVAL)
        {
            return Arc::clone(&store.config);
        }
    }
    let mut guard = LOCAL_PATHS.write().unwrap_or_else(|e| e.into_inner());
    match guard.as_mut() {
        Some(store) => store.snapshot(),
        None => Arc::clone(&EMPTY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_normalizes_separators_filters_empty_and_clamps_depth() {
        let json = "\u{feff}{\
            \"mappings\": [\
                {\"from\": \" C:\\\\Users\\\\Public\\\\studio\\\\02 \", \"to\": \"E:/Projects/Demo/SC\"},\
                {\"from\": \"\", \"to\": \"E:/skip\"},\
                {\"from\": \"02\", \"to\": \"   \"}\
            ],\
            \"search_dirs\": [\" E:/Projects/Demo/SC \", \"\"],\
            \"search_depth\": 99\
        }";
        let cfg = LocalPathConfig::parse_json(json).unwrap();
        assert_eq!(
            cfg.mappings,
            vec![PathMapping {
                from: "C:/Users/Public/studio/02".into(),
                to: "E:/Projects/Demo/SC".into(),
            }]
        );
        assert_eq!(
            cfg.search_dirs,
            vec![PathBuf::from(from_slash("E:/Projects/Demo/SC"))]
        );
        assert_eq!(cfg.search_depth, Some(12));
    }

    #[test]
    fn store_handles_missing_invalid_reload_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local-paths.json");
        let mut store = LocalPaths::new(path.clone());

        // Missing file is silent and empty.
        store.refresh();
        assert!(store.config.is_empty());

        // Valid write loads.
        fs::write(&path, r#"{"mappings":[{"from":"02","to":"SC"}]}"#).unwrap();
        store.refresh();
        assert_eq!(store.config.mappings.len(), 1);
        assert_eq!(store.config.mappings[0].to, "SC");

        // Invalid JSON keeps the previous valid config.
        std::thread::sleep(Duration::from_millis(50));
        fs::write(&path, "{bad json").unwrap();
        store.refresh();
        assert_eq!(store.config.mappings.len(), 1);
        assert_eq!(store.config.mappings[0].to, "SC");

        // Valid update replaces it.
        std::thread::sleep(Duration::from_millis(50));
        fs::write(
            &path,
            r#"{"mappings":[{"from":"SC","to":"02"}],"search_depth":6}"#,
        )
        .unwrap();
        store.refresh();
        assert_eq!(store.config.mappings[0].from, "SC");
        assert_eq!(store.config.search_depth, Some(6));

        // Removing the file clears the config.
        fs::remove_file(&path).unwrap();
        store.refresh();
        assert!(store.config.is_empty());
    }
}
