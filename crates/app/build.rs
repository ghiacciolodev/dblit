use std::path::Path;

/// Commands the webview may call; must match the list in `specta_builder()`.
const COMMANDS: &[&str] = &[
    "app_info",
    "get_config",
    "set_language",
    "set_theme",
    "check_update",
    "install_update",
    "current_database",
    "open_database",
    "open_recent",
    "recent_sources",
    "list_connections",
    "save_connection",
    "delete_connection",
    "test_connection",
    "open_connection",
    "pick_certificate",
    "trust_host_key",
    "save_csv",
    "save_export",
    "pick_import_file",
    "preview_import",
    "import_file",
    "close_database",
    "analyze_query",
    "format_query",
    "run_query",
    "cancel_query",
    "query_history",
    "save_table_position",
    "reset_layout",
    "decide_relation",
    "assistant_status",
    "save_model_settings",
    "forget_api_key",
    "api_presets",
    "check_api",
    "pull_model",
    "ask_assistant",
    "cancel_assistant",
    "list_notes",
    "save_note",
    "describe_tables",
    "list_descriptions",
];

fn main() {
    // Listing the commands makes Tauri generate one permission per command. The webview can then
    // call only what `capabilities/main.json` grants, instead of every registered command.
    let mut attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));

    // The window and executable icons are read at compile time; without this, new icon files
    // leave the previous ones in the binary until something else changes.
    println!("cargo:rerun-if-changed=icons");

    let windows_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows_msvc {
        // Tauri embeds its manifest only into the app binary, so test binaries start without
        // Common Controls 6 and die with STATUS_ENTRYPOINT_NOT_FOUND. Linking the manifest
        // ourselves covers every target, tests included.
        attributes = attributes
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        println!("cargo:rustc-link-arg=/WX");
    }

    if let Err(error) = tauri_build::try_build(attributes) {
        eprintln!("tauri build script failed: {error:#}");
        std::process::exit(1);
    }
}
