//! Query analysis for the visualiser: which tables, columns and joins a query uses, where they
//! appear in the text, and what looks wrong.
//!
//! Names are resolved through a chain of scopes (each SELECT, CTE, derived table and subquery),
//! the way the engine resolves them, so aliases, correlated subqueries and `SELECT *` point at
//! the right schema columns.

mod scope;
mod span;
mod tolerant;

use serde::Serialize;
use sqlparser::parser::Parser;

use crate::schema::Schema;
use span::LineIndex;

/// A range of the query text in UTF-16 code units, the unit JavaScript strings and the editor use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct TextSpan {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct QueryFootprint {
    pub tables: Vec<TableUse>,
    pub columns: Vec<ColumnUse>,
    pub joins: Vec<JoinUse>,
    pub diagnostics: Vec<Diagnostic>,
    /// False when the query did not parse and the result comes from the token scan: the UI shows
    /// it dimmed, because it can be incomplete.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct TableUse {
    /// The schema table this reference resolves to; `None` for CTEs and unknown names.
    pub table_id: Option<String>,
    /// The name as written in the query.
    pub name: String,
    pub alias: Option<String>,
    pub kind: TableUseKind,
    pub span: TextSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum TableUseKind {
    Table,
    Cte,
    Unknown,
}

