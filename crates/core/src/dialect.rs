//! SQL dialects dblit understands.

use std::borrow::Cow;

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

/// Text copied from a web page or a document often has non-breaking spaces between words, and
/// the SQL tokenizer reads `SELECT`, U+00A0 and `COUNT` as one word: the query fails with an
/// error that shows nothing wrong. Outside quotes each one becomes two plain spaces, the same two
/// bytes, so every position in the text (the editor's marks, the error's column) still matches.
/// Inside quotes it is data and stays.
#[must_use]
pub fn plain_spaces(sql: &str, dialect: Dialect) -> Cow<'_, str> {
    const NBSP: char = '\u{a0}';
    if !sql.contains(NBSP) {
        return Cow::Borrowed(sql);
    }
    // Only MySQL escapes a quote with a backslash; elsewhere a backslash before the closing
    // quote is a character, and skipping the quote would read the rest as quoted.
    let backslash_escapes = dialect == Dialect::Mysql;
    let mut out = String::with_capacity(sql.len());
    let mut quote: Option<char> = None;
    let mut chars = sql.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, NBSP) => out.push_str("  "),
            (None, '\'' | '"' | '`') => {
                quote = Some(c);
                out.push(c);
            }
            (Some(q), _) if c == q => {
                // A doubled quote closes and reopens: the same as staying inside.
                quote = None;
                out.push(c);
            }
            (Some(_), '\\') if backslash_escapes => {
                out.push(c);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            _ => out.push(c),
        }
    }
    Cow::Owned(out)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_breaking_spaces_outside_quotes_become_plain_ones() {
        let nb = '\u{a0}';
        let sql = format!("SELECT{nb}COUNT(*){nb}FROM t WHERE a = 'x{nb}y' AND b = \"c{nb}d\"");
        let plain = plain_spaces(&sql, Dialect::Postgres);
        assert_eq!(
            plain,
            format!("SELECT  COUNT(*)  FROM t WHERE a = 'x{nb}y' AND b = \"c{nb}d\"")
        );
        // Same length in bytes: positions found in the plain text fit the original.
        assert_eq!(plain.len(), sql.len());
        assert!(matches!(
            plain_spaces("SELECT 1", Dialect::Sqlite),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn a_backslash_escapes_a_quote_only_in_mysql() {
        let nb = '\u{a0}';
        let sql = format!("SELECT 'a\\' ,{nb}'b{nb}c'");
        // MySQL: the first string is `a'  ,...` up to the next quote, so the space after the
        // comma is still inside it.
        assert!(plain_spaces(&sql, Dialect::Mysql).contains(&format!(",{nb}'")));
        // Elsewhere the backslash is a character: the first string ends there.
        assert_eq!(
            plain_spaces(&sql, Dialect::Postgres),
            format!("SELECT 'a\\' ,  'b{nb}c'")
        );
    }
}
