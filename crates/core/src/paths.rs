//! Standard locations for configuration, data and logs on each platform.

use std::ffi::OsString;
use std::path::PathBuf;

use directories::BaseDirs;
use serde::Serialize;

const APP_DIR: &str = "dblit";
const CONFIG_FILE: &str = "config.toml";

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
            (None, Some(base)) => base.config_dir().join(APP_DIR),
            (None, None) => return Err(PathsError::NoHomeDir),
        };

        let (data_dir, log_dir) = match (data_override, &base) {
            (Some(dir), _) => (dir.clone(), dir.join("logs")),
            (None, Some(base)) => {
                let data = base.data_local_dir().join(APP_DIR);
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
                .ends_with(PathBuf::from(APP_DIR).join(CONFIG_FILE))
        );
    }
}
