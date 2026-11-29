//! Tauri shell: commands, state and startup. All real logic lives in `dblit-core`.

mod assistant;
mod commands;
mod export;
mod import;
mod logging;
mod session;

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use dblit_core::config::{self, LoadedConfig};
use dblit_core::llm::Model;
use dblit_core::paths::{AppPaths, PathsError};
use dblit_core::secrets::{self, KeychainStore, SecretStore};
use dblit_core::store::Store;
use tauri_specta::collect_commands;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

pub use commands::{AppInfo, CommandError, ConfigSnapshot, OpenedDatabase};
pub use session::Session;

/// State shared by every command.
pub struct AppState {
    pub paths: AppPaths,
    pub config: LoadedConfig,
    pub store: Store,
    /// Connection passwords: the system keychain.
    pub secrets: Arc<dyn SecretStore>,
    /// The open database, if any. Replacing it drops the previous connections.
    pub session: RwLock<Option<Arc<Session>>>,
    /// The model the assistant uses, replaced when the user switches it in the panel.
    pub llm: std::sync::RwLock<ActiveModel>,
    /// The query running now, so a new run or a cancel can stop it.
    running: RunSlot,
    /// The assistant question or model download running now.
    assistant: RunSlot,
    run_ids: AtomicU64,
    /// The file the user picked to import; the webview never names one.
    pending_import: Mutex<Option<PathBuf>>,
    /// The SSH bastion key the last connection found unknown, until the user decides.
    pending_host_key: Mutex<Option<dblit_core::connect::ssh::UnknownHost>>,
}

/// The model in use and the settings it was built from.
pub struct ActiveModel {
    pub settings: config::Llm,
    pub model: Arc<Model>,
}

impl AppState {
    /// The model in use now; a question keeps its model even if the user switches meanwhile.
    pub(crate) fn active_model(&self) -> (config::Llm, Arc<Model>) {
        let active = self
            .llm
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (active.settings.clone(), Arc::clone(&active.model))
    }

    pub(crate) fn set_active_model(&self, settings: config::Llm, model: Model) {
        *self
            .llm
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ActiveModel {
            settings,
            model: Arc::new(model),
        };
    }
}

/// A cancellable task, tagged with an id so only its own finish clears the slot.
pub(crate) type RunSlot = Mutex<Option<(u64, CancellationToken)>>;

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Paths(#[from] PathsError),
    #[error(transparent)]
    Logging(#[from] logging::LoggingError),
    #[error("the app database could not start: {0}")]
    Store(#[from] dblit_core::store::StoreError),
    #[error("cannot create {path}: {source}")]
    DataDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("the model client could not start: {0}")]
    Llm(#[from] dblit_core::llm::LlmError),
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
        commands::current_database,
        commands::open_database,
        commands::open_recent,
        commands::recent_sources,
        commands::list_connections,
        commands::save_connection,
        commands::delete_connection,
        commands::test_connection,
        commands::open_connection,
        commands::pick_certificate,
        commands::trust_host_key,
        commands::save_csv,
        export::save_export,
        import::pick_import_file,
        import::preview_import,
        import::import_file,
        commands::close_database,
        commands::analyze_query,
        commands::format_query,
        commands::run_query,
        commands::cancel_query,
        commands::query_history,
        commands::save_table_position,
        commands::reset_layout,
        commands::decide_relation,
        assistant::assistant_status,
        assistant::save_model_settings,
        assistant::forget_api_key,
        assistant::api_presets,
        assistant::check_api,
        assistant::pull_model,
        assistant::ask_assistant,
        assistant::cancel_assistant,
        assistant::list_notes,
        assistant::save_note,
        assistant::describe_tables,
        assistant::list_descriptions,
    ])
}

