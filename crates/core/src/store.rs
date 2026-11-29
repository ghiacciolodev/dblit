//! The app's own SQLite database: recent files, diagram positions, decisions on inferred
//! relations and query history. Never secrets.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use crate::connect::{ConnectionProfile, ServerEngine, TlsMode, TlsSettings};

/// History is for recalling recent work, not an audit log; old entries are dropped.
const HISTORY_KEEP: i64 = 500;

#[derive(Debug, thiserror::Error)]
#[error("the app database failed: {0}")]
pub struct StoreError(#[from] sqlx::Error);

impl From<sqlx::migrate::MigrateError> for StoreError {
    fn from(error: sqlx::migrate::MigrateError) -> Self {
        Self(sqlx::Error::Migrate(Box::new(error)))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct RecentSource {
    pub source: String,
    pub kind: String,
    pub opened_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct TablePosition {
    pub table_id: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Confirmed,
    Rejected,
}

impl Decision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct HistoryEntry {
    pub id: f64,
    pub sql: String,
    pub ran_at: f64,
    pub elapsed_ms: Option<u32>,
    pub row_count: Option<u32>,
    pub error: Option<String>,
}

/// A note the user wrote about a table, or about one of its columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Note {
    pub table_id: String,
    /// `None` for a note on the whole table.
    pub column: Option<String>,
    pub text: String,
}

/// A description a model wrote about a table, or about one of its columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Description {
    pub table_id: String,
    /// `None` for the whole table.
    pub column: Option<String>,
    pub text: String,
    /// The table's fingerprint when it was described.
    pub fingerprint: String,
}

/// What happened when a query ran, for the history.
#[derive(Debug, Clone)]
pub enum Outcome {
    Rows { count: u32, elapsed_ms: u32 },
    Failed(String),
}

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens (or creates) the store and applies pending migrations.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be opened or a migration fails.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        Self::with_options(options).await
    }

    /// A throwaway store, used when the file cannot be opened so the app still starts.
    ///
    /// # Errors
    ///
    /// Fails only if SQLite itself cannot start.
    pub async fn in_memory() -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new().in_memory(true);
        Self::with_options(options).await
    }

    async fn with_options(options: SqliteConnectOptions) -> Result<Self, StoreError> {
        // One connection: writes are tiny and rare, and an in-memory database exists per
        // connection, so a pool of several would split it.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    /// Saved connection profiles, by name.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn connections(&self) -> Result<Vec<ConnectionProfile>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, name, engine, host, port, database, username, tls_mode,
                    ca_file, client_cert_file, client_key_file, ssh
             FROM connections ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(profile_from_row).collect()
    }

    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn connection(&self, id: &str) -> Result<Option<ConnectionProfile>, StoreError> {
        let row = sqlx::query(
            "SELECT id, name, engine, host, port, database, username, tls_mode,
                    ca_file, client_cert_file, client_key_file, ssh
             FROM connections WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(profile_from_row).transpose()
    }

    /// Inserts or replaces the profile with the same id.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn save_connection(&self, profile: &ConnectionProfile) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO connections (id, name, engine, host, port, database, username, tls_mode,
                                      ca_file, client_cert_file, client_key_file, created_at, ssh)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                 name = excluded.name, engine = excluded.engine, host = excluded.host,
                 port = excluded.port, database = excluded.database, username = excluded.username,
                 tls_mode = excluded.tls_mode, ca_file = excluded.ca_file,
                 client_cert_file = excluded.client_cert_file,
                 client_key_file = excluded.client_key_file, ssh = excluded.ssh",
        )
        .bind(&profile.id)
        .bind(&profile.name)
        .bind(profile.engine.name())
        .bind(&profile.host)
        .bind(i64::from(profile.port))
        .bind(&profile.database)
        .bind(&profile.username)
        .bind(tls_mode_name(profile.tls.mode))
        .bind(&profile.tls.ca_file)
        .bind(&profile.tls.client_cert_file)
        .bind(&profile.tls.client_key_file)
        .bind(now_ms())
        .bind(
            profile
                .ssh
                .as_ref()
                .and_then(|ssh| serde_json::to_string(ssh).ok()),
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes the profile and everything remembered about it.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn delete_connection(&self, id: &str) -> Result<(), StoreError> {
        let source = connection_source(id);
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM connections WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for table in [
            "DELETE FROM diagram_positions WHERE source = ?",
            "DELETE FROM relation_decisions WHERE source = ?",
            "DELETE FROM query_history WHERE source = ?",
            "DELETE FROM notes WHERE source = ?",
        ] {
            sqlx::query(table).bind(&source).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn touch_recent(&self, source: &str, kind: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO recent_sources (source, kind, opened_at) VALUES (?, ?, ?)
             ON CONFLICT (source) DO UPDATE SET kind = excluded.kind, opened_at = excluded.opened_at",
        )
        .bind(source)
        .bind(kind)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn recent(&self, limit: u32) -> Result<Vec<RecentSource>, StoreError> {
        let rows = sqlx::query(
            "SELECT source, kind, opened_at FROM recent_sources ORDER BY opened_at DESC LIMIT ?",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(RecentSource {
                    source: row.try_get(0)?,
                    kind: row.try_get(1)?,
                    opened_at: ms_to_f64(row.try_get(2)?),
                })
            })
            .collect()
    }

    /// Whether `source` was opened before. Reopening from the recent list skips the file
    /// picker, so only paths the user once chose themselves may be reopened that way.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn is_recent(&self, source: &str) -> Result<bool, StoreError> {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM recent_sources WHERE source = ?")
                .bind(source)
                .fetch_optional(&self.pool)
                .await?;
        Ok(found.is_some())
    }

    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn positions(&self, source: &str) -> Result<Vec<TablePosition>, StoreError> {
        let rows = sqlx::query("SELECT table_id, x, y FROM diagram_positions WHERE source = ?")
            .bind(source)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                Ok(TablePosition {
                    table_id: row.try_get(0)?,
                    x: row.try_get(1)?,
                    y: row.try_get(2)?,
                })
            })
            .collect()
    }

    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn save_position(
        &self,
        source: &str,
        position: &TablePosition,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO diagram_positions (source, table_id, x, y) VALUES (?, ?, ?, ?)
             ON CONFLICT (source, table_id) DO UPDATE SET x = excluded.x, y = excluded.y",
        )
        .bind(source)
        .bind(&position.table_id)
        .bind(position.x)
        .bind(position.y)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn clear_positions(&self, source: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM diagram_positions WHERE source = ?")
            .bind(source)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn relation_decisions(
        &self,
        source: &str,
    ) -> Result<Vec<(String, Decision)>, StoreError> {
        let rows =
            sqlx::query("SELECT relation, decision FROM relation_decisions WHERE source = ?")
                .bind(source)
                .fetch_all(&self.pool)
                .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let decision = match row.try_get::<String, _>(1)?.as_str() {
                "confirmed" => Decision::Confirmed,
                _ => Decision::Rejected,
            };
            out.push((row.try_get(0)?, decision));
        }
        Ok(out)
    }

    /// The user's notes on this database's tables and columns.
    ///
    /// # Errors
    ///
    /// Fails when the app database cannot be read.
    pub async fn notes(&self, source: &str) -> Result<Vec<Note>, StoreError> {
        let rows = sqlx::query(
            "SELECT table_id, column_name, text FROM notes WHERE source = ?
             ORDER BY table_id, column_name",
        )
        .bind(source)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let column: String = row.try_get(1)?;
                Ok(Note {
                    table_id: row.try_get(0)?,
                    column: (!column.is_empty()).then_some(column),
                    text: row.try_get(2)?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(StoreError)
    }

    /// Saves a note; empty text deletes it.
    ///
    /// # Errors
    ///
    /// Fails when the app database cannot be written.
    pub async fn save_note(&self, source: &str, note: &Note) -> Result<(), StoreError> {
        let column = note.column.as_deref().unwrap_or("");
        let text = note.text.trim();
        if text.is_empty() {
            sqlx::query("DELETE FROM notes WHERE source = ? AND table_id = ? AND column_name = ?")
                .bind(source)
                .bind(&note.table_id)
                .bind(column)
                .execute(&self.pool)
                .await?;
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO notes (source, table_id, column_name, text, updated_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (source, table_id, column_name) DO UPDATE
             SET text = excluded.text, updated_at = excluded.updated_at",
        )
        .bind(source)
        .bind(&note.table_id)
        .bind(column)
        .bind(text)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The descriptions a model wrote for the tables of `source`.
    ///
    /// # Errors
    ///
    /// Fails when the app database cannot be read.
    pub async fn descriptions(&self, source: &str) -> Result<Vec<Description>, StoreError> {
        let rows = sqlx::query(
            "SELECT table_id, column_name, text, fingerprint FROM descriptions WHERE source = ?
             ORDER BY table_id, column_name",
        )
        .bind(source)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let column: String = row.try_get(1)?;
                Ok(Description {
                    table_id: row.try_get(0)?,
                    column: (!column.is_empty()).then_some(column),
                    text: row.try_get(2)?,
                    fingerprint: row.try_get(3)?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(StoreError)
    }

    /// Replaces every description of one table with `entries`, as (column, text).
    ///
    /// # Errors
    ///
    /// Fails when the app database cannot be written.
    pub async fn save_descriptions(
        &self,
        source: &str,
        table_id: &str,
        fingerprint: &str,
        model: &str,
        entries: &[(Option<String>, String)],
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM descriptions WHERE source = ? AND table_id = ?")
            .bind(source)
            .bind(table_id)
            .execute(&mut *tx)
            .await?;
        let now = now_ms();
        for (column, text) in entries {
            sqlx::query(
                "INSERT OR REPLACE INTO descriptions
                 (source, table_id, column_name, text, fingerprint, model, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(source)
            .bind(table_id)
            .bind(column.as_deref().unwrap_or(""))
            .bind(text)
            .bind(fingerprint)
            .bind(model)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The column values saved for `source`, if they were read for this schema `fingerprint`
    /// less than `max_age_ms` ago.
    ///
    /// # Errors
    ///
    /// Fails when the app database cannot be read.
    pub async fn cached_values(
        &self,
        source: &str,
        fingerprint: &str,
        max_age_ms: i64,
    ) -> Result<Option<String>, StoreError> {
        let row = sqlx::query(
            "SELECT facts FROM column_values
             WHERE source = ? AND fingerprint = ? AND gathered_at >= ?",
        )
        .bind(source)
        .bind(fingerprint)
        .bind(now_ms().saturating_sub(max_age_ms))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.try_get(0)).transpose()?)
    }

    /// Saves the column values read for `source`, replacing older ones.
    ///
    /// # Errors
    ///
    /// Fails when the app database cannot be written.
    pub async fn save_values(
        &self,
        source: &str,
        fingerprint: &str,
        facts: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR REPLACE INTO column_values (source, fingerprint, facts, gathered_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(source)
        .bind(fingerprint)
        .bind(facts)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn decide_relation(
        &self,
        source: &str,
        relation: &str,
        decision: Decision,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO relation_decisions (source, relation, decision, decided_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (source, relation) DO UPDATE
             SET decision = excluded.decision, decided_at = excluded.decided_at",
        )
        .bind(source)
        .bind(relation)
        .bind(decision.as_str())
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records a run and trims the history of that source.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub async fn add_history(
        &self,
        source: &str,
        sql: &str,
        outcome: &Outcome,
    ) -> Result<(), StoreError> {
        let (elapsed, rows, error) = match outcome {
            Outcome::Rows { count, elapsed_ms } => {
                (Some(i64::from(*elapsed_ms)), Some(i64::from(*count)), None)
            }
            Outcome::Failed(message) => (None, None, Some(message.as_str())),
        };
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO query_history (source, sql, ran_at, elapsed_ms, row_count, error)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(source)
        .bind(sql)
        .bind(now_ms())
        .bind(elapsed)
        .bind(rows)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM query_history WHERE source = ?1 AND id NOT IN (
                 SELECT id FROM query_history WHERE source = ?1 ORDER BY ran_at DESC, id DESC LIMIT ?2
             )",
        )
        .bind(source)
        .bind(HISTORY_KEEP)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Most recent first.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub async fn history(&self, source: &str, limit: u32) -> Result<Vec<HistoryEntry>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, sql, ran_at, elapsed_ms, row_count, error FROM query_history
             WHERE source = ? ORDER BY ran_at DESC, id DESC LIMIT ?",
        )
        .bind(source)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(HistoryEntry {
                    id: ms_to_f64(row.try_get(0)?),
                    sql: row.try_get(1)?,
                    ran_at: ms_to_f64(row.try_get(2)?),
                    elapsed_ms: row
                        .try_get::<Option<i64>, _>(3)?
                        .and_then(|v| u32::try_from(v).ok()),
                    row_count: row
                        .try_get::<Option<i64>, _>(4)?
                        .and_then(|v| u32::try_from(v).ok()),
                    error: row.try_get(5)?,
                })
            })
            .collect()
    }
}

/// The key under which a connection's layout, decisions and history are stored.
#[must_use]
pub fn connection_source(id: &str) -> String {
    format!("connection:{id}")
}

fn profile_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ConnectionProfile, StoreError> {
    let engine = match row.try_get::<String, _>(2)?.as_str() {
        "mysql" => ServerEngine::Mysql,
        _ => ServerEngine::Postgres,
    };
    let mode = match row.try_get::<String, _>(7)?.as_str() {
        "verify" => TlsMode::Verify,
        "no_verify" => TlsMode::NoVerify,
        "disabled" => TlsMode::Disabled,
        _ => TlsMode::Auto,
    };
    Ok(ConnectionProfile {
        id: row.try_get(0)?,
        name: row.try_get(1)?,
        engine,
        host: row.try_get(3)?,
        port: u16::try_from(row.try_get::<i64, _>(4)?).unwrap_or(0),
        database: row.try_get(5)?,
        username: row.try_get(6)?,
        tls: TlsSettings {
            mode,
            ca_file: row.try_get(8)?,
            client_cert_file: row.try_get(9)?,
            client_key_file: row.try_get(10)?,
        },
        // Unreadable settings, from a later version, count as none: the profile still opens
        // for editing.
        ssh: row
            .try_get::<Option<String>, _>(11)?
            .and_then(|text| serde_json::from_str(&text).ok()),
    })
}

fn tls_mode_name(mode: TlsMode) -> &'static str {
    match mode {
        TlsMode::Auto => "auto",
        TlsMode::Verify => "verify",
        TlsMode::NoVerify => "no_verify",
        TlsMode::Disabled => "disabled",
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Ids and timestamps cross to JavaScript as numbers; both stay far below 2^53.
#[allow(clippy::cast_precision_loss)]
fn ms_to_f64(value: i64) -> f64 {
    value as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn descriptions_are_replaced_per_table() {
        let store = Store::in_memory().await.unwrap();
        let entries = vec![
            (None, "un ordine".to_owned()),
            (Some("stato".to_owned()), "codice".to_owned()),
        ];
        store
            .save_descriptions("db", "ordini", "f1", "m", &entries)
            .await
            .unwrap();
        store
            .save_descriptions(
                "db",
                "clienti",
                "f2",
                "m",
                &[(None, "un cliente".to_owned())],
            )
            .await
            .unwrap();
        store
            .save_descriptions("db", "ordini", "f3", "m", &[(None, "nuovo".to_owned())])
            .await
            .unwrap();

        let saved = store.descriptions("db").await.unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[1].table_id, "ordini");
        assert_eq!(saved[1].text, "nuovo");
        assert_eq!(saved[1].fingerprint, "f3");
        assert_eq!(store.descriptions("other").await.unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn values_are_reused_only_for_the_same_schema_and_while_fresh() {
        let store = Store::in_memory().await.unwrap();
        store.save_values("db", "schema-1", "{}").await.unwrap();

        let hour = 3_600_000;
        assert_eq!(
            store
                .cached_values("db", "schema-1", hour)
                .await
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        assert!(
            store
                .cached_values("db", "schema-2", hour)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .cached_values("db", "schema-1", -hour)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn notes_are_saved_replaced_and_deleted() {
        let store = Store::in_memory().await.unwrap();
        let note = |column: Option<&str>, text: &str| Note {
            table_id: "ordini".into(),
            column: column.map(str::to_owned),
            text: text.into(),
        };
        store
            .save_note("a.db", &note(Some("stato"), "4 = x"))
            .await
            .unwrap();
        store
            .save_note("a.db", &note(Some("stato"), "4 = annullato"))
            .await
            .unwrap();
        store
            .save_note("a.db", &note(None, "orders"))
            .await
            .unwrap();
        store
            .save_note("b.db", &note(None, "other file"))
            .await
            .unwrap();

        let notes = store.notes("a.db").await.unwrap();
        assert_eq!(
            notes,
            [note(None, "orders"), note(Some("stato"), "4 = annullato")]
        );

        store.save_note("a.db", &note(None, "   ")).await.unwrap();
        assert_eq!(store.notes("a.db").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn recent_sources_are_ordered_and_checkable() {
        let store = Store::in_memory().await.unwrap();
        store.touch_recent("/a.sqlite", "sqlite").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        store.touch_recent("/b.duckdb", "duckdb").await.unwrap();
        let recent = store.recent(10).await.unwrap();
        assert_eq!(recent[0].source, "/b.duckdb");
        assert!(store.is_recent("/a.sqlite").await.unwrap());
        assert!(!store.is_recent("/elsewhere").await.unwrap());
    }

    #[tokio::test]
    async fn positions_are_saved_per_source() {
        let store = Store::in_memory().await.unwrap();
        let p = TablePosition {
            table_id: "orders".into(),
            x: 10.0,
            y: 20.0,
        };
        store.save_position("/a", &p).await.unwrap();
        store
            .save_position(
                "/a",
                &TablePosition {
                    x: 30.0,
                    ..p.clone()
                },
            )
            .await
            .unwrap();
        assert_eq!(store.positions("/a").await.unwrap()[0].x, 30.0);
        assert_eq!(store.positions("/b").await.unwrap(), Vec::new());
        store.clear_positions("/a").await.unwrap();
        assert_eq!(store.positions("/a").await.unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn decisions_replace_each_other() {
        let store = Store::in_memory().await.unwrap();
        store
            .decide_relation("/a", "r1", Decision::Rejected)
            .await
            .unwrap();
        store
            .decide_relation("/a", "r1", Decision::Confirmed)
            .await
            .unwrap();
        assert_eq!(
            store.relation_decisions("/a").await.unwrap(),
            [("r1".to_owned(), Decision::Confirmed)]
        );
    }

    #[tokio::test]
    async fn connections_round_trip_and_delete_cleans_up() {
        let store = Store::in_memory().await.unwrap();
        let mut profile = ConnectionProfile {
            id: "c1".into(),
            name: "Shop".into(),
            engine: ServerEngine::Mysql,
            host: "db.example.com".into(),
            port: 3306,
            database: "shop".into(),
            username: "reader".into(),
            tls: TlsSettings {
                mode: TlsMode::NoVerify,
                ..TlsSettings::default()
            },
            ssh: None,
        };
        store.save_connection(&profile).await.unwrap();
        profile.name = "Shop (prod)".into();
        profile.ssh = Some(crate::connect::ssh::SshSettings {
            host: "bastion.example.com".into(),
            port: 2222,
            user: "dev".into(),
            auth: crate::connect::ssh::SshAuth::KeyFile {
                path: "/home/dev/.ssh/id_ed25519".into(),
            },
        });
        store.save_connection(&profile).await.unwrap();
        assert_eq!(store.connections().await.unwrap(), [profile.clone()]);

        let source = connection_source("c1");
        store
            .save_position(
                &source,
                &TablePosition {
                    table_id: "t".into(),
                    x: 1.0,
                    y: 2.0,
                },
            )
            .await
            .unwrap();
        store.delete_connection("c1").await.unwrap();
        assert!(store.connection("c1").await.unwrap().is_none());
        assert_eq!(store.positions(&source).await.unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn history_is_trimmed_and_newest_first() {
        let store = Store::in_memory().await.unwrap();
        for i in 0..(HISTORY_KEEP + 5) {
            store
                .add_history(
                    "/a",
                    &format!("SELECT {i}"),
                    &Outcome::Rows {
                        count: 1,
                        elapsed_ms: 2,
                    },
                )
                .await
                .unwrap();
        }
        store
            .add_history("/a", "SELECT x", &Outcome::Failed("no such column".into()))
            .await
            .unwrap();
        let all = store.history("/a", 10_000).await.unwrap();
        assert_eq!(i64::try_from(all.len()).unwrap(), HISTORY_KEEP);
        assert_eq!(all[0].sql, "SELECT x");
        assert_eq!(all[0].error.as_deref(), Some("no such column"));
    }
}
