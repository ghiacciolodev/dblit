use std::fmt::Write as _;

use super::*;
use crate::dialect::Dialect;
use crate::schema::{Column, Relation, RelationSource, Table, TableKind};

fn table(namespace: Option<&str>, name: &str, columns: &[&str]) -> Table {
    Table {
        id: crate::schema::table_id(namespace, name),
        namespace: namespace.map(str::to_owned),
        name: name.to_owned(),
        kind: TableKind::Table,
        columns: columns
            .iter()
            .map(|c| Column {
                name: (*c).to_owned(),
                data_type: "INTEGER".into(),
                nullable: true,
            })
            .collect(),
        primary_key: vec!["id".into()],
        indexes: Vec::new(),
        estimated_rows: None,
        definition: None,
    }
}

fn shop(dialect: Dialect) -> Schema {
    let ns = dialect.default_namespace();
    let id = |t: &str| crate::schema::table_id(ns, t);
    Schema {
        dialect,
        tables: vec![
            table(ns, "customers", &["id", "name", "city"]),
            table(ns, "orders", &["id", "customer_id", "status", "total"]),
            table(ns, "products", &["id", "name", "price"]),
        ],
        relations: vec![Relation {
            from_table: id("orders"),
            from_columns: vec!["customer_id".into()],
            to_table: id("customers"),
            to_columns: vec!["id".into()],
            source: RelationSource::Declared,
            confidence: None,
        }],
    }
}

fn sqlite(sql: &str) -> QueryFootprint {
    analyze(sql, &shop(Dialect::Sqlite))
}

fn table_ids(footprint: &QueryFootprint) -> Vec<Option<&str>> {
    footprint
        .tables
        .iter()
        .map(|t| t.table_id.as_deref())
        .collect()
}

fn columns(footprint: &QueryFootprint) -> Vec<(String, ColumnRole)> {
    footprint
        .columns
        .iter()
        .map(|c| (format!("{}.{}", c.table_id, c.column), c.role))
        .collect()
}

fn kinds(footprint: &QueryFootprint) -> Vec<DiagnosticKind> {
    footprint.diagnostics.iter().map(|d| d.kind).collect()
}

fn text(sql: &str, span: TextSpan) -> String {
    let units: Vec<u16> = sql.encode_utf16().collect();
    String::from_utf16(&units[span.start as usize..span.end as usize]).unwrap()
}

#[test]
fn aliases_resolve_columns_to_their_tables() {
    let sql = "SELECT c.name, o.total FROM customers c JOIN orders AS o ON o.customer_id = c.id \
               WHERE o.status = 4 ORDER BY o.total";
    let f = sqlite(sql);
    assert!(f.complete);
    assert_eq!(kinds(&f), Vec::new());
    assert_eq!(table_ids(&f), [Some("customers"), Some("orders")]);
    assert_eq!(f.tables[1].alias.as_deref(), Some("o"));
    assert_eq!(
        columns(&f),
        [
            ("customers.name".into(), ColumnRole::Selected),
            ("orders.total".into(), ColumnRole::Selected),
            ("orders.customer_id".into(), ColumnRole::Joined),
            ("customers.id".into(), ColumnRole::Joined),
            ("orders.status".into(), ColumnRole::Filtered),
            ("orders.total".into(), ColumnRole::Ordered),
        ]
    );
    assert_eq!(text(sql, f.columns[0].span), "c.name");
}

#[test]
fn joins_are_matched_with_relations() {
    let f = sqlite("SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id");
    assert_eq!(f.joins.len(), 1);
    let join = &f.joins[0];
    assert_eq!(join.kind, JoinKind::Inner);
    assert_eq!(join.relation, Some(0));
    assert_eq!(kinds(&f), Vec::new());
}

#[test]
fn a_join_without_a_relation_is_a_warning() {
    let sql = "SELECT * FROM orders o LEFT JOIN products p ON p.id = o.status";
    let f = sqlite(sql);
    assert_eq!(f.joins[0].kind, JoinKind::Left);
    assert_eq!(f.joins[0].relation, None);
    assert_eq!(kinds(&f), [DiagnosticKind::JoinWithoutRelation]);
    assert_eq!(f.diagnostics[0].severity, Severity::Warning);
    assert_eq!(text(sql, f.diagnostics[0].span.unwrap()), "p.id = o.status");
}

#[test]
fn implicit_joins_in_where_count() {
    let f = sqlite("SELECT * FROM orders, customers WHERE orders.customer_id = customers.id");
    assert_eq!(f.joins[0].kind, JoinKind::Implicit);
    assert_eq!(f.joins[0].relation, Some(0));
}

#[test]
fn using_joins_both_sides() {
    let mut schema = shop(Dialect::Sqlite);
    schema.tables[0].columns.push(Column {
        name: "customer_id".into(),
        data_type: "INTEGER".into(),
        nullable: false,
    });
    let f = analyze(
        "SELECT * FROM orders JOIN customers USING (customer_id)",
        &schema,
    );
    assert_eq!(f.joins.len(), 1);
    let joined: Vec<_> = f
        .columns
        .iter()
        .filter(|c| c.role == ColumnRole::Joined)
        .collect();
    assert_eq!(joined.len(), 2);
}

