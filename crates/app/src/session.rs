//! Opening a database into the app state: files from the picker, the recent list or the command
//! line, and saved server connections.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use dblit_core::assistant::describe;
use dblit_core::assistant::facts::{self, Facts};
use dblit_core::connect::{ConnectionProfile, Database, ServerInfo};
use dblit_core::schema::{self, Schema};
use dblit_core::store::{Store, connection_source};
use serde::Serialize;

use crate::commands::{CommandError, ErrorCode, OpenedDatabase};

/// Values read from the data are reused for a day: codes and formats rarely change faster, and
/// reading them again takes seconds on a large schema.
const VALUES_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;

pub struct Session {
    pub db: Database,
    /// What the title bar shows: the file name or the connection's name.
    pub name: String,
    /// Key under which the store keeps this database's layout, decisions and history.
    pub source: String,
    /// For servers: what was learned at connect time, for the permanent warnings.
    pub server: Option<ServerInfo>,
    pub warnings: Vec<ConnectionWarning>,
    /// Replaced when the user confirms or rejects an inferred relation; analysis tasks clone
    /// the `Arc` and never hold the lock while they run.
    pub schema: RwLock<Arc<Schema>>,
    /// Values of short code lists, read on the first question and kept for the session.
    column_facts: tokio::sync::OnceCell<Facts>,
}

/// Conditions shown for as long as the connection stays open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConnectionWarning {
    /// The user may change data or structure. dblit stays read-only either way.
    CanWrite { reasons: Vec<String> },
    /// Traffic to a remote server travels in clear text.
    NotEncrypted,
    /// Encrypted, but the server's identity was not checked.
    NotVerified,
}

impl Session {
    /// The current schema, shared.
    ///
    /// # Errors
    ///
    /// Fails only if a thread panicked while replacing the schema.
    pub fn schema(&self) -> Result<Arc<Schema>, CommandError> {
        self.schema
            .read()
            .map(|s| Arc::clone(&s))
            .map_err(|_| CommandError::new(ErrorCode::Internal, "the schema lock was poisoned"))
    }

    /// What the assistant knows about the data: column values (read once, only when allowed) and
    /// the user's current notes.
    ///
    /// # Errors
    ///
    /// Fails only if the schema lock was poisoned.
    pub async fn facts(
        &self,
        store: &Store,
        allow_values: bool,
        on_first_read: impl FnOnce(),
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Facts, CommandError> {
        let schema = self.schema()?;
        let mut known = if allow_values {
            self.column_facts
                .get_or_init(|| async {
                    let fingerprint = describe::schema_fingerprint(&schema);
                    let saved = store
                        .cached_values(&self.source, &fingerprint, VALUES_MAX_AGE_MS)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|text| Facts::from_values_json(&text));
                    if let Some(saved) = saved {
                        return saved;
                    }
                    on_first_read();
                    let read = facts::gather(&self.db, &schema, cancel).await;
                    if let Err(error) = store
                        .save_values(&self.source, &fingerprint, &read.values_json())
                        .await
                    {
                        tracing::warn!(%error, "column values could not be saved");
                    }
                    read
                })
                .await
                .clone()
        } else {
            Facts::default()
        };
        // Descriptions of a table that changed since are stale: they are left out until the
        // table is described again.
        let current: std::collections::HashMap<&str, String> = schema
            .tables
            .iter()
            .map(|t| (t.id.as_str(), describe::fingerprint(t)))
            .collect();
        let descriptions = store
            .descriptions(&self.source)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "descriptions could not be read");
                Vec::new()
            });
        known.set_descriptions(
            descriptions
                .into_iter()
                .filter(|d| current.get(d.table_id.as_str()) == Some(&d.fingerprint))
                .map(|d| (d.table_id, d.column, d.text)),
        );
        let notes = store.notes(&self.source).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "notes could not be read");
            Vec::new()
        });
        known.set_notes(notes.into_iter().map(|n| (n.table_id, n.column, n.text)));
        Ok(known)
    }

    /// Replaces the schema after the user decided on an inferred relation.
    ///
    /// # Errors
    ///
    /// Fails only if a thread panicked while holding the schema lock.
    pub fn set_schema(&self, schema: Schema) -> Result<(), CommandError> {
        let mut slot = self
            .schema
            .write()
            .map_err(|_| CommandError::new(ErrorCode::Internal, "the schema lock was poisoned"))?;
        *slot = Arc::new(schema);
        Ok(())
    }

    /// What the interface needs to show this database.
    ///
    /// # Errors
    ///
    /// Fails only if the schema lock was poisoned.
    pub async fn describe(&self, store: &Store) -> Result<OpenedDatabase, CommandError> {
        let positions = store.positions(&self.source).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "saved diagram positions could not be read");
            Vec::new()
        });
        Ok(OpenedDatabase {
            name: self.name.clone(),
            source: self.source.clone(),
            kind: self.db.kind(),
            schema: (*self.schema()?).clone(),
            positions,
            server: self.server.clone(),
            warnings: self.warnings.clone(),
        })
    }
}

