//! Query analysis for the visualiser: which schema tables a query uses, and where in the text.
//!
//! This first version resolves table references only. Columns, joins and scopes come later; the
//! output type already carries spans so the editor and the diagram can point at the same text.

mod span;
mod tolerant;

use std::collections::HashSet;
use std::ops::ControlFlow;

use serde::Serialize;
use sqlparser::ast::{ObjectName, ObjectNamePart, Query, Statement, Visit, Visitor};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Diagnostic {
    pub kind: DiagnosticKind,
    pub message: String,
    pub span: Option<TextSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    UnknownTable,
    Syntax,
}

/// Analyses `sql` against `schema`. Never fails: a query that does not parse yields a partial
/// footprint from the token scan plus a syntax diagnostic.
#[must_use]
pub fn analyze(sql: &str, schema: &Schema) -> QueryFootprint {
    let dialect = schema.dialect;
    if sql.trim().is_empty() {
        return QueryFootprint {
            tables: Vec::new(),
            diagnostics: Vec::new(),
            complete: true,
        };
    }

    let lines = LineIndex::new(sql);
    match Parser::parse_sql(dialect.parser_dialect().as_ref(), sql) {
        Ok(statements) => {
            let references = collect_references(&statements);
            let mut footprint = QueryFootprint {
                tables: Vec::new(),
                diagnostics: Vec::new(),
                complete: true,
            };
            for reference in references {
                resolve(&mut footprint, schema, &reference, &lines);
            }
            footprint
        }
        Err(error) => {
            let scan = tolerant::scan(sql, dialect);
            let mut footprint = QueryFootprint {
                tables: Vec::new(),
                diagnostics: vec![Diagnostic {
                    kind: DiagnosticKind::Syntax,
                    message: error.to_string(),
                    span: None,
                }],
                complete: false,
            };
            for reference in scan {
                resolve(&mut footprint, schema, &reference, &lines);
            }
            footprint
        }
    }
}

/// A table name found in the query, before resolution against the schema.
pub(crate) struct Reference {
    pub parts: Vec<String>,
    /// Line and column (1-based, in characters) of the first and past-the-last character.
    pub start: (u64, u64),
    pub end: (u64, u64),
    pub is_cte: bool,
}

fn resolve(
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
    if reference.is_cte {
        footprint.tables.push(TableUse {
            table_id: None,
            name,
            kind: TableUseKind::Cte,
            span,
        });
        return;
    }
    if let Some(table) = schema.resolve_table(&reference.parts) {
        footprint.tables.push(TableUse {
            table_id: Some(table.id.clone()),
            name,
            kind: TableUseKind::Table,
            span,
        });
    } else {
        footprint.diagnostics.push(Diagnostic {
            kind: DiagnosticKind::UnknownTable,
            message: format!("no table or view named {name}"),
            span: Some(span),
        });
        footprint.tables.push(TableUse {
            table_id: None,
            name,
            kind: TableUseKind::Unknown,
            span,
        });
    }
}

fn collect_references(statements: &[Statement]) -> Vec<Reference> {
    let mut ctes = CteNames::default();
    for statement in statements {
        let _ = statement.visit(&mut ctes);
    }

    let mut references = Vec::new();
    for statement in statements {
        let _ = sqlparser::ast::visit_relations(statement, |name: &ObjectName| {
            if let Some(reference) = reference_from(name, &ctes.names) {
                references.push(reference);
            }
            ControlFlow::<()>::Continue(())
        });
    }
    references.sort_by_key(|r| r.start);
    references
}

fn reference_from(name: &ObjectName, ctes: &HashSet<String>) -> Option<Reference> {
    let mut idents = Vec::with_capacity(name.0.len());
    for part in &name.0 {
        // A computed name part (dialect-specific functions) cannot be resolved statically.
        let ObjectNamePart::Identifier(ident) = part else {
            return None;
        };
        idents.push(ident);
    }
    let (first, last) = (idents.first()?, idents.last()?);
    let parts: Vec<String> = idents.iter().map(|i| i.value.clone()).collect();
    let is_cte = parts.len() == 1 && ctes.contains(&parts[0].to_lowercase());
    Some(Reference {
        start: (first.span.start.line, first.span.start.column),
        end: (last.span.end.line, last.span.end.column),
        parts,
        is_cte,
    })
}

/// CTE names are collected per query tree. A name used outside its WITH would be misread as a
/// CTE, which only costs a missing highlight; full scope resolution replaces this later.
#[derive(Default)]
struct CteNames {
    names: HashSet<String>,
}