#[test]
fn star_expands_to_every_column() {
    let f = sqlite("SELECT * FROM customers");
    assert_eq!(f.columns.len(), 3);
    assert!(f.columns.iter().all(|c| c.role == ColumnRole::Selected));
    let f = sqlite("SELECT o.* FROM orders o JOIN customers c ON c.id = o.customer_id");
    let selected = f
        .columns
        .iter()
        .filter(|c| c.role == ColumnRole::Selected)
        .count();
    assert_eq!(selected, 4);
}

#[test]
fn unknown_and_ambiguous_columns_are_errors() {
    let sql = "SELECT nme, id FROM customers JOIN orders ON orders.customer_id = customers.id";
    let f = sqlite(sql);
    assert_eq!(
        kinds(&f),
        [
            DiagnosticKind::UnknownColumn,
            DiagnosticKind::AmbiguousColumn
        ]
    );
    assert_eq!(text(sql, f.diagnostics[0].span.unwrap()), "nme");
}

#[test]
fn qualified_unknown_column_and_alias() {
    let f = sqlite("SELECT c.nope, x.id FROM customers c");
    assert_eq!(
        kinds(&f),
        [DiagnosticKind::UnknownColumn, DiagnosticKind::UnknownAlias]
    );
}

#[test]
fn ctes_and_derived_tables_expose_their_columns() {
    let f = sqlite(
        "WITH big AS (SELECT customer_id, total AS amount FROM orders WHERE total > 100) \
         SELECT b.amount, s.n FROM big b JOIN (SELECT id, name AS n FROM customers) s \
         ON s.id = b.customer_id",
    );
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
    let kinds_used: Vec<_> = f.tables.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds_used,
        [TableUseKind::Table, TableUseKind::Cte, TableUseKind::Table]
    );
    let f = sqlite("WITH big AS (SELECT total FROM orders) SELECT missing FROM big");
    assert_eq!(kinds(&f), [DiagnosticKind::UnknownColumn]);
}

#[test]
fn correlated_subqueries_see_the_outer_query() {
    let f = sqlite(
        "SELECT name FROM customers c WHERE EXISTS \
         (SELECT 1 FROM orders o WHERE o.customer_id = c.id AND status = 4)",
    );
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
    assert!(
        columns(&f).contains(&("orders.status".into(), ColumnRole::Filtered)),
        "unqualified status belongs to the inner orders"
    );
    assert_eq!(
        f.joins.len(),
        1,
        "the correlation is a join between the two"
    );
}

#[test]
fn aggregates_and_grouping() {
    let f = sqlite(
        "SELECT customer_id, sum(total) AS spent FROM orders GROUP BY customer_id \
         HAVING spent > 10 ORDER BY spent DESC",
    );
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
    assert_eq!(
        columns(&f),
        [
            ("orders.customer_id".into(), ColumnRole::Selected),
            ("orders.total".into(), ColumnRole::Aggregated),
            ("orders.customer_id".into(), ColumnRole::Grouped),
        ]
    );
}

#[test]
fn recursive_ctes_do_not_report_themselves() {
    let f = sqlite(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) SELECT i FROM n",
    );
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
}

#[test]
fn unknown_tables_do_not_cascade() {
    let f = sqlite("SELECT x.a, b FROM invoices x");
    assert_eq!(kinds(&f), [DiagnosticKind::UnknownTable]);
}

#[test]
fn sqlite_rowid_is_known() {
    assert_eq!(kinds(&sqlite("SELECT rowid FROM customers")), Vec::new());
}

#[test]
fn duckdb_names_and_lambdas() {
    let schema = shop(Dialect::Duckdb);
    let f = analyze(
        "SELECT list_transform([1, 2], x -> x + 1), main.orders.total FROM main.orders",
        &schema,
    );
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
    assert_eq!(table_ids(&f), [Some("main.orders")]);
    assert_eq!(
        columns(&f),
        [("main.orders.total".into(), ColumnRole::Selected)]
    );
}

#[test]
fn postgres_schemas_and_mysql_names() {
    let pg = shop(Dialect::Postgres);
    let f = analyze(
        "SELECT o.total FROM public.orders o JOIN customers c ON c.id = o.customer_id",
        &pg,
    );
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
    assert_eq!(
        table_ids(&f),
        [Some("public.orders"), Some("public.customers")]
    );
    assert_eq!(f.joins[0].relation, Some(0));

    let mysql = shop(Dialect::Mysql);
    let f = analyze("SELECT `name` FROM `customers` WHERE id = 1", &mysql);
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
    assert_eq!(columns(&f)[0].0, "customers.name");
}

