// Release builds on Windows must not open a console window next to the app; debug builds keep it
// so `just dev` shows panics and early startup errors.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    // The context lives in the binary, not the library, so `cargo test -p dblit-app --lib` compiles
    // without a built frontend.
    match dblit_app::run(tauri::generate_context!()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dblit: {error}");
            ExitCode::FAILURE
        }
    }
}
