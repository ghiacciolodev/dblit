//! The schema as the model reads it: a compact text close to DDL, limited to the chosen tables
//! and to a token budget.
//!
//! Small models write better SQL from something that looks like `CREATE TABLE` than from JSON,
//! and every token saved is time saved on a CPU. Foreign keys are written next to the column
//! (`customer_id INTEGER -> customers.id`) because that is where the model needs them.

use std::fmt::Write as _;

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

/// Renders `tables` in order, as fully as `budget_tokens` allows: a table that does not fit is
/// shown with its key columns only, and when even that does not fit the rest are left out.
#[must_use]
pub fn render(schema: &Schema, tables: &[usize], budget_tokens: u32) -> Rendered {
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
        let full = render_table(schema, table, false);
        let full_cost = estimate_tokens(&full);
        if used + full_cost <= budget_tokens {
            used += full_cost;
            rendered.text.push_str(&full);
            rendered.included.push(index);
            continue;
        }
        let compact = render_table(schema, table, true);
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

fn quote(dialect: Dialect, ident: &str) -> String {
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

fn render_table(schema: &Schema, table: &Table, compact: bool) -> String {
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

    let mut out = String::new();
    let kind = match table.kind {
        TableKind::View => "VIEW",
        TableKind::Table => "TABLE",
    };
    let _ = write!(out, "{kind} {}", sql_name(dialect, table));
    if let Some(rows) = table.estimated_rows.filter(|r| *r >= 0.0) {
        let _ = write!(out, "  -- about {} rows", round_rows(rows));
    }
    out.push('\n');

    let mut omitted = 0usize;
    for column in &table.columns {
        let in_key = table.primary_key.contains(&column.name);
        // Only single-column keys fit next to the column; composite ones get their own line.
        let reference = outgoing
            .iter()
            .find(|r| r.from_columns.len() == 1 && r.from_columns[0] == column.name);
        if compact && !in_key && reference.is_none() {
            omitted += 1;
            continue;
        }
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
