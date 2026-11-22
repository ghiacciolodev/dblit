//! Name resolution over the parsed tree.

use std::ops::ControlFlow;

use sqlparser::ast::{
    BinaryOperator, Expr, Function, GroupByExpr, Ident, JoinConstraint, JoinOperator, ObjectName,
    ObjectNamePart, OrderBy, OrderByKind, Query, Select, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, Statement, TableAlias, TableFactor, TableWithJoins,
    Visit, Visitor,
};
use sqlparser::tokenizer::Span;

use super::span::LineIndex;
use super::{
    ColumnRef, ColumnRole, ColumnUse, Diagnostic, DiagnosticKind, JoinKind, JoinUse,
    QueryFootprint, Severity, TableUse, TableUseKind, TextSpan,
};
use crate::dialect::Dialect;
use crate::schema::Schema;

/// Something rows come from inside one SELECT.
#[derive(Clone)]
struct Source {
    /// Lower-case name a qualifier must match: the alias, or the table name without one.
    /// `None` for unnamed derived tables and table functions.
    name: Option<String>,
    kind: SourceKind,
}

#[derive(Clone)]
enum SourceKind {
    /// A schema table, by index in `Schema::tables`.
    Table(usize),
    /// A CTE or derived table with known output column names (lower case).
    Derived(Vec<String>),
    /// Unknown table, table function or anything whose columns cannot be known. References
    /// that might belong to it are not reported as errors.
    Opaque,
}

/// One level of name resolution. Query levels hold CTEs; SELECT levels hold sources and the
/// projection aliases visible to WHERE, GROUP BY, HAVING and ORDER BY in SQLite and DuckDB.
#[derive(Clone, Default)]
struct Scope<'p> {
    parent: Option<&'p Scope<'p>>,
    /// `None` columns: a recursive CTE seen from inside its own body.
    ctes: Vec<(String, Option<Vec<String>>)>,
    sources: Vec<Source>,
    aliases: Vec<String>,
}

impl Scope<'_> {
    /// The CTE's columns if `name` is a CTE in scope; the inner `None` is a recursive CTE seen
    /// from inside its own body.
    fn cte(&self, name: &str) -> Option<&Option<Vec<String>>> {
        self.ctes
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, cols)| cols)
            .or_else(|| self.parent.and_then(|p| p.cte(name)))
    }

    fn levels(&self) -> impl Iterator<Item = &Scope<'_>> {
        std::iter::successors(Some(self), |s| s.parent)
    }
}

/// A column reference resolved to a schema column.
#[derive(Clone)]
struct Resolved {
    table: usize,
    column: String,
    /// Identifies the source (scope address, position), so a self-join on two aliases
    /// still counts as a join.
    source: (usize, usize),
}

enum Lookup {
    Schema(Resolved),
    /// Exists, but not in a schema table (CTE, derived table, alias, opaque source).
    Elsewhere,
    Missing(Diagnostic),
}

pub(super) struct Analyzer<'a> {
    schema: &'a Schema,
    lines: &'a LineIndex<'a>,
    out: QueryFootprint,
}

impl<'a> Analyzer<'a> {
    pub(super) fn new(schema: &'a Schema, lines: &'a LineIndex<'a>) -> Self {
        Self {
            schema,
            lines,
            out: QueryFootprint::empty(true),
        }
    }

    pub(super) fn finish(self) -> QueryFootprint {
        self.out
    }

    pub(super) fn statement(&mut self, statement: &Statement) {
        match statement {
            Statement::Query(query) => {
                self.query(query, None);
            }
            Statement::Explain { statement, .. } => self.statement(statement),
            // Other statements are refused by the guard; nothing to highlight.
            _ => {}
        }
    }

    /// Returns the query's output column names, lower case.
    fn query(&mut self, query: &Query, parent: Option<&Scope<'_>>) -> Vec<String> {
        let mut scope = Scope {
            parent,
            ..Scope::default()
        };
        if let Some(with) = &query.with {
            for cte in &with.cte_tables {
                let name = cte.alias.name.value.to_lowercase();
                if with.recursive {
                    scope.ctes.push((name.clone(), None));
                }
                let columns = renamed(self.query(&cte.query, Some(&scope)), &cte.alias);
                if let Some(entry) = scope.ctes.iter_mut().find(|(n, _)| *n == name) {
                    entry.1 = Some(columns);
                } else {
                    scope.ctes.push((name, Some(columns)));
                }
            }
        }
        self.set_expr(&query.body, &scope, query.order_by.as_ref())
    }

