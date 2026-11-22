//! Core logic of dblit.
//!
//! Nothing in this crate depends on Tauri: the desktop app and `dblit-cli` both link it, so the
//! evaluation runs exactly the code that ships in the app.

pub mod analyze;
pub mod config;
pub mod connect;
pub mod dialect;
pub mod paths;
pub mod schema;

#[cfg(test)]
mod test_support;
