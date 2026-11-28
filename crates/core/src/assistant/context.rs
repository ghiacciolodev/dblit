//! The schema as the model reads it: a compact text close to DDL, limited to the chosen tables
//! and to a token budget.
//!
//! Small models write better SQL from something that looks like `CREATE TABLE` than from JSON,
//! and every token saved is time saved on a CPU. Foreign keys are written next to the column
//! (`customer_id INTEGER -> customers.id`) because that is where the model needs them, and so
//! are the facts read from the data and the user's notes:
//! `stato INTEGER -- 4 = annullato; values: 1, 2, 3, 4`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::facts::{ColumnFacts, Facts};
use crate::dialect::Dialect;
use crate::llm::estimate_tokens;
use crate::schema::{Relation, RelationSource, Schema, Table, TableKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub text: String,
    /// Positions in `schema.tables` that made it into the text, in order.
    pub included: Vec<usize>,
    /// Tables shown with their key columns only, to fit the budget.
    pub compacted: Vec<usize>,
    /// Tables left out entirely because the budget ran out.
    pub dropped: Vec<usize>,
}

/// Values listed for a column; longer code lists show their start and their size.
const SHOWN_VALUES: usize = 12;
/// A view's query is shown up to this length: enough for the filter that defines it.
const VIEW_DEFINITION_LEN: usize = 300;

/// Renders `tables` in order, as fully as `budget_tokens` allows: a table that does not fit is
/// shown with its key and annotated columns only, and when even that does not fit the rest are
/// left out.
#[must_use]
///
/// `keep` holds (table id, column) pairs the question names; like keys, relation columns and
/// columns with known values or formats, they survive the shortening.
pub fn render(
    schema: &Schema,
    facts: &Facts,
    tables: &[usize],
    budget_tokens: u32,
    keep: &Keep,
) -> Rendered {
    let mut rendered = Rendered {
        text: String::new(),
        included: Vec::new(),
        compacted: Vec::new(),
        dropped: Vec::new(),
    };
    let mut used = 0u32;
    for &index in tables {
        let Some(table) = schema.tables.get(index) else {
            continue;
        };
        let full = render_table(schema, facts, table, None);
        let full_cost = estimate_tokens(&full);
        if used + full_cost <= budget_tokens {
            used += full_cost;
            rendered.text.push_str(&full);
            rendered.included.push(index);
            continue;
        }
        let compact = render_table(schema, facts, table, Some(keep));
        let compact_cost = estimate_tokens(&compact);
        if used + compact_cost <= budget_tokens {
            used += compact_cost;
            rendered.text.push_str(&compact);
            rendered.included.push(index);
            rendered.compacted.push(index);
        } else {
            rendered.dropped.push(index);
        }
    }
    rendered
}

/// The name to write in SQL: qualified when the table is outside the default namespace, quoted
/// when it is not a plain lower-case identifier.
#[must_use]
pub fn sql_name(dialect: Dialect, table: &Table) -> String {
    let name = quote(dialect, &table.name);
    match table.namespace.as_deref() {
        Some(ns) if Some(ns) != dialect.default_namespace() => {
            format!("{}.{name}", quote(dialect, ns))
        }
        _ => name,
    }
}

pub(crate) fn quote(dialect: Dialect, ident: &str) -> String {
    let plain = ident
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && ident
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain {
        ident.to_owned()
    } else if dialect == Dialect::Mysql {
        format!("`{}`", ident.replace('`', "``"))
    } else {
        format!("\"{}\"", ident.replace('"', "\"\""))
    }
}

/// Column names the question mentions, as (table id, lower-case column), kept when a table
/// is shrunk to fit.
pub type Keep = BTreeSet<(String, String)>;

