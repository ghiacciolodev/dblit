//! SQL dialects dblit understands.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    Sqlite,
    Duckdb,
}

impl Dialect {
    pub(crate) fn parser_dialect(self) -> Box<dyn sqlparser::dialect::Dialect> {
        match self {
            Self::Sqlite => Box::new(sqlparser::dialect::SQLiteDialect {}),
            Self::Duckdb => Box::new(sqlparser::dialect::DuckDbDialect {}),
        }
    }

    /// Whether unquoted identifiers match regardless of case. Both file engines fold them, and
    /// SQLite ignores case even for quoted names.
    #[must_use]
    pub fn case_insensitive_identifiers(self) -> bool {
        match self {
            Self::Sqlite | Self::Duckdb => true,
        }
    }
}