    fn set_expr(
        &mut self,
        body: &SetExpr,
        scope: &Scope<'_>,
        order_by: Option<&OrderBy>,
    ) -> Vec<String> {
        match body {
            SetExpr::Select(select) => self.select(select, scope, order_by),
            SetExpr::Query(query) => self.query(query, Some(scope)),
            SetExpr::SetOperation { left, right, .. } => {
                let columns = self.set_expr(left, scope, None);
                self.set_expr(right, scope, None);
                columns
            }
            SetExpr::Values(values) => values.rows.first().map_or_else(Vec::new, |row| {
                (1..=row.len()).map(|i| format!("column{i}")).collect()
            }),
            _ => Vec::new(),
        }
    }

    fn select(
        &mut self,
        select: &Select,
        outer: &Scope<'_>,
        order_by: Option<&OrderBy>,
    ) -> Vec<String> {
        let mut scope = Scope {
            parent: Some(outer),
            ..Scope::default()
        };
        for from in &select.from {
            self.table_with_joins(from, &mut scope, outer);
        }

        let mut output = Vec::new();
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr) => {
                    self.expr(expr, &scope, ColumnRole::Selected, None);
                    output.push(expr_name(expr));
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    self.expr(expr, &scope, ColumnRole::Selected, None);
                    let alias = alias.value.to_lowercase();
                    scope.aliases.push(alias.clone());
                    output.push(alias);
                }
                SelectItem::ExprWithAliases { expr, aliases } => {
                    self.expr(expr, &scope, ColumnRole::Selected, None);
                    for alias in aliases {
                        let alias = alias.value.to_lowercase();
                        scope.aliases.push(alias.clone());
                        output.push(alias);
                    }
                }
                SelectItem::Wildcard(options) => {
                    let span = self.text_span(options.wildcard_token.0.span);
                    for source in &scope.sources {
                        output.extend(self.expand(source, span));
                    }
                }
                SelectItem::QualifiedWildcard(kind, options) => {
                    let span = self.text_span(options.wildcard_token.0.span);
                    if let SelectItemQualifiedWildcardKind::ObjectName(name) = kind {
                        output.extend(self.qualified_wildcard(name, &scope, span));
                    }
                }
            }
        }

        if let Some(selection) = &select.selection {
            self.expr(
                selection,
                &scope,
                ColumnRole::Filtered,
                Some(JoinKind::Implicit),
            );
        }
        if let GroupByExpr::Expressions(exprs, _) = &select.group_by {
            for expr in exprs {
                self.expr(expr, &scope, ColumnRole::Grouped, None);
            }
        }
        for expr in select.having.iter().chain(&select.qualify) {
            self.expr(expr, &scope, ColumnRole::Filtered, None);
        }
        if let Some(OrderByKind::Expressions(items)) = order_by.map(|o| &o.kind) {
            for item in items {
                self.expr(&item.expr, &scope, ColumnRole::Ordered, None);
            }
        }
        output
    }

    fn table_with_joins(
        &mut self,
        from: &TableWithJoins,
        scope: &mut Scope<'_>,
        outer: &Scope<'_>,
    ) {
        self.table_factor(&from.relation, scope, outer);
        for join in &from.joins {
            let before = scope.sources.len();
            self.table_factor(&join.relation, scope, outer);
            let (kind, constraint) = join_parts(&join.join_operator);
            match constraint {
                Some(JoinConstraint::On(expr)) => {
                    self.expr(expr, scope, ColumnRole::Joined, Some(kind));
                }
                Some(JoinConstraint::Using(columns) | JoinConstraint::UsingAlias(columns, _)) => {
                    for column in columns {
                        if let Some(ident) = column.0.last().and_then(ObjectNamePart::as_ident) {
                            self.using_column(ident, scope, before, kind);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn table_factor(&mut self, factor: &TableFactor, scope: &mut Scope<'_>, outer: &Scope<'_>) {
        match factor {
            TableFactor::Table {
                name, alias, args, ..
            } => {
                let source = if args.is_some() {
                    // Table function: its columns are unknown here.
                    let alias_name = alias.as_ref().map(|a| a.name.value.as_str());
                    let parts = name_parts(name).map_or_else(Vec::new, |(p, _)| p);
                    Source {
                        name: Some(lower_or(alias_name, &parts)),
                        kind: SourceKind::Opaque,
                    }
                } else {
                    self.named_table(name, alias.as_ref(), scope)
                };
                scope.sources.push(source);
            }
            TableFactor::Derived {
                lateral,
                subquery,
                alias,
                ..
            } => {
                let columns = if *lateral {
                    // LATERAL sees the sources to its left.
                    let left = scope.clone();
                    self.query(subquery, Some(&left))
                } else {
                    self.query(subquery, Some(outer))
                };
                let columns = renamed(columns, alias.as_ref().unwrap_or(&empty_alias()));
                scope.sources.push(Source {
                    name: alias.as_ref().map(|a| a.name.value.to_lowercase()),
                    kind: SourceKind::Derived(columns),
                });
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => self.table_with_joins(table_with_joins, scope, outer),
            _ => scope.sources.push(opaque(None)),
        }
    }

    /// A table or CTE named in FROM: records its use and returns the source it adds.
    fn named_table(
        &mut self,
        name: &ObjectName,
        alias: Option<&TableAlias>,
        scope: &Scope<'_>,
    ) -> Source {
        let alias_name = alias.map(|a| a.name.value.clone());
        let Some((parts, span)) = name_parts(name) else {
            return opaque(alias_name.as_deref());
        };
        let span = self.text_span(span);
        let written = parts.join(".");
        let qualifier = Some(lower_or(alias_name.as_deref(), &parts));
        let no_alias = empty_alias();
        let alias_or_empty = alias.unwrap_or(&no_alias);

        let (table_id, use_kind, kind) = if parts.len() == 1
            && let Some(columns) = scope.cte(&parts[0].to_lowercase())
        {
            let kind = columns.as_ref().map_or(SourceKind::Opaque, |c| {
                SourceKind::Derived(renamed(c.clone(), alias_or_empty))
            });
            (None, TableUseKind::Cte, kind)
        } else if let Some(index) = self.schema.resolve_table_index(&parts) {
            let kind = if alias_or_empty.columns.is_empty() {
                SourceKind::Table(index)
            } else {
                let names = self.schema.tables[index]
                    .columns
                    .iter()
                    .map(|c| c.name.to_lowercase())
                    .collect();
                SourceKind::Derived(renamed(names, alias_or_empty))
            };
            let id = self.schema.tables[index].id.clone();
            (Some(id), TableUseKind::Table, kind)
        } else {
            self.diagnostic(
                DiagnosticKind::UnknownTable,
                format!("no table or view named {written}"),
                span,
            );
            (None, TableUseKind::Unknown, SourceKind::Opaque)
        };

        self.out.tables.push(TableUse {
            table_id,
            name: written,
            alias: alias_name,
            kind: use_kind,
            span,
        });
        Source {
            name: qualifier,
            kind,
        }
    }

    fn expr(&mut self, expr: &Expr, scope: &Scope<'_>, role: ColumnRole, join: Option<JoinKind>) {
        let mut walker = ExprWalker {
            analyzer: self,
            scope,
            role,
            join,
            depth: 0,
            lambdas: 0,
            aggregates: 0,
        };
        let _ = expr.visit(&mut walker);
    }

    fn expand(&mut self, source: &Source, span: TextSpan) -> Vec<String> {
        match &source.kind {
            SourceKind::Table(index) => {
                let table = &self.schema.tables[*index];
                for column in &table.columns {
                    self.out.columns.push(ColumnUse {
                        table_id: table.id.clone(),
                        column: column.name.clone(),
                        role: ColumnRole::Selected,
                        span,
                    });
                }
                table
                    .columns
                    .iter()
                    .map(|c| c.name.to_lowercase())
                    .collect()
            }
            SourceKind::Derived(columns) => columns.clone(),
            SourceKind::Opaque => Vec::new(),
        }
    }

    fn qualified_wildcard(
        &mut self,
        name: &ObjectName,
        scope: &Scope<'_>,
        span: TextSpan,
    ) -> Vec<String> {
        let Some((parts, _)) = name_parts(name) else {
            return Vec::new();
        };
        let qualifier = parts.last().map_or_else(String::new, |p| p.to_lowercase());
        if let Some(source) = scope
            .sources
            .iter()
            .find(|s| s.name.as_deref() == Some(qualifier.as_str()))
        {
            return self.expand(source, span);
        }
        if !has_unnamed_opaque(scope) {
            self.diagnostic(
                DiagnosticKind::UnknownAlias,
                format!("no table or alias {qualifier} in FROM"),
                span,
            );
        }
        Vec::new()
    }

    fn using_column(&mut self, ident: &Ident, scope: &Scope<'_>, split: usize, kind: JoinKind) {
        let span = self.text_span(ident.span);
        let name = ident.value.to_lowercase();
        let find = |range: std::ops::Range<usize>| {
            range
                .into_iter()
                .find_map(|i| match &scope.sources[i].kind {
                    SourceKind::Table(t) => self.column_name(*t, &name).map(|column| Resolved {
                        table: *t,
                        column,
                        source: (addr(scope), i),
                    }),
                    _ => None,
                })
        };
        let left = find(0..split);
        let right = find(split..scope.sources.len());
        for side in left.iter().chain(&right) {
            self.out.columns.push(ColumnUse {
                table_id: self.schema.tables[side.table].id.clone(),
                column: side.column.clone(),
                role: ColumnRole::Joined,
                span,
            });
        }
        if let (Some(left), Some(right)) = (left, right) {
            self.push_join(&left, &right, kind, span);
        }
    }

    fn column_name(&self, table: usize, lower: &str) -> Option<String> {
        self.schema.tables[table]
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(lower))
            .map(|c| c.name.clone())
    }

    /// Resolves `parts` (already lower case) to a column, walking out through the scopes.
    fn lookup(&self, parts: &[String], scope: &Scope<'_>, span: TextSpan) -> Lookup {
        match parts {
            [column] => self.lookup_unqualified(column, scope, span),
            [qualifier, column] => {
                for level in scope.levels() {
                    if let Some((i, source)) = level
                        .sources
                        .iter()
                        .enumerate()
                        .find(|(_, s)| s.name.as_deref() == Some(qualifier.as_str()))
                    {
                        return self.in_source(source, column, (addr(level), i), span);
                    }
                }
                if scope.levels().any(has_unnamed_opaque) {
                    return Lookup::Elsewhere;
                }
                // DuckDB struct field access (`address.city`) looks like a qualified column.
                if let Lookup::Schema(_) | Lookup::Elsewhere =
                    self.lookup_unqualified(qualifier, scope, span)
                {
                    return Lookup::Elsewhere;
                }
                Lookup::Missing(error_at(
                    DiagnosticKind::UnknownAlias,
                    format!("no table or alias {qualifier} in FROM"),
                    span,
                ))
            }
            [namespace, table, column] => {
                for level in scope.levels() {
                    for (i, source) in level.sources.iter().enumerate() {
                        if let SourceKind::Table(t) = source.kind {
                            let candidate = &self.schema.tables[t];
                            let same_table = candidate.name.eq_ignore_ascii_case(table)
                                && candidate
                                    .namespace
                                    .as_deref()
                                    .is_some_and(|ns| ns.eq_ignore_ascii_case(namespace));
                            if same_table {
                                return self.in_source(source, column, (addr(level), i), span);
                            }
                        }
                    }
                }
                Lookup::Elsewhere
            }
            _ => Lookup::Elsewhere,
        }
    }

    fn in_source(
        &self,
        source: &Source,
        column: &str,
        identity: (usize, usize),
        span: TextSpan,
    ) -> Lookup {
        match &source.kind {
            SourceKind::Table(t) => match self.column_name(*t, column) {
                Some(name) => Lookup::Schema(Resolved {
                    table: *t,
                    column: name,
                    source: identity,
                }),
                None if self.implicit_column(column) => Lookup::Elsewhere,
                None => Lookup::Missing(error_at(
                    DiagnosticKind::UnknownColumn,
                    format!(
                        "table {} has no column {column}",
                        self.schema.tables[*t].name
                    ),
                    span,
                )),
            },
            SourceKind::Derived(columns) => {
                if columns.iter().any(|c| c == column) {
                    Lookup::Elsewhere
                } else {
                    Lookup::Missing(error_at(
                        DiagnosticKind::UnknownColumn,
                        format!(
                            "{} has no column {column}",
                            source.name.as_deref().unwrap_or("the subquery")
                        ),
                        span,
                    ))
                }
            }
            SourceKind::Opaque => Lookup::Elsewhere,
        }
    }

    fn lookup_unqualified(&self, column: &str, scope: &Scope<'_>, span: TextSpan) -> Lookup {
        let mut searched_any = false;
        for level in scope.levels() {
            let mut found: Vec<Lookup> = Vec::new();
            let mut opaque = false;
            for (i, source) in level.sources.iter().enumerate() {
                searched_any = true;
                match &source.kind {
                    SourceKind::Table(t) => {
                        if let Some(name) = self.column_name(*t, column) {
                            found.push(Lookup::Schema(Resolved {
                                table: *t,
                                column: name,
                                source: (addr(level), i),
                            }));
                        }
                    }
                    SourceKind::Derived(columns) => {
                        if columns.iter().any(|c| c == column) {
                            found.push(Lookup::Elsewhere);
                        }
                    }
                    SourceKind::Opaque => opaque = true,
                }
            }
            match found.len() {
                1 => return found.remove(0),
                0 if opaque => return Lookup::Elsewhere,
                0 => {
                    if level.aliases.iter().any(|a| a == column) || self.implicit_column(column) {
                        return Lookup::Elsewhere;
                    }
                }
                _ => {
                    return Lookup::Missing(error_at(
                        DiagnosticKind::AmbiguousColumn,
                        format!("{column} exists in more than one table; qualify it"),
                        span,
                    ));
                }
            }
        }
        if searched_any {
            Lookup::Missing(error_at(
                DiagnosticKind::UnknownColumn,
                format!("no column {column} in the tables of this query"),
                span,
            ))
        } else {
            // `SELECT x` without FROM: nothing to check against.
            Lookup::Elsewhere
        }
    }

    /// Columns every table has without declaring them.
    fn implicit_column(&self, column: &str) -> bool {
        self.schema.dialect == Dialect::Sqlite && matches!(column, "rowid" | "oid" | "_rowid_")
    }

    fn record(&mut self, resolved: &Resolved, role: ColumnRole, span: TextSpan) {
        self.out.columns.push(ColumnUse {
            table_id: self.schema.tables[resolved.table].id.clone(),
            column: resolved.column.clone(),
            role,
            span,
        });
    }

    fn push_join(&mut self, left: &Resolved, right: &Resolved, kind: JoinKind, span: TextSpan) {
        let a = ColumnRef {
            table_id: self.schema.tables[left.table].id.clone(),
            column: left.column.clone(),
        };
        let b = ColumnRef {
            table_id: self.schema.tables[right.table].id.clone(),
            column: right.column.clone(),
        };
        let relation = self.find_relation(&a, &b);
        if relation.is_none() {
            self.out.diagnostics.push(Diagnostic {
                kind: DiagnosticKind::JoinWithoutRelation,
                severity: Severity::Warning,
                message: format!(
                    "{}.{} = {}.{} does not follow a known relation",
                    a.table_id, a.column, b.table_id, b.column
                ),
                span: Some(span),
            });
        }
        self.out.joins.push(JoinUse {
            left: a,
            right: b,
            kind,
            relation,
            span,
        });
    }

    fn find_relation(&self, a: &ColumnRef, b: &ColumnRef) -> Option<u32> {
        let matches = |from: &ColumnRef, to: &ColumnRef, r: &crate::schema::Relation| {
            r.from_table == from.table_id
                && r.to_table == to.table_id
                && r.from_columns.iter().zip(&r.to_columns).any(|(f, t)| {
                    f.eq_ignore_ascii_case(&from.column) && t.eq_ignore_ascii_case(&to.column)
                })
        };
        self.schema
            .relations
            .iter()
            .position(|r| matches(a, b, r) || matches(b, a, r))
            .and_then(|i| u32::try_from(i).ok())
    }

    fn text_span(&self, span: Span) -> TextSpan {
        TextSpan {
            start: self
                .lines
                .utf16_offset((span.start.line, span.start.column)),
            end: self.lines.utf16_offset((span.end.line, span.end.column)),
        }
    }

    fn diagnostic(&mut self, kind: DiagnosticKind, message: String, span: TextSpan) {
        let diagnostic = error_at(kind, message, span);
        self.out.diagnostics.push(diagnostic);
    }
}

/// Visits one expression, resolving the column references at its own level and handing nested
/// queries back to the analyzer with this scope as their parent.
struct ExprWalker<'w, 'a> {
    analyzer: &'w mut Analyzer<'a>,
    scope: &'w Scope<'w>,
    role: ColumnRole,
    /// Set where an equality between two tables counts as a join (ON, WHERE).
    join: Option<JoinKind>,
    /// Nesting inside subqueries, which the analyzer handles separately.
    depth: usize,
    /// Inside a lambda, identifiers are its parameters, not columns.
    lambdas: usize,
    aggregates: usize,
}

impl ExprWalker<'_, '_> {
    fn column(&mut self, idents: &[&Ident]) {
        let (Some(first), Some(last)) = (idents.first(), idents.last()) else {
            return;
        };
        let span = self
            .analyzer
            .text_span(Span::new(first.span.start, last.span.end));
        let parts: Vec<String> = idents.iter().map(|i| i.value.to_lowercase()).collect();
        let role = if self.aggregates > 0 {
            ColumnRole::Aggregated
        } else {
            self.role
        };
        match self.analyzer.lookup(&parts, self.scope, span) {
            Lookup::Schema(resolved) => self.analyzer.record(&resolved, role, span),
            Lookup::Elsewhere => {}
            Lookup::Missing(diagnostic) => self.analyzer.out.diagnostics.push(diagnostic),
        }
    }

    fn try_join(&mut self, left: &Expr, right: &Expr) {
        let (Some((l_parts, l_span)), Some((r_parts, r_span))) =
            (column_expr(left), column_expr(right))
        else {
            return;
        };
        let l_text = self.analyzer.text_span(l_span);
        let r_text = self.analyzer.text_span(r_span);
        let (Lookup::Schema(a), Lookup::Schema(b)) = (
            self.analyzer.lookup(&l_parts, self.scope, l_text),
            self.analyzer.lookup(&r_parts, self.scope, r_text),
        ) else {
            return;
        };
        if a.source != b.source
            && let Some(kind) = self.join
        {
            let span = TextSpan {
                start: l_text.start.min(r_text.start),
                end: l_text.end.max(r_text.end),
            };
            self.analyzer.push_join(&a, &b, kind, span);
        }
    }
}

impl Visitor for ExprWalker<'_, '_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if self.depth == 0 {
            self.analyzer.query(query, Some(self.scope));
        }
        self.depth += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<()> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if self.depth > 0 {
            return ControlFlow::Continue(());
        }
        match expr {
            Expr::Lambda(_) => self.lambdas += 1,
            Expr::Function(function) if is_aggregate(function) => self.aggregates += 1,
            Expr::Identifier(ident) if self.lambdas == 0 => self.column(&[ident]),
            Expr::CompoundIdentifier(idents) if self.lambdas == 0 => {
                let refs: Vec<&Ident> = idents.iter().collect();
                self.column(&refs);
            }
            Expr::BinaryOp {
                left,
                op: BinaryOperator::Eq,
                right,
            } if self.join.is_some() && self.lambdas == 0 => self.try_join(left, right),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if self.depth > 0 {
            return ControlFlow::Continue(());
        }
        match expr {
            Expr::Lambda(_) => self.lambdas = self.lambdas.saturating_sub(1),
            Expr::Function(function) if is_aggregate(function) => {
                self.aggregates = self.aggregates.saturating_sub(1);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

fn column_expr(expr: &Expr) -> Option<(Vec<String>, Span)> {
    match expr {
        Expr::Identifier(ident) => Some((vec![ident.value.to_lowercase()], ident.span)),
        Expr::CompoundIdentifier(idents) => {
            let first = idents.first()?;
            let last = idents.last()?;
            Some((
                idents.iter().map(|i| i.value.to_lowercase()).collect(),
                Span::new(first.span.start, last.span.end),
            ))
        }
        Expr::Nested(inner) => column_expr(inner),
        _ => None,
    }
}

fn is_aggregate(function: &Function) -> bool {
    const AGGREGATES: &[&str] = &[
        "count",
        "sum",
        "avg",
        "min",
        "max",
        "total",
        "group_concat",
        "string_agg",
        "array_agg",
        "list",
        "median",
        "mode",
        "stddev",
        "stddev_pop",
        "stddev_samp",
        "variance",
        "var_pop",
        "var_samp",
        "bool_and",
        "bool_or",
        "every",
        "any_value",
        "first",
        "last",
        "arg_max",
        "arg_min",
        "approx_count_distinct",
        "quantile",
        "quantile_cont",
        "quantile_disc",
        "histogram",
    ];
    function
        .name
        .0
        .last()
        .and_then(ObjectNamePart::as_ident)
        .is_some_and(|i| AGGREGATES.contains(&i.value.to_lowercase().as_str()))
}

fn join_parts(operator: &JoinOperator) -> (JoinKind, Option<&JoinConstraint>) {
    match operator {
        JoinOperator::Join(c) | JoinOperator::Inner(c) | JoinOperator::StraightJoin(c) => {
            (JoinKind::Inner, Some(c))
        }
        JoinOperator::Left(c)
        | JoinOperator::LeftOuter(c)
        | JoinOperator::LeftSemi(c)
        | JoinOperator::LeftAnti(c) => (JoinKind::Left, Some(c)),
        JoinOperator::Right(c)
        | JoinOperator::RightOuter(c)
        | JoinOperator::RightSemi(c)
        | JoinOperator::RightAnti(c) => (JoinKind::Right, Some(c)),
        JoinOperator::FullOuter(c) => (JoinKind::Full, Some(c)),
        JoinOperator::CrossJoin(c) => (JoinKind::Cross, Some(c)),
        JoinOperator::Semi(c) | JoinOperator::Anti(c) => (JoinKind::Other, Some(c)),
        JoinOperator::AsOf { constraint, .. } => (JoinKind::Other, Some(constraint)),
        JoinOperator::CrossApply | JoinOperator::OuterApply => (JoinKind::Cross, None),
        JoinOperator::ArrayJoin | JoinOperator::LeftArrayJoin | JoinOperator::InnerArrayJoin => {
            (JoinKind::Other, None)
        }
    }
}

fn name_parts(name: &ObjectName) -> Option<(Vec<String>, Span)> {
    let mut parts = Vec::with_capacity(name.0.len());
    let mut spans = Vec::with_capacity(name.0.len());
    for part in &name.0 {
        let ident = part.as_ident()?;
        parts.push(ident.value.clone());
        spans.push(ident.span);
    }
    let (first, last) = (spans.first()?, spans.last()?);
    Some((parts, Span::new(first.start, last.end)))
}

/// The name a qualifier must match: the alias if any, else the last part of the table name.
fn lower_or(alias: Option<&str>, parts: &[String]) -> String {
    alias
        .or_else(|| parts.last().map(String::as_str))
        .unwrap_or_default()
        .to_lowercase()
}

fn opaque(alias: Option<&str>) -> Source {
    Source {
        name: alias.map(str::to_lowercase),
        kind: SourceKind::Opaque,
    }
}

fn has_unnamed_opaque(scope: &Scope<'_>) -> bool {
    scope
        .sources
        .iter()
        .any(|s| s.name.is_none() && matches!(s.kind, SourceKind::Opaque))
}

/// `AS x(a, b)` renames output columns in order; the rest keep their names.
fn renamed(mut columns: Vec<String>, alias: &TableAlias) -> Vec<String> {
    for (column, new) in columns.iter_mut().zip(&alias.columns) {
        *column = new.name.value.to_lowercase();
    }
    columns
}

fn empty_alias() -> TableAlias {
    TableAlias {
        explicit: false,
        name: Ident::new(""),
        columns: Vec::new(),
        at: None,
    }
}

fn expr_name(expr: &Expr) -> String {
    match expr {
        Expr::Identifier(ident) => ident.value.to_lowercase(),
        Expr::CompoundIdentifier(idents) => idents
            .last()
            .map_or_else(String::new, |i| i.value.to_lowercase()),
        _ => String::new(),
    }
}

/// Identity of a scope while the walk runs; scopes live on the stack and never move meanwhile.
fn addr(scope: &Scope<'_>) -> usize {
    std::ptr::from_ref(scope).addr()
}

fn error_at(kind: DiagnosticKind, message: String, span: TextSpan) -> Diagnostic {
    Diagnostic {
        kind,
        severity: Severity::Error,
        message,
        span: Some(span),
    }
}
