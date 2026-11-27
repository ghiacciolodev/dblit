//! SQL dialects dblit understands.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    Sqlite,
    Duckdb,
    Postgres,
    Mysql,
}

impl Dialect {
    pub(crate) fn parser_dialect(self) -> Box<dyn sqlparser::dialect::Dialect> {
        match self {
            Self::Sqlite => Box::new(sqlparser::dialect::SQLiteDialect {}),
            Self::Duckdb => Box::new(sqlparser::dialect::DuckDbDialect {}),
            Self::Postgres => Box::new(sqlparser::dialect::PostgreSqlDialect {}),
            Self::Mysql => Box::new(sqlparser::dialect::MySqlDialect {}),
        }
    }

    /// Name for people and for the model's instructions.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Sqlite => "SQLite",
            Self::Duckdb => "DuckDB",
            Self::Postgres => "PostgreSQL",
            Self::Mysql => "MySQL",
        }
    }

    /// Whether names match regardless of case. SQLite and DuckDB ignore case; Postgres folds
    /// unquoted names to lower case, and almost every schema is lower case; MySQL ignores case for
    /// columns and, on most installations, for tables. Treating all four as case-insensitive costs
    /// only the rare schema with two tables differing in case.
    #[must_use]
    pub fn case_insensitive_identifiers(self) -> bool {
        true
    }

    /// Where an unqualified table name is looked up first when several namespaces have it.
    #[must_use]
    pub fn default_namespace(self) -> Option<&'static str> {
        match self {
            Self::Duckdb => Some("main"),
            Self::Postgres => Some("public"),
            Self::Sqlite | Self::Mysql => None,
        }
    }
}
