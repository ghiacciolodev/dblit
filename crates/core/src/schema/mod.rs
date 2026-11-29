//! Logical model of a database schema, independent of the engine it was read from.

mod duckdb;
mod infer;
mod mysql;
mod postgres;
mod sqlite;

pub use infer::infer_relations;

use std::sync::Arc;

use serde::Serialize;

use crate::connect::{Database, Engine};
use crate::dialect::Dialect;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Schema {
    pub dialect: Dialect,
    pub tables: Vec<Table>,
    pub relations: Vec<Relation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Table {
    /// Stable key used by the UI and by query analysis: `namespace.name`, or just `name` when the
    /// engine has a single namespace.
    pub id: String,
    pub namespace: Option<String>,
    pub name: String,
    pub kind: TableKind,
    pub columns: Vec<Column>,
    pub primary_key: Vec<String>,
    pub indexes: Vec<Index>,
    /// From catalog statistics, never from `COUNT(*)`: counting a large table would make opening
    /// a database slow. `None` when the engine keeps no estimate.
    pub estimated_rows: Option<f64>,
    /// For views, the query behind them, as the engine reports it. A view such as `ordini_aperti`
    /// often encodes a rule (open means status 1 or 2) that nothing else in the schema states.
    pub definition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum TableKind {
    Table,
    View,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Column {
    pub name: String,
    /// As declared. SQLite accepts any text here, so it is not normalised.
    pub data_type: String,
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Index {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
}

/// A link between columns of two tables. Composite keys keep their columns in matching order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Relation {
    pub from_table: String,
    pub from_columns: Vec<String>,
    pub to_table: String,
    pub to_columns: Vec<String>,
    pub source: RelationSource,
    /// For inferred relations, how sure the heuristic is, from 0 to 100.
    pub confidence: Option<u8>,
}

/// The query part of a `CREATE VIEW ... AS <query>` statement, with whitespace collapsed. Engines
/// that already return only the query pass through unchanged.
pub(crate) fn view_body(sql: &str) -> String {
    let collapsed = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let upper = collapsed.to_uppercase();
    if upper.starts_with("CREATE ")
        && let Some(at) = upper.find(" AS ")
    {
        return collapsed[at + 4..].trim().trim_end_matches(';').to_owned();
    }
    collapsed.trim_end_matches(';').to_owned()
}

impl Relation {
    /// Stable identity across sessions, used to remember the user's decision on an inferred
    /// relation. Lower case because both file engines ignore identifier case.
    #[must_use]
    pub fn key(&self) -> String {
        format!(
            "{}({})>{}({})",
            self.from_table,
            self.from_columns.join(","),
            self.to_table,
            self.to_columns.join(",")
        )
        .to_lowercase()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum RelationSource {
    /// A foreign key in the database.
    Declared,
    /// Guessed from column names and types; drawn dashed until the user confirms it.
    Inferred,
    /// Inferred, then confirmed by the user.
    Confirmed,
}

#[derive(Debug, thiserror::Error)]
pub enum IntrospectError {
    /// SQLite, PostgreSQL and MySQL all go through sqlx, so this is any of them.
    #[error("reading the database catalog failed: {0}")]
    Sqlite(#[from] sqlx::Error),
    #[error("reading the DuckDB catalog failed: {0}")]
    Duckdb(#[from] ::duckdb::Error),
    #[error("the catalog query was interrupted")]
    Interrupted,
}

impl Schema {
    #[must_use]
    pub fn table(&self, id: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.id == id)
    }

    /// Finds a table by the name used in a query: `name` or `namespace.name`, honouring the
    /// dialect's case rules.
    #[must_use]
    pub fn resolve_table(&self, parts: &[String]) -> Option<&Table> {
        self.resolve_table_index(parts).map(|i| &self.tables[i])
    }

    /// Like [`Schema::resolve_table`], returning the position in `tables`.
    #[must_use]
    pub fn resolve_table_index(&self, parts: &[String]) -> Option<usize> {
        let found = self.resolve_table_ref(parts)?;
        self.tables.iter().position(|t| std::ptr::eq(t, found))
    }

    fn resolve_table_ref(&self, parts: &[String]) -> Option<&Table> {
        let eq = |a: &str, b: &str| {
            if self.dialect.case_insensitive_identifiers() {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        };
        match parts {
            [name] => {
                let mut matches = self.tables.iter().filter(|t| eq(&t.name, name));
                let first = matches.next()?;
                // The same name in two namespaces is ambiguous without a qualifier; prefer the
                // default namespace, as the engine would.
                if matches.next().is_none() {
                    Some(first)
                } else {
                    self.tables.iter().find(|t| {
                        eq(&t.name, name)
                            && t.namespace.as_deref() == self.dialect.default_namespace()
                    })
                }
            }
            [namespace, name] => self.tables.iter().find(|t| {
                eq(&t.name, name) && t.namespace.as_deref().is_some_and(|ns| eq(ns, namespace))
            }),
            // catalog.namespace.name: DuckDB allows it; the catalog is the open file itself.
            [_, namespace, name] => self.resolve_table(&[namespace.clone(), name.clone()]),
            _ => None,
        }
    }
}

/// Applies the user's past decisions to inferred relations: rejected ones disappear, confirmed
/// ones are drawn like declared keys. `decisions` holds relation keys (see [`Relation::key`]).
pub fn apply_decisions<'a>(
    schema: &mut Schema,
    decisions: impl IntoIterator<Item = (&'a str, crate::store::Decision)>,
) {
    use crate::store::Decision;
    let decisions: std::collections::HashMap<&str, Decision> = decisions.into_iter().collect();
    schema.relations.retain_mut(|relation| {
        if relation.source != RelationSource::Inferred {
            return true;
        }
        match decisions.get(relation.key().as_str()) {
            Some(Decision::Rejected) => false,
            Some(Decision::Confirmed) => {
                relation.source = RelationSource::Confirmed;
                true
            }
            None => true,
        }
    });
}

/// Reads tables, columns, keys and indexes with a fixed number of catalog queries, whatever the
/// number of tables.
///
/// # Errors
///
/// Fails when a catalog query fails.
pub async fn introspect(db: &Database) -> Result<Schema, IntrospectError> {
    let mut schema = match db.engine() {
        Engine::Sqlite(pool) => sqlite::introspect(pool).await?,
        Engine::Duckdb(handle) => {
            let conn = Arc::clone(&handle.conn);
            tokio::task::spawn_blocking(move || duckdb::introspect(&conn))
                .await
                .map_err(|_| IntrospectError::Interrupted)??
        }
        Engine::Postgres(pool) => postgres::introspect(pool).await?,
        Engine::Mysql(pool) => mysql::introspect(pool).await?,
    };
    schema.tables.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(schema)
}

pub(crate) fn table_id(namespace: Option<&str>, name: &str) -> String {
    match namespace {
        Some(ns) => format!("{ns}.{name}"),
        None => name.to_owned(),
    }
}
