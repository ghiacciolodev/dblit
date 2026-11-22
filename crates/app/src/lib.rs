//! Tauri shell: commands, state and startup. All real logic lives in `dblit-core`.

mod commands;
mod logging;

use std::sync::Arc;

use dblit_core::config::{self, LoadedConfig};
use dblit_core::connect::FileDatabase;
use dblit_core::paths::{AppPaths, PathsError};
use dblit_core::schema::Schema;
use tauri_specta::collect_commands;
use tokio::sync::RwLock;

pub use commands::{AppInfo, CommandError, ConfigSnapshot, OpenedDatabase};

/// State shared by every command.
pub struct AppState {
    pub paths: AppPaths,
    pub config: LoadedConfig,
    /// The open database, if any. Replacing it drops the previous connections.
    pub session: RwLock<Option<Session>>,
}

pub struct Session {
    pub db: FileDatabase,
    /// Shared with analysis tasks, which run while the lock is released.
    pub schema: Arc<Schema>,
}

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Paths(#[from] PathsError),
    #[error(transparent)]
    Logging(#[from] logging::LoggingError),
    #[error("the window could not start: {0}")]
    Tauri(#[from] tauri::Error),
}

/// Every command the webview may call. The same list drives the IPC handler and the generated
/// TypeScript bindings, so the two cannot drift apart.
#[must_use]
pub fn specta_builder() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::<tauri::Wry>::new().commands(collect_commands![
        commands::app_info,
        commands::get_config,
        commands::open_database,
        commands::close_database,
        commands::analyze_query,
    ])
}

/// Starts the app.
///
/// # Errors
///
/// Fails when the data folders cannot be resolved, logging cannot start, or Tauri cannot open the
/// window. Configuration problems are not errors: they are logged and shown in the UI.
pub fn run(context: tauri::Context<tauri::Wry>) -> Result<(), StartupError> {
    let paths = AppPaths::resolve()?;
    let loaded = config::load(&paths.config_file);
    // Dropping the guard flushes buffered log lines, so it must live until the app exits.
    let _log_guard = logging::init(&paths.log_dir, &loaded.config.logging.level)?;

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting dblit");
    for warning in &loaded.warnings {
        tracing::warn!(%warning, "configuration value ignored");
    }

    let builder = specta_builder();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            paths,
            config: loaded,
            session: RwLock::new(None),
        })
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            builder.mount_events(app);
            Ok(())
        })
        .run(context)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use specta_typescript::Typescript;

    use super::specta_builder;

    const HEADER: &str =
        "// Regenerate with `just bindings` after changing a command or a type in Rust.\n";

    fn bindings_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/src/app/core/ipc/bindings.ts")
    }

    fn export_to(path: &Path) {
        specta_builder()
            .export(Typescript::default().header(HEADER), path)
            .expect("export TypeScript bindings");
    }

    /// Fails in CI when a command or type changed without regenerating the bindings.
    #[test]
    fn bindings_are_up_to_date() {
        let fresh = std::env::temp_dir().join(format!("dblit-bindings-{}.ts", std::process::id()));
        export_to(&fresh);
        let expected = std::fs::read_to_string(&fresh).expect("read fresh bindings");
        let _ = std::fs::remove_file(&fresh);
        let committed = std::fs::read_to_string(bindings_path())
            .unwrap_or_default()
            .replace("\r\n", "\n");

        assert!(
            committed == expected.replace("\r\n", "\n"),
            "ui/src/app/core/ipc/bindings.ts is stale: run `just bindings`"
        );
    }

    /// Writes the bindings; run through `just bindings`.
    #[test]
    #[ignore = "writes into the source tree"]
    fn write_bindings() {
        let path = bindings_path();
        std::fs::create_dir_all(path.parent().expect("bindings folder")).expect("create folder");
        export_to(&path);
    }
}