/// `compact` holds the question's columns when the table must shrink; `None` renders it whole.
pub(crate) fn render_table(
    schema: &Schema,
    facts: &Facts,
    table: &Table,
    compact: Option<&Keep>,
) -> String {
    let dialect = schema.dialect;
    let outgoing: Vec<&Relation> = schema
        .relations
        .iter()
        .filter(|r| r.from_table == table.id)
        .collect();
    let target = |relation: &Relation| {
        schema
            .table(&relation.to_table)
            .map_or_else(|| relation.to_table.clone(), |t| sql_name(dialect, t))
    };
    let probable = |relation: &Relation| {
        if relation.source == RelationSource::Inferred {
            " (probable)"
        } else {
            ""
        }
    };

    // A table shrunk to fit keeps what the user wrote and drops what a model guessed.
    let described = compact.is_none();
    let mut out = table_header(dialect, facts, table, described);
    let mut omitted = 0usize;
    for column in &table.columns {
        if compact.is_some_and(|keep| !needed(schema, facts, table, &column.name, keep)) {
            omitted += 1;
            continue;
        }
        let in_key = table.primary_key.contains(&column.name);
        // Only single-column keys fit next to the column; composite ones get their own line.
        let reference = outgoing
            .iter()
            .find(|r| r.from_columns.len() == 1 && r.from_columns[0] == column.name);
        let _ = write!(
            out,
            "  {} {}",
            quote(dialect, &column.name),
            column.data_type
        );
        if in_key && table.primary_key.len() == 1 {
            out.push_str(" PRIMARY KEY");
        }
        if let Some(relation) = reference {
            let _ = write!(
                out,
                " -> {}.{}{}",
                target(relation),
                quote(dialect, &relation.to_columns[0]),
                probable(relation)
            );
        }
        let note = facts.column_note(&table.id, &column.name).or_else(|| {
            described
                .then(|| facts.column_description(&table.id, &column.name))
                .flatten()
        });
        let remark = column_remark(note, facts.column(&table.id, &column.name));
        if !remark.is_empty() {
            let _ = write!(out, " -- {remark}");
        }
        out.push('\n');
    }
    if table.primary_key.len() > 1 {
        let _ = writeln!(
            out,
            "  PRIMARY KEY ({})",
            quoted_list(dialect, &table.primary_key)
        );
    }
    for relation in outgoing.iter().filter(|r| r.from_columns.len() > 1) {
        let _ = writeln!(
            out,
            "  ({}) -> {} ({}){}",
            quoted_list(dialect, &relation.from_columns),
            target(relation),
            quoted_list(dialect, &relation.to_columns),
            probable(relation)
        );
    }
    if omitted > 0 {
        let _ = writeln!(out, "  -- {omitted} more columns not shown");
    }
    out.push('\n');
    out
}

/// `TABLE name  -- about N rows; note`, then a view's query.
fn table_header(dialect: Dialect, facts: &Facts, table: &Table, described: bool) -> String {
    let kind = match table.kind {
        TableKind::View => "VIEW",
        TableKind::Table => "TABLE",
    };
    let mut out = format!("{kind} {}", sql_name(dialect, table));
    let mut remarks = Vec::new();
    if let Some(rows) = table.estimated_rows.filter(|r| *r >= 0.0) {
        remarks.push(format!("about {} rows", round_rows(rows)));
    }
    let note = facts.table_note(&table.id).or_else(|| {
        described
            .then(|| facts.table_description(&table.id))
            .flatten()
    });
    if let Some(note) = note {
        remarks.push(one_line(note));
    }
    if !remarks.is_empty() {
        let _ = write!(out, "  -- {}", remarks.join("; "));
    }
    out.push('\n');
    if let Some(definition) = &table.definition {
        let _ = writeln!(out, "  AS {}", shorten(definition, VIEW_DEFINITION_LEN));
    }
    out
}

/// Whether a column stays when its table is shrunk: keys, relation columns, columns with a
/// note or known values or format, and the ones the question names.
fn needed(schema: &Schema, facts: &Facts, table: &Table, column: &str, keep: &Keep) -> bool {
    table.primary_key.iter().any(|k| k == column)
        || facts.column_note(&table.id, column).is_some()
        || facts.column(&table.id, column).is_some()
        || in_relation(schema, &table.id, column)
        || keep.contains(&(table.id.clone(), column.to_lowercase()))
}

/// Whether the column takes part in any relation, from either side: a composite key's every
/// column is needed for a join, not only the one a single-column arrow points from.
fn in_relation(schema: &Schema, table_id: &str, column: &str) -> bool {
    schema.relations.iter().any(|r| {
        (r.from_table == table_id
            && r.from_columns
                .iter()
                .any(|c| c.eq_ignore_ascii_case(column)))
            || (r.to_table == table_id
                && r.to_columns.iter().any(|c| c.eq_ignore_ascii_case(column)))
    })
}