/// Starts the app. A database file given as the first argument opens right away, which is also
/// what "Open with" from the file manager does.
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

    std::fs::create_dir_all(&paths.data_dir).map_err(|source| StartupError::DataDir {
        path: paths.data_dir.clone(),
        source,
    })?;
    let store_path = paths.data_dir.join("dblit.sqlite");
    let store = tauri::async_runtime::block_on(async {
        match Store::open(&store_path).await {
            Ok(store) => Ok(store),
            Err(error) => {
                // A broken store must not keep the app from starting; this session simply
                // forgets its layout and history.
                tracing::error!(%error, path = %store_path.display(), "using a temporary app database");
                Store::in_memory().await
            }
        }
    })?;

    let initial = std::env::args_os().nth(1).map(PathBuf::from);
    let session = initial.and_then(|path| {
        tauri::async_runtime::block_on(session::open_file(&store, &path))
            .map(Arc::new)
            .map_err(
                |error| tracing::warn!(%error, "the file given on the command line did not open"),
            )
            .ok()
    });

    let llm = loaded.config.llm.clone();
    // The keychain is read only when the key is needed: on some systems reading it asks the user.
    let key = (llm.provider == config::ProviderKind::Api)
        .then(|| secrets::api_key(&KeychainStore, llm.api.service, llm.api.url.as_str()))
        .flatten();
    let model = Model::from_config(&llm, None, key)?;

    let builder = specta_builder();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            paths,
            config: loaded,
            store,
            secrets: Arc::new(KeychainStore),
            session: RwLock::new(session),
            llm: std::sync::RwLock::new(ActiveModel {
                settings: llm,
                model: Arc::new(model),
            }),
            running: Mutex::new(None),
            assistant: Mutex::new(None),
            run_ids: AtomicU64::new(0),
            pending_import: Mutex::new(None),
            pending_host_key: Mutex::new(None),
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

    /// A command missing from `build.rs` or the capabilities is refused in the real app, while
    /// every test with fake commands still passes; this catches it.
    #[test]
    fn every_command_is_permitted() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fresh = std::env::temp_dir().join(format!("dblit-commands-{}.ts", std::process::id()));
        export_to(&fresh);
        let bindings = std::fs::read_to_string(&fresh).expect("read fresh bindings");
        let _ = std::fs::remove_file(&fresh);
        let mut invoked: Vec<String> = bindings
            .split("__TAURI_INVOKE<")
            .skip(1)
            .filter_map(|rest| rest.split("(\"").nth(1)?.split('"').next())
            .map(str::to_owned)
            .collect();
        invoked.sort();
        invoked.dedup();
        assert!(invoked.len() > 30, "parsed {invoked:?}");

        let build = std::fs::read_to_string(root.join("build.rs")).expect("read build.rs");
        let capabilities = std::fs::read_to_string(root.join("capabilities/main.json"))
            .expect("read capabilities");
        for command in &invoked {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "{command} is not listed in build.rs"
            );
            let permission = format!("\"allow-{}\"", command.replace('_', "-"));
            assert!(
                capabilities.contains(&permission),
                "{command} is not granted in capabilities/main.json"
            );
        }
        // And nothing else is: no plugin permission (file system, shell, HTTP, dialogs opened
        // from the page), no permission for a command that no longer exists.
        let granted: serde_json::Value =
            serde_json::from_str(&capabilities).expect("parse capabilities");
        let expected: Vec<String> = invoked
            .iter()
            .map(|c| format!("allow-{}", c.replace('_', "-")))
            .collect();
        for permission in granted["permissions"]
            .as_array()
            .expect("a permission list")
        {
            let name = permission.as_str().unwrap_or_default();
            assert!(
                expected.iter().any(|e| e == name),
                "capabilities/main.json grants {name}, which is not one of the app's commands"
            );
        }
    }

    /// The window's content security policy stays strict: scripts only from the app, no eval,
    /// network only to the backend. A change here is a decision, not a side effect.
    #[test]
    fn the_content_security_policy_stays_strict() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let conf: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("tauri.conf.json")).expect("read tauri.conf.json"),
        )
        .expect("parse tauri.conf.json");
        let security = &conf["app"]["security"];
        let csp = &security["csp"];
        assert_eq!(csp["default-src"], "'self'");
        assert_eq!(csp["script-src"], "'self'");
        assert_eq!(csp["connect-src"], "ipc: http://ipc.localhost");
        assert_eq!(csp["object-src"], "'none'");
        assert_eq!(csp["frame-ancestors"], "'none'");
        assert_eq!(security["freezePrototype"], true);
        assert_eq!(conf["app"]["withGlobalTauri"], false);
        let all = csp.to_string();
        for loose in ["unsafe-eval", "http:", "https:", "*", "blob:"] {
            let allowed_ipc = loose == "http:" && all.matches("http:").count() == 1;
            assert!(
                !all.contains(loose) || allowed_ipc,
                "the CSP allows {loose}: {all}"
            );
        }
    }

    /// The interface never builds HTML from strings nor evaluates code, and never loads from
    /// `blob:` URLs, which the policy refuses; Angular's interpolation escapes everything else.
    #[test]
    fn the_interface_uses_nothing_the_policy_or_angular_would_not_guard() {
        fn walk(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("read ui/src").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                    continue;
                }
                let name = path.to_string_lossy().replace('\\', "/");
                let source = path.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("ts") || e.eq_ignore_ascii_case("html")
                });
                if !source || name.ends_with(".spec.ts") || name.ends_with("bindings.ts") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                for risky in [
                    "innerHTML",
                    "outerHTML",
                    "insertAdjacentHTML",
                    "bypassSecurityTrust",
                    "eval(",
                    "new Function(",
                    "document.write",
                    "createObjectURL",
                ] {
                    if text.contains(risky) {
                        found.push(format!("{name}: {risky}"));
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/src"),
            &mut found,
        );
        assert!(found.is_empty(), "{found:#?}");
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
