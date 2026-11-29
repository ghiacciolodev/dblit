//! Core logic of dblit.
//!
//! Nothing in this crate depends on Tauri: the desktop app and `dblit-cli` both link it, so the
//! evaluation runs exactly the code that ships in the app.

pub mod analyze;
pub mod assistant;
pub mod config;
pub mod connect;
pub mod dialect;
pub mod eval;
pub mod exec;
pub mod guard;
pub mod import;
pub mod llm;
pub mod paths;
pub mod schema;
pub mod secrets;
pub mod store;

#[cfg(test)]
mod security_tests;
#[cfg(test)]
mod test_support;