impl Visitor for CteNames {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                self.names.insert(cte.alias.name.value.to_lowercase());
            }
        }
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::Dialect;
    use crate::schema::{Column, Table, TableKind};

    fn table(namespace: Option<&str>, name: &str) -> Table {
        Table {
            id: crate::schema::table_id(namespace, name),
            namespace: namespace.map(str::to_owned),
            name: name.to_owned(),
            kind: TableKind::Table,
            columns: vec![Column {
                name: "id".into(),
                data_type: "INTEGER".into(),
                nullable: false,
            }],
            primary_key: vec!["id".into()],
            indexes: Vec::new(),
            estimated_rows: None,
        }
    }

    fn shop(dialect: Dialect) -> Schema {
        let ns = match dialect {
            Dialect::Sqlite => None,
            Dialect::Duckdb => Some("main"),
        };
        Schema {
            dialect,
            tables: vec![table(ns, "customers"), table(ns, "orders")],
            relations: Vec::new(),
        }
    }

    fn ids(footprint: &QueryFootprint) -> Vec<Option<&str>> {
        footprint
            .tables
            .iter()
            .map(|t| t.table_id.as_deref())
            .collect()
    }

    fn text(sql: &str, span: TextSpan) -> String {
        let units: Vec<u16> = sql.encode_utf16().collect();
        String::from_utf16(&units[span.start as usize..span.end as usize]).unwrap()
    }

    #[test]
    fn join_with_aliases_resolves_both_tables() {
        let sql = "SELECT c.name FROM customers c JOIN orders AS o ON o.customer_id = c.id";
        let footprint = analyze(sql, &shop(Dialect::Sqlite));
        assert!(footprint.complete);
        assert_eq!(footprint.diagnostics, Vec::new());
        assert_eq!(ids(&footprint), [Some("customers"), Some("orders")]);
        assert_eq!(text(sql, footprint.tables[1].span), "orders");
    }

    #[test]
    fn identifiers_ignore_case() {
        let footprint = analyze("select * from ORDERS", &shop(Dialect::Sqlite));
        assert_eq!(ids(&footprint), [Some("orders")]);
    }

    #[test]
    fn duckdb_qualified_and_bare_names() {
        let schema = shop(Dialect::Duckdb);
        let footprint = analyze(
            "SELECT * FROM main.orders JOIN customers USING (id)",
            &schema,
        );
        assert_eq!(
            ids(&footprint),
            [Some("main.orders"), Some("main.customers")]
        );
    }

    #[test]
    fn cte_references_are_not_schema_tables() {
        let sql = "WITH recent AS (SELECT * FROM orders) SELECT * FROM recent";
        let footprint = analyze(sql, &shop(Dialect::Sqlite));
        let kinds: Vec<_> = footprint.tables.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [TableUseKind::Table, TableUseKind::Cte]);
        assert_eq!(footprint.diagnostics, Vec::new());
    }

    #[test]
    fn unknown_table_is_reported_with_its_span() {
        let sql = "SELECT * FROM invoices";
        let footprint = analyze(sql, &shop(Dialect::Sqlite));
        assert_eq!(footprint.diagnostics.len(), 1);
        let diagnostic = &footprint.diagnostics[0];
        assert_eq!(diagnostic.kind, DiagnosticKind::UnknownTable);
        assert_eq!(text(sql, diagnostic.span.unwrap()), "invoices");
    }

    #[test]
    fn spans_count_utf16_units_across_lines() {
        let sql = "SELECT '😀 è' AS x\nFROM\n  orders";
        let footprint = analyze(sql, &shop(Dialect::Sqlite));
        assert_eq!(text(sql, footprint.tables[0].span), "orders");
    }

    #[test]
    fn subqueries_are_visited() {
        let footprint = analyze(
            "SELECT * FROM customers WHERE id IN (SELECT customer_id FROM orders)",
            &shop(Dialect::Sqlite),
        );
        assert_eq!(ids(&footprint), [Some("customers"), Some("orders")]);
    }

    #[test]
    fn incomplete_query_falls_back_to_the_token_scan() {
        let sql = "SELECT * FROM orders o JOIN customers c ON";
        let footprint = analyze(sql, &shop(Dialect::Sqlite));
        assert!(!footprint.complete);
        assert_eq!(ids(&footprint), [Some("orders"), Some("customers")]);
        assert_eq!(footprint.diagnostics[0].kind, DiagnosticKind::Syntax);
        assert_eq!(text(sql, footprint.tables[1].span), "customers");
    }

    #[test]
    fn empty_query_has_an_empty_footprint() {
        let footprint = analyze("  \n", &shop(Dialect::Sqlite));
        assert!(footprint.complete && footprint.tables.is_empty());
    }
}
