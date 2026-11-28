//! Double-quoted strings written by models trained on SQLite benchmarks: `WHERE nome = "Italia"`.
//!
//! SQLite and MySQL accept `"Italia"` as text when no column has that name, so the query runs,
//! but the analyzer (rightly, by the standard) reads it as a column and reports it as unknown,
//! and the editor would show a warning on a query that works. Rewriting such strings with single
//! quotes keeps the query's meaning in those two engines and makes it standard SQL. Names that do
//! exist in the schema stay double-quoted identifiers.

use std::collections::HashSet;

use sqlparser::tokenizer::{Token, Tokenizer};

use crate::dialect::Dialect;
use crate::schema::Schema;

/// `sql` with double-quoted strings that name nothing in the schema turned into single-quoted
/// text, on SQLite and MySQL. Other dialects, and text that does not tokenize, come back as is.
#[must_use]
pub fn single_quote_strings(sql: &str, schema: &Schema) -> String {
    if !matches!(schema.dialect, Dialect::Sqlite | Dialect::Mysql) {
        return sql.to_owned();
    }
    let dialect = schema.dialect.parser_dialect();
    let Ok(tokens) = Tokenizer::new(dialect.as_ref(), sql).tokenize() else {
        return sql.to_owned();
    };
    let names: HashSet<String> = schema
        .tables
        .iter()
        .flat_map(|t| {
            std::iter::once(t.name.to_lowercase())
                .chain(t.namespace.iter().map(|n| n.to_lowercase()))
                .chain(t.columns.iter().map(|c| c.name.to_lowercase()))
        })
        .collect();

    let mut changed = false;
    let rewritten: String = tokens
        .into_iter()
        .map(|token| match token {
            Token::Word(word)
                if word.quote_style == Some('"') && !names.contains(&word.value.to_lowercase()) =>
            {
                changed = true;
                quoted(&word.value)
            }
            Token::DoubleQuotedString(text) => {
                changed = true;
                quoted(&text)
            }
            other => other.to_string(),
        })
        .collect();
    if changed { rewritten } else { sql.to_owned() }
}

/// Text as a single-quoted SQL literal; the token's own display does not escape quotes.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Column, Table, TableKind};

    fn schema(dialect: Dialect) -> Schema {
        Schema {
            dialect,
            tables: vec![Table {
                id: "paesi".into(),
                namespace: None,
                name: "paesi".into(),
                kind: TableKind::Table,
                columns: vec![Column {
                    name: "Nome Paese".into(),
                    data_type: "TEXT".into(),
                    nullable: true,
                }],
                primary_key: Vec::new(),
                indexes: Vec::new(),
                estimated_rows: None,
                definition: None,
            }],
            relations: Vec::new(),
        }
    }

    #[test]
    fn strings_become_single_quoted_and_names_stay() {
        let s = schema(Dialect::Sqlite);
        assert_eq!(
            single_quote_strings(
                r#"SELECT "Nome Paese" FROM paesi WHERE "Nome Paese" = "Italia""#,
                &s
            ),
            r#"SELECT "Nome Paese" FROM paesi WHERE "Nome Paese" = 'Italia'"#
        );
        assert_eq!(
            single_quote_strings(r#"SELECT 1 WHERE x LIKE "%2024%""#, &s),
            "SELECT 1 WHERE x LIKE '%2024%'"
        );
        // A quote inside the text is escaped the SQL way.
        assert_eq!(
            single_quote_strings(r#"SELECT 1 WHERE x = "L'Aquila""#, &s),
            "SELECT 1 WHERE x = 'L''Aquila'"
        );
    }

    #[test]
    fn postgres_double_quotes_are_always_names() {
        let s = schema(Dialect::Postgres);
        let sql = r#"SELECT 1 WHERE x = "Italia""#;
        assert_eq!(single_quote_strings(sql, &s), sql);
    }

    #[test]
    fn queries_without_such_strings_are_untouched() {
        let s = schema(Dialect::Mysql);
        let sql = "SELECT  nome\nFROM paesi -- comment\nWHERE nome = 'Italia'";
        assert_eq!(single_quote_strings(sql, &s), sql);
    }
}