/// One occurrence of a schema column in the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ColumnUse {
    pub table_id: String,
    /// As spelled in the schema, so the diagram can match it exactly.
    pub column: String,
    pub role: ColumnRole,
    pub span: TextSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum ColumnRole {
    Selected,
    Filtered,
    Joined,
    Grouped,
    Ordered,
    Aggregated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ColumnRef {
    pub table_id: String,
    pub column: String,
}

/// An equality between columns of two tables, in a JOIN condition, USING or WHERE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct JoinUse {
    pub left: ColumnRef,
    pub right: ColumnRef,
    pub kind: JoinKind,
    /// Index into `Schema::relations` of the relation this join follows, if any.
    pub relation: Option<u32>,
    pub span: TextSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
    Cross,
    Other,
    /// Written as a WHERE condition between tables listed with commas.
    Implicit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Diagnostic {
    pub kind: DiagnosticKind,
    pub severity: Severity,
    pub message: String,
    pub span: Option<TextSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    UnknownTable,
    UnknownColumn,
    AmbiguousColumn,
    UnknownAlias,
    /// A join on columns no declared or inferred relation connects: often a mistake.
    JoinWithoutRelation,
    /// A join on a composite key that compares only some of its columns: it matches far more
    /// rows than intended, and the query still runs.
    PartialKey,
    Syntax,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

impl QueryFootprint {
    fn empty(complete: bool) -> Self {
        Self {
            tables: Vec::new(),
            columns: Vec::new(),
            joins: Vec::new(),
            diagnostics: Vec::new(),
            complete,
        }
    }
}

/// Warns about joins that follow a composite relation on only some of its columns. Each
/// equality is recognised on its own, so `resi.ordine_id = righe_ordine.ordine_id` alone looks
/// like a valid join although `riga` is missing.
fn partial_keys(footprint: &mut QueryFootprint, schema: &Schema) {
    use std::collections::{BTreeMap, BTreeSet};
    let mut covered: BTreeMap<u32, (BTreeSet<usize>, TextSpan)> = BTreeMap::new();
    for join in &footprint.joins {
        let Some(index) = join.relation else { continue };
        let Some(relation) = usize::try_from(index)
            .ok()
            .and_then(|i| schema.relations.get(i))
        else {
            continue;
        };
        if relation.from_columns.len() < 2 {
            continue;
        }
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let position = relation
            .from_columns
            .iter()
            .zip(&relation.to_columns)
            .position(|(f, t)| {
                (same(f, &join.left.column) && same(t, &join.right.column))
                    || (same(f, &join.right.column) && same(t, &join.left.column))
            });
        let entry = covered
            .entry(index)
            .or_insert_with(|| (BTreeSet::new(), join.span));
        if let Some(position) = position {
            entry.0.insert(position);
        }
    }
    for (index, (positions, span)) in covered {
        let Some(relation) = usize::try_from(index)
            .ok()
            .and_then(|i| schema.relations.get(i))
        else {
            continue;
        };
        let missing: Vec<&str> = relation
            .from_columns
            .iter()
            .enumerate()
            .filter(|(i, _)| !positions.contains(i))
            .map(|(_, c)| c.as_str())
            .collect();
        if missing.is_empty() {
            continue;
        }
        footprint.diagnostics.push(Diagnostic {
            kind: DiagnosticKind::PartialKey,
            severity: Severity::Warning,
            message: format!(
                "the join between {} and {} must compare every column of their key ({}); {} is missing",
                relation.from_table,
                relation.to_table,
                relation.from_columns.join(", "),
                missing.join(", ")
            ),
            span: Some(span),
        });
    }
}

/// Analyses `sql` against `schema`. Never fails: a query that does not parse yields a partial
/// footprint from the token scan plus a syntax diagnostic.
#[must_use]
pub fn analyze(sql: &str, schema: &Schema) -> QueryFootprint {
    if sql.trim().is_empty() {
        return QueryFootprint::empty(true);
    }
    let lines = LineIndex::new(sql);
    let sql = &*crate::dialect::plain_spaces(sql, schema.dialect);
    match Parser::parse_sql(schema.dialect.parser_dialect().as_ref(), sql) {
        Ok(statements) => {
            let mut analyzer = scope::Analyzer::new(schema, &lines);
            for statement in &statements {
                analyzer.statement(statement);
            }
            let mut footprint = analyzer.finish();
            footprint.tables.sort_by_key(|t| t.span.start);
            footprint.columns.sort_by_key(|c| c.span.start);
            footprint.joins.sort_by_key(|j| j.span.start);
            partial_keys(&mut footprint, schema);
            footprint
        }
        Err(error) => {
            let mut footprint = QueryFootprint::empty(false);
            footprint.diagnostics.push(Diagnostic {
                kind: DiagnosticKind::Syntax,
                severity: Severity::Error,
                message: error.to_string(),
                span: None,
            });
            for reference in tolerant::scan(sql, schema.dialect) {
                tolerant_table(&mut footprint, schema, &reference, &lines);
            }
            footprint
        }
    }
}

/// Pretty-prints a query, one clause per line. Comments are lost: the formatter works on the
/// parsed tree.
///
/// # Errors
///
/// Returns the parser message when the query does not parse.
pub fn format(sql: &str, dialect: crate::dialect::Dialect) -> Result<String, String> {
    let sql = crate::dialect::plain_spaces(sql, dialect);
    let statements =
        Parser::parse_sql(dialect.parser_dialect().as_ref(), &sql).map_err(|e| e.to_string())?;
    Ok(statements
        .iter()
        .map(|s| format!("{s:#}"))
        .collect::<Vec<_>>()
        .join(";\n\n"))
}

/// A table name found by the token scan.
pub(crate) struct Reference {
    pub parts: Vec<String>,
    /// Line and column (1-based, in characters) of the first and past-the-last character.
    pub start: (u64, u64),
    pub end: (u64, u64),
    pub is_cte: bool,
}

fn tolerant_table(
    footprint: &mut QueryFootprint,
    schema: &Schema,
    reference: &Reference,
    lines: &LineIndex,
) {
    let span = TextSpan {
        start: lines.utf16_offset(reference.start),
        end: lines.utf16_offset(reference.end),
    };
    let name = reference.parts.join(".");
    let (table_id, kind) = if reference.is_cte {
        (None, TableUseKind::Cte)
    } else if let Some(table) = schema.resolve_table(&reference.parts) {
        (Some(table.id.clone()), TableUseKind::Table)
    } else {
        footprint.diagnostics.push(Diagnostic {
            kind: DiagnosticKind::UnknownTable,
            severity: Severity::Error,
            message: format!("no table or view named {name}"),
            span: Some(span),
        });
        (None, TableUseKind::Unknown)
    };
    footprint.tables.push(TableUse {
        table_id,
        name,
        alias: None,
        kind,
        span,
    });
}

#[cfg(test)]
mod tests;
