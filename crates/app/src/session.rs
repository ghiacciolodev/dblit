//! Opening a database into the app state, shared by the file picker, the recent list and the
//! command line.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use dblit_core::connect::FileDatabase;
use dblit_core::schema::{self, Schema};
use dblit_core::store::Store;

use crate::commands::{CommandError, ErrorCode, OpenedDatabase};

pub struct Session {
    pub db: FileDatabase,
    /// Key under which the store keeps this database's layout, decisions and history.
    pub source: String,
    /// Replaced when the user confirms or rejects an inferred relation; analysis tasks clone
    /// the `Arc` and never hold the lock while they run.
    pub schema: RwLock<Arc<Schema>>,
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
}

/// Opens `path`, reads its schema, adds inferred relations and the user's past decisions on them.
pub async fn open(store: &Store, path: &Path) -> Result<(Session, OpenedDatabase), CommandError> {
    let path = canonical(path);
    let source = display(&path);
    tracing::info!(path = %source, "opening database file");

    let db = FileDatabase::open(&path).await?;
    let schema = load_schema(store, &db, &source).await?;
    let positions = store.positions(&source).await.unwrap_or_else(|error| {
        tracing::warn!(%error, "saved diagram positions could not be read");
        Vec::new()
    });
    let kind = db.kind();
    if let Err(error) = store.touch_recent(&source, kind_name(kind)).await {
        tracing::warn!(%error, "the recent files list could not be updated");
    }
    tracing::info!(
        tables = schema.tables.len(),
        relations = schema.relations.len(),
        "schema loaded"
    );

    let opened = OpenedDatabase {
        name: path
            .file_name()
            .map_or_else(|| source.clone(), |n| n.to_string_lossy().into_owned()),
        source: source.clone(),
        kind,
        schema: schema.clone(),
        positions,
    };
    let session = Session {
        db,
        source,
        schema: RwLock::new(Arc::new(schema)),
    };
    Ok((session, opened))
}

pub async fn load_schema(
    store: &Store,
    db: &FileDatabase,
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

pub fn kind_name(kind: dblit_core::connect::FileKind) -> &'static str {
    match kind {
        dblit_core::connect::FileKind::Sqlite => "sqlite",
        dblit_core::connect::FileKind::Duckdb => "duckdb",
    }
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
    use super::display;
    use std::path::Path;

    #[test]
    fn drive_paths_lose_the_verbatim_prefix() {
        assert_eq!(display(Path::new(r"\\?\C:\data\a.db")), r"C:\data\a.db");
        assert_eq!(
            display(Path::new(r"\\?\UNC\server\share")),
            r"\\?\UNC\server\share"
        );
    }
}