/// What follows `--` on a column line: the user's note first, since it says what the values
/// mean, then the values themselves or an example of their format.
fn column_remark(note: Option<&str>, facts: Option<&ColumnFacts>) -> String {
    let mut parts = Vec::new();
    if let Some(note) = note {
        parts.push(one_line(note));
    }
    if let Some(facts) = facts {
        if facts.complete && !facts.values.is_empty() {
            let shown: Vec<&str> = facts
                .values
                .iter()
                .take(SHOWN_VALUES)
                .map(String::as_str)
                .collect();
            if !facts.exhaustive {
                // Read from the first rows only: other values may exist further on.
                parts.push(format!("values seen: {}", shown.join(", ")));
            } else if facts.values.len() > SHOWN_VALUES {
                parts.push(format!(
                    "values include {} ({} in all)",
                    shown.join(", "),
                    facts.values.len()
                ));
            } else {
                parts.push(format!("values: {}", shown.join(", ")));
            }
        } else if let Some(example) = &facts.example {
            parts.push(format!("written like {example}"));
            if day_first(example) {
                // Small models filter years with LIKE '2025%' out of habit, which never matches
                // a day-first date; saying where the year sits is what makes them notice.
                parts.push("day/month/year: the year is the last 4 characters".into());
            }
        }
    }
    parts.join("; ")
}

/// `'25/03/2025'` or `'25-03-2025'`: dates that start with the day, not the year.
pub(crate) fn day_first(literal: &str) -> bool {
    let text = literal.trim_matches('\'');
    let bytes = text.as_bytes();
    text.len() == 10
        && bytes[2] == bytes[5]
        && matches!(bytes[2], b'/' | b'-' | b'.')
        && text
            .chars()
            .enumerate()
            .all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
}

/// Notes may span lines; the schema has one line per column.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut} ...")
}

fn quoted_list(dialect: Dialect, names: &[String]) -> String {
    names
        .iter()
        .map(|n| quote(dialect, n))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Two significant digits: the estimate is rough and exact digits would only cost tokens.
fn round_rows(rows: f64) -> String {
    if rows < 100.0 {
        return format!("{rows:.0}");
    }
    let magnitude = 10f64.powf(rows.log10().floor() - 1.0);
    format!("{:.0}", (rows / magnitude).round() * magnitude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_values_and_examples_go_after_the_column() {
        let values = ColumnFacts {
            values: vec!["1".into(), "4".into()],
            complete: true,
            exhaustive: true,
            example: None,
        };
        assert_eq!(
            column_remark(Some("4 = annullato"), Some(&values)),
            "4 = annullato; values: 1, 4"
        );
        let date = ColumnFacts {
            values: Vec::new(),
            complete: false,
            exhaustive: true,
            example: Some("'15/03/2025'".into()),
        };
        assert_eq!(
            column_remark(None, Some(&date)),
            "written like '15/03/2025'; day/month/year: the year is the last 4 characters"
        );
        let many = ColumnFacts {
            values: (1..=20).map(|n| n.to_string()).collect(),
            complete: true,
            exhaustive: true,
            example: None,
        };
        assert!(column_remark(None, Some(&many)).ends_with("(20 in all)"));
        assert_eq!(column_remark(None, None), "");
    }

    #[test]
    fn row_estimates_are_rounded() {
        assert_eq!(round_rows(7.0), "7");
        assert_eq!(round_rows(12_345.0), "12000");
        assert_eq!(round_rows(987.0), "990");
    }

    #[test]
    fn identifiers_are_quoted_only_when_needed() {
        assert_eq!(quote(Dialect::Postgres, "orders"), "orders");
        assert_eq!(quote(Dialect::Postgres, "Order Lines"), "\"Order Lines\"");
        assert_eq!(quote(Dialect::Mysql, "Order"), "`Order`");
        assert_eq!(quote(Dialect::Sqlite, "2024_sales"), "\"2024_sales\"");
    }
}
