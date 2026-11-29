//! Standard locations for configuration, data and logs on each platform.

use std::ffi::OsString;
use std::path::PathBuf;

use directories::BaseDirs;
use serde::Serialize;

const APP_DIR: &str = "dblit";
const CONFIG_FILE: &str = "config.toml";

/// The per-user installer puts the program in `%LOCALAPPDATA%\dblit`. Data in that same folder
/// would go with it when the folder is replaced or deleted, and the uninstaller's "delete app
/// data" option looks for folders named after the bundle identifier. So on Windows both the
/// data and the configuration live under the identifier.
#[cfg(windows)]
const PLATFORM_DIR: &str = "dev.dblit.app";
#[cfg(not(windows))]
const PLATFORM_DIR: &str = APP_DIR;

/// What earlier versions kept in the data folder, moved by [`AppPaths::move_legacy_files`].
/// Listed one by one because that folder is now also the program folder.
const LEGACY_DATA: [&str; 6] = [
    "dblit.sqlite",
    "dblit.sqlite-wal",
    "dblit.sqlite-shm",
    "known_hosts",
    "imports",
    "logs",
];

/// Overrides the configuration folder, so tests and development never touch the real one.
pub const CONFIG_DIR_ENV: &str = "DBLIT_CONFIG_DIR";
/// Overrides the data folder; logs follow it for the same reason.
pub const DATA_DIR_ENV: &str = "DBLIT_DATA_DIR";

/// Where dblit reads and writes its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("cannot determine the home folder of the current user")]
    NoHomeDir,
}

impl AppPaths {
    /// Resolves the paths from the platform defaults and the `DBLIT_*_DIR` overrides.
    ///
    /// # Errors
    ///
    /// Fails when the operating system reports no home folder and no override is set.
    pub fn resolve() -> Result<Self, PathsError> {
        Self::resolve_with(|key| std::env::var_os(key))
    }

    fn resolve_with(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, PathsError> {
        let override_dir = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let config_override = override_dir(CONFIG_DIR_ENV);
        let data_override = override_dir(DATA_DIR_ENV);

        // Only look up the platform folders when an override is missing, so a fully overridden
        // setup works even where the OS has no home folder (some CI sandboxes).
        let base = if config_override.is_none() || data_override.is_none() {
            Some(BaseDirs::new().ok_or(PathsError::NoHomeDir)?)
        } else {
            None
        };

        let config_dir = match (config_override, &base) {
            (Some(dir), _) => dir,
            (None, Some(base)) => base.config_dir().join(PLATFORM_DIR),
            (None, None) => return Err(PathsError::NoHomeDir),
        };

        let (data_dir, log_dir) = match (data_override, &base) {
            (Some(dir), _) => (dir.clone(), dir.join("logs")),
            (None, Some(base)) => {
                let data = base.data_local_dir().join(PLATFORM_DIR);
                (data.clone(), platform_log_dir(base, &data))
            }
            (None, None) => return Err(PathsError::NoHomeDir),
        };

        Ok(Self {
            config_file: config_dir.join(CONFIG_FILE),
            data_dir,
            log_dir,
        })
    }

    /// Moves the configuration and data of a version that kept them in the `dblit` folders
    /// into the current ones, once: nothing is moved over a file that already exists, and
    /// folders set through `DBLIT_*_DIR` are left alone. Returns what was moved.
    ///
    /// # Errors
    ///
    /// Fails when a file cannot be moved; what was moved before stays moved.
    pub fn move_legacy_files(&self) -> std::io::Result<Vec<PathBuf>> {
        let Some(base) = BaseDirs::new() else {
            return Ok(Vec::new());
        };
        let mut pairs = Vec::new();
        if self.config_file == base.config_dir().join(PLATFORM_DIR).join(CONFIG_FILE) {
            pairs.push((
                base.config_dir().join(APP_DIR).join(CONFIG_FILE),
                self.config_file.clone(),
            ));
        }
        if self.data_dir == base.data_local_dir().join(PLATFORM_DIR) {
            let legacy = base.data_local_dir().join(APP_DIR);
            pairs.extend(
                LEGACY_DATA
                    .iter()
                    .map(|name| (legacy.join(name), self.data_dir.join(name))),
            );
        }
        move_missing(&pairs)
    }
}

/// Renames each `from` that exists to its `to` that does not. Same-named folders (`dblit` in
/// both places, outside Windows) make every pair a no-op.
fn move_missing(pairs: &[(PathBuf, PathBuf)]) -> std::io::Result<Vec<PathBuf>> {
    let mut moved = Vec::new();
    for (from, to) in pairs {
        if from == to || !from.exists() || to.exists() {
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(from, to)?;
        moved.push(to.clone());
    }
    Ok(moved)
}

fn platform_log_dir(base: &BaseDirs, data_dir: &std::path::Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        // macOS tools (Console.app) look for application logs here, not in Application Support.
        base.home_dir().join("Library").join("Logs").join(APP_DIR)
    } else if let Some(state) = base.state_dir() {
        // XDG puts logs under the state directory; only Linux reports one.
        state.join(APP_DIR).join("logs")
    } else {
        data_dir.join("logs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_take_precedence_and_logs_follow_data_dir() {
        let paths = AppPaths::resolve_with(|key| match key {
            CONFIG_DIR_ENV => Some("cfg".into()),
            DATA_DIR_ENV => Some("data".into()),
            _ => None,
        })
        .unwrap();

        assert_eq!(paths.config_file, PathBuf::from("cfg").join("config.toml"));
        assert_eq!(paths.data_dir, PathBuf::from("data"));
        assert_eq!(paths.log_dir, PathBuf::from("data").join("logs"));
    }

    #[test]
    fn empty_override_is_ignored() {
        let paths = AppPaths::resolve_with(|key| match key {
            CONFIG_DIR_ENV => Some(OsString::new()),
            _ => None,
        })
        .unwrap();

        assert!(
            paths
                .config_file
                .ends_with(PathBuf::from(PLATFORM_DIR).join(CONFIG_FILE))
        );
    }

    #[test]
    fn legacy_files_move_once_and_never_over_existing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("dblit");
        let new = dir.path().join("dev.dblit.app");
        std::fs::create_dir_all(old.join("logs")).unwrap();
        std::fs::write(old.join("dblit.sqlite"), "old store").unwrap();
        std::fs::write(old.join("known_hosts"), "old hosts").unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("known_hosts"), "new hosts").unwrap();
        let pairs: Vec<_> = ["dblit.sqlite", "known_hosts", "logs", "imports"]
            .iter()
            .map(|n| (old.join(n), new.join(n)))
            .collect();

        let moved = move_missing(&pairs).unwrap();

        assert_eq!(moved, vec![new.join("dblit.sqlite"), new.join("logs")]);
        assert_eq!(
            std::fs::read_to_string(new.join("dblit.sqlite")).unwrap(),
            "old store"
        );
        // The newer file wins; the old one stays where it was.
        assert_eq!(
            std::fs::read_to_string(new.join("known_hosts")).unwrap(),
            "new hosts"
        );
        assert!(old.join("known_hosts").exists());
        assert_eq!(move_missing(&pairs).unwrap(), Vec::<PathBuf>::new());
    }
}