/// Opens a database file, reads its schema, adds inferred relations and the user's past
/// decisions on them.
pub async fn open_file(store: &Store, path: &Path) -> Result<Session, CommandError> {
    let path = canonical(path);
    let source = display(&path);
    tracing::info!(path = %source, "opening database file");

    let db = Database::open_file(&path).await?;
    let schema = load_schema(store, &db, &source).await?;
    if let Err(error) = store.touch_recent(&source, db.kind().name()).await {
        tracing::warn!(%error, "the recent files list could not be updated");
    }
    log_loaded(&schema);
    Ok(Session {
        name: path
            .file_name()
            .map_or_else(|| source.clone(), |n| n.to_string_lossy().into_owned()),
        db,
        source,
        server: None,
        warnings: Vec::new(),
        schema: RwLock::new(Arc::new(schema)),
        column_facts: tokio::sync::OnceCell::new(),
    })
}

/// A session on a server just connected to, read-only, with its schema read.
pub async fn from_server(
    store: &Store,
    profile: &ConnectionProfile,
    db: Database,
    info: ServerInfo,
) -> Result<Session, CommandError> {
    // Host and user identify the server in the log; the password never does.
    tracing::info!(
        engine = profile.engine.name(),
        host = %profile.host,
        user = %profile.username,
        ssh = profile.ssh.is_some(),
        "connected"
    );
    let source = connection_source(&profile.id);
    let schema = load_schema(store, &db, &source).await?;
    log_loaded(&schema);
    Ok(Session {
        name: profile.name.clone(),
        db,
        source,
        warnings: warnings(profile, &info),
        server: Some(info),
        schema: RwLock::new(Arc::new(schema)),
        column_facts: tokio::sync::OnceCell::new(),
    })
}

pub fn warnings(profile: &ConnectionProfile, info: &ServerInfo) -> Vec<ConnectionWarning> {
    let mut out = Vec::new();
    // On this machine traffic never reaches a network, so plain text is no risk. Through an SSH
    // tunnel it is encrypted up to the bastion, whose key was verified.
    if !profile.is_local() && profile.ssh.is_none() {
        if !info.encrypted {
            out.push(ConnectionWarning::NotEncrypted);
        } else if !info.verified {
            out.push(ConnectionWarning::NotVerified);
        }
    }
    if info.write_access.can_write {
        out.push(ConnectionWarning::CanWrite {
            reasons: info.write_access.reasons.clone(),
        });
    }
    out
}

pub async fn load_schema(
    store: &Store,
    db: &Database,
    source: &str,
) -> Result<Schema, CommandError> {
    let mut schema = schema::introspect(db).await?;
    schema::infer_relations(&mut schema);
    let decisions = store
        .relation_decisions(source)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "relation decisions could not be read");
            Vec::new()
        });
    schema::apply_decisions(
        &mut schema,
        decisions
            .iter()
            .map(|(key, decision)| (key.as_str(), *decision)),
    );
    Ok(schema)
}

fn log_loaded(schema: &Schema) {
    tracing::info!(
        tables = schema.tables.len(),
        relations = schema.relations.len(),
        "schema loaded"
    );
}

/// One spelling per file, so the same database opened twice shares its layout and history.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Windows canonical paths start with `\\?\`; people never type that prefix, so it is dropped
/// when what follows is an ordinary drive path.
fn display(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dblit_core::connect::{ServerEngine, TlsSettings, WriteAccess};

    #[test]
    fn drive_paths_lose_the_verbatim_prefix() {
        assert_eq!(display(Path::new(r"\\?\C:\data\a.db")), r"C:\data\a.db");
        assert_eq!(
            display(Path::new(r"\\?\UNC\server\share")),
            r"\\?\UNC\server\share"
        );
    }

    fn info(encrypted: bool, verified: bool, can_write: bool) -> ServerInfo {
        ServerInfo {
            version: "17".into(),
            encrypted,
            verified,
            write_access: WriteAccess {
                can_write,
                reasons: if can_write {
                    vec!["INSERT".into()]
                } else {
                    Vec::new()
                },
            },
        }
    }

    fn profile(host: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: "c".into(),
            name: "c".into(),
            engine: ServerEngine::Postgres,
            host: host.into(),
            port: 5432,
            database: "d".into(),
            username: "u".into(),
            tls: TlsSettings::default(),
            ssh: None,
        }
    }

    #[test]
    fn warnings_depend_on_where_the_server_is() {
        assert_eq!(
            warnings(&profile("localhost"), &info(false, false, false)),
            Vec::new()
        );
        assert_eq!(
            warnings(&profile("db.example.com"), &info(false, false, false)),
            [ConnectionWarning::NotEncrypted]
        );
        assert_eq!(
            warnings(&profile("db.example.com"), &info(true, false, true)),
            [
                ConnectionWarning::NotVerified,
                ConnectionWarning::CanWrite {
                    reasons: vec!["INSERT".into()]
                }
            ]
        );
        assert_eq!(
            warnings(&profile("db.example.com"), &info(true, true, false)),
            Vec::new()
        );
    }
}