#[test]
fn table_functions_are_opaque() {
    let schema = shop(Dialect::Duckdb);
    let f = analyze("SELECT range FROM range(10)", &schema);
    assert_eq!(kinds(&f), Vec::new(), "{:?}", f.diagnostics);
}

#[test]
fn spans_count_utf16_units_across_lines() {
    let sql = "SELECT '😀 è' AS x\nFROM\n  orders";
    let f = sqlite(sql);
    assert_eq!(text(sql, f.tables[0].span), "orders");
}

#[test]
fn incomplete_query_falls_back_to_the_token_scan() {
    let sql = "SELECT * FROM orders o JOIN customers c ON";
    let f = sqlite(sql);
    assert!(!f.complete);
    assert_eq!(table_ids(&f), [Some("orders"), Some("customers")]);
    assert_eq!(f.diagnostics[0].kind, DiagnosticKind::Syntax);
    assert_eq!(text(sql, f.tables[1].span), "customers");
}

#[test]
fn empty_query_has_an_empty_footprint() {
    let f = sqlite("  \n");
    assert!(f.complete && f.tables.is_empty());
}

#[test]
fn format_pretty_prints() {
    let pretty = format("select a,b from t where a=1", Dialect::Sqlite).unwrap();
    assert!(pretty.contains('\n'), "{pretty}");
    assert!(format("select from where", Dialect::Sqlite).is_err());
}

proptest::proptest! {
    /// Whatever is typed, half-typed or pasted: no panic, and every span stays inside the text.
    #[test]
    fn never_panics_and_spans_stay_in_bounds(
        words in proptest::collection::vec(
            proptest::sample::select(vec![
                "SELECT", "FROM", "WHERE", "JOIN", "ON", "USING", "WITH", "AS", "(", ")", ",",
                ".", "*", "=", "customers", "orders", "c", "o", "id", "name", "customer_id",
                "'è😀'", "\n", "GROUP", "BY", "ORDER", "sum(", "EXISTS", "UNION", "x", "->",
                "LATERAL", "\"q\"", "1", ";",
            ]),
            0..30,
        )
    ) {
        let sql = words.join(" ");
        let len = u32::try_from(sql.encode_utf16().count()).unwrap();
        for dialect in [Dialect::Sqlite, Dialect::Duckdb] {
            let f = analyze(&sql, &shop(dialect));
            let spans = f.tables.iter().map(|t| t.span)
                .chain(f.columns.iter().map(|c| c.span))
                .chain(f.joins.iter().map(|j| j.span))
                .chain(f.diagnostics.iter().filter_map(|d| d.span));
            for span in spans {
                proptest::prop_assert!(span.start <= span.end && span.end <= len, "{span:?} in {sql:?}");
            }
        }
    }
}

#[test]
fn a_large_query_stays_fast() {
    // 300 tables and a long query: the analysis runs on every keystroke.
    let mut schema = shop(Dialect::Sqlite);
    for i in 0..300 {
        schema
            .tables
            .push(table(None, &format!("t{i}"), &["id", "a", "b", "c", "d"]));
    }
    let mut sql = String::from("SELECT t0.a");
    for i in 1..100 {
        let _ = write!(sql, ", t{i}.b");
    }
    sql.push_str(" FROM t0");
    for i in 1..100 {
        let _ = write!(sql, "\n JOIN t{i} ON t{i}.id = t{}.a", i - 1);
    }
    sql.push_str("\nWHERE t0.c > 1 ORDER BY t5.d");
    let started = std::time::Instant::now();
    let f = analyze(&sql, &schema);
    let elapsed = started.elapsed();
    assert_eq!(f.tables.len(), 100);
    // Generous for debug builds on slow CI machines; release is far below the 20 ms target.
    assert!(elapsed.as_millis() < 250, "{elapsed:?}");
}

#[test]
fn a_join_on_half_of_a_composite_key_is_flagged() {
    let schema = Schema {
        dialect: Dialect::Sqlite,
        tables: vec![
            table(None, "lines", &["order_id", "line", "qty"]),
            table(None, "returns", &["id", "order_id", "line"]),
        ],
        relations: vec![Relation {
            from_table: "returns".into(),
            from_columns: vec!["order_id".into(), "line".into()],
            to_table: "lines".into(),
            to_columns: vec!["order_id".into(), "line".into()],
            source: RelationSource::Declared,
            confidence: None,
        }],
    };
    let half = analyze(
        "SELECT r.id FROM returns r JOIN lines l ON r.order_id = l.order_id",
        &schema,
    );
    assert_eq!(kinds(&half), [DiagnosticKind::PartialKey]);
    assert!(
        half.diagnostics[0].message.contains("line is missing"),
        "{:?}",
        half.diagnostics
    );

    let full = analyze(
        "SELECT r.id FROM returns r JOIN lines l ON r.order_id = l.order_id AND l.line = r.line",
        &schema,
    );
    assert_eq!(kinds(&full), Vec::<DiagnosticKind>::new());
}
