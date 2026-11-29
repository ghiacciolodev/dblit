//! The read-only check every query passes before it runs, whoever wrote it.
//!
//! It works on the parsed tree, never on the text: a regular expression cannot tell a `DELETE`
//! inside a string literal from one inside a CTE. The query that runs is the tree printed back
//! to SQL, so comments and other text the parser skipped never reach the database.
//!
//! This is one layer of four. The engine-level read-only session is the guarantee;
//! the guard gives early, readable errors and blocks what a read-only session still allows, such
//! as reading files through table functions.

use std::ops::ControlFlow;

use serde::Serialize;
use sqlparser::ast::{
    Expr, LimitClause, ObjectName, ObjectNamePart, Query, Select, Statement, TableFactor, Value,
    Visit, Visitor,
};
use sqlparser::parser::Parser;

use crate::dialect::Dialect;

/// What a query may do, from the connection settings.
#[derive(Debug, Clone, Copy)]
pub struct GuardContext {
    pub dialect: Dialect,
    /// Rows returned to the caller. One more is fetched to tell whether the result was cut.
    pub max_rows: u32,
}

/// A query that passed the guard. Its fields are private and the only constructor is
/// [`guard`], so the executor cannot be handed unchecked SQL by mistake.
#[derive(Debug, Clone)]
pub struct GuardedQuery {
    sql: String,
    dialect: Dialect,
    max_rows: u32,
}

impl GuardedQuery {
    /// SQL that skipped the guard, for the tests that check the engines hold on their own.
    #[cfg(test)]
    pub(crate) fn unchecked(sql: &str, dialect: Dialect) -> Self {
        Self {
            sql: sql.to_owned(),
            dialect,
            max_rows: 100,
        }
    }

    #[must_use]
    pub fn sql(&self) -> &str {
        &self.sql
    }

    #[must_use]
    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// Rows to return; the executor reads one more to detect truncation.
    #[must_use]
    pub fn max_rows(&self) -> u32 {
        self.max_rows
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuardError {
    #[error("the query is empty")]
    Empty,
    #[error("the query does not parse: {message}")]
    Syntax { message: String },
    #[error("only one statement can run at a time")]
    MultipleStatements,
    #[error("only queries that read data can run; this is a {statement} statement")]
    NotARead { statement: String },
    #[error("SELECT ... INTO writes a new table and cannot run")]
    SelectInto,
    #[error("row locking (FOR UPDATE, FOR SHARE) needs write access and cannot run")]
    Locking,
    #[error("the function {name} can reach files, the network or the database engine itself")]
    ForbiddenFunction { name: String },
    #[error("reading a file by name in FROM is not allowed; import the file instead")]
    FileInFrom,
    #[error("the query could not be prepared safely for execution")]
    Unrenderable,
    #[error("MySQL comments starting with ! are executed by the server and are not allowed")]
    ExecutableComment,
}

/// Checks `sql` and returns the text to execute.
///
/// # Errors
///
/// Returns why the query was refused.
pub fn guard(sql: &str, ctx: &GuardContext) -> Result<GuardedQuery, GuardError> {
    if sql.trim().trim_matches(';').trim().is_empty() {
        return Err(GuardError::Empty);
    }
    let parser_dialect = ctx.dialect.parser_dialect();
    if ctx.dialect == Dialect::Mysql && has_executable_comment(sql, parser_dialect.as_ref()) {
        return Err(GuardError::ExecutableComment);
    }
    // The query that runs is printed from the parsed tree, so only the parse sees this.
    let sql = crate::dialect::plain_spaces(sql, ctx.dialect);
    let mut statements =
        Parser::parse_sql(parser_dialect.as_ref(), &sql).map_err(|e| GuardError::Syntax {
            message: e.to_string(),
        })?;
    let mut statement = match statements.len() {
        0 => return Err(GuardError::Empty),
        1 => statements.remove(0),
        _ => return Err(GuardError::MultipleStatements),
    };

    match &statement {
        Statement::Query(_) => {}
        Statement::Explain {
            statement: inner, ..
        } if matches!(**inner, Statement::Query(_)) => {}
        other => {
            return Err(GuardError::NotARead {
                statement: statement_kind(other),
            });
        }
    }

    let mut checker = Checker {
        dialect: ctx.dialect,
        statements: 0,
    };
    if let ControlFlow::Break(error) = statement.visit(&mut checker) {
        return Err(error);
    }

    if let Statement::Query(query) = &mut statement {
        cap_limit(query, u64::from(ctx.max_rows) + 1);
    }

    // What runs is what was checked: print the tree back and make sure it parses to the same
    // tree, so a printing quirk can never change the meaning of the query.
    let rendered = statement.to_string();
    let reparsed = Parser::parse_sql(parser_dialect.as_ref(), &rendered)
        .map_err(|_| GuardError::Unrenderable)?;
    if reparsed.len() != 1 || reparsed[0] != statement {
        return Err(GuardError::Unrenderable);
    }

    Ok(GuardedQuery {
        sql: rendered,
        dialect: ctx.dialect,
        max_rows: ctx.max_rows,
    })
}

struct Checker {
    dialect: Dialect,
    statements: usize,
}

impl Visitor for Checker {
    type Break = GuardError;

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<GuardError> {
        self.statements += 1;
        match statement {
            // The root (or the EXPLAIN target) is a query; any other statement nested inside
            // one, such as INSERT in a set operation or DELETE in a CTE, is a write.
            Statement::Query(_) => ControlFlow::Continue(()),
            Statement::Explain { .. } if self.statements == 1 => ControlFlow::Continue(()),
            other => ControlFlow::Break(GuardError::NotARead {
                statement: statement_kind(other),
            }),
        }
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<GuardError> {
        if query.locks.is_empty() {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(GuardError::Locking)
        }
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<GuardError> {
        if select.into.is_some() {
            ControlFlow::Break(GuardError::SelectInto)
        } else {
            ControlFlow::Continue(())
        }
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<GuardError> {
        match factor {
            TableFactor::Table { name, args, .. } => {
                if name_is_string_literal(name) {
                    return ControlFlow::Break(GuardError::FileInFrom);
                }
                if args.is_some() {
                    return self.check_function(name);
                }
                ControlFlow::Continue(())
            }
            TableFactor::Function { name, .. } => self.check_function(name),
            _ => ControlFlow::Continue(()),
        }
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<GuardError> {
        match expr {
            Expr::Function(function) => self.check_function(&function.name),
            _ => ControlFlow::Continue(()),
        }
    }
}

impl Checker {
    fn check_function(&self, name: &ObjectName) -> ControlFlow<GuardError> {
        let Some(last) = name.0.last().and_then(ObjectNamePart::as_ident) else {
            return ControlFlow::Continue(());
        };
        let lower = last.value.to_lowercase();
        if forbidden_functions(self.dialect).contains(&lower.as_str()) {
            ControlFlow::Break(GuardError::ForbiddenFunction { name: lower })
        } else {
            ControlFlow::Continue(())
        }
    }
}

/// Functions that read or write files, load code or run SQL from a string. Incomplete by
/// nature: the engine's read-only mode and disabled external access stay the real barrier.
#[allow(clippy::too_many_lines)] // one list per dialect, read as data
fn forbidden_functions(dialect: Dialect) -> &'static [&'static str] {
    match dialect {
        Dialect::Sqlite => &[
            "load_extension",
            "readfile",
            "writefile",
            "edit",
            "fts3_tokenizer",
        ],
        Dialect::Duckdb => &[
            "read_csv",
            "read_csv_auto",
            "read_parquet",
            "parquet_scan",
            "parquet_metadata",
            "parquet_schema",
            "read_json",
            "read_json_auto",
            "read_json_objects",
            "read_ndjson",
            "read_ndjson_auto",
            "read_ndjson_objects",
            "read_text",
            "read_blob",
            "read_xlsx",
            "glob",
            "sniff_csv",
            "st_read",
            "iceberg_scan",
            "delta_scan",
            "sqlite_scan",
            "sqlite_attach",
            "postgres_scan",
            "postgres_attach",
            "mysql_scan",
            "getenv",
            // Run SQL given as text, which would skip this whole check.
            "query",
            "query_table",
            "json_execute_serialized_sql",
        ],
        Dialect::Postgres => &[
            "pg_read_file",
            "pg_read_binary_file",
            "pg_ls_dir",
            "pg_ls_logdir",
            "pg_ls_waldir",
            "pg_ls_tmpdir",
            "pg_ls_archive_statusdir",
            "pg_stat_file",
            "lo_import",
            "lo_export",
            "lo_from_bytea",
            "lo_put",
            "lo_get",
            "lo_open",
            "loread",
            "lowrite",
            "lo_creat",
            "lo_create",
            "lo_truncate",
            "lo_unlink",
            // adminpack: writes and removes files on the server, read-only session or not.
            "pg_file_write",
            "pg_file_rename",
            "pg_file_unlink",
            "pg_file_sync",
            "pg_file_read",
            "pg_logdir_ls",
            "dblink",
            "dblink_exec",
            "dblink_connect",
            "dblink_send_query",
            "set_config",
            "pg_sleep",
            "pg_sleep_for",
            "pg_sleep_until",
            "pg_terminate_backend",
            "pg_cancel_backend",
            "pg_reload_conf",
            "pg_rotate_logfile",
            "pg_advisory_lock",
            "pg_advisory_xact_lock",
            "pg_try_advisory_lock",
            "pg_try_advisory_xact_lock",
            "pg_logical_emit_message",
            // A message to every session listening: a side effect outside the query.
            "pg_notify",
            "nextval",
            "setval",
            // Run SQL given as text, which would skip this whole check.
            "query_to_xml",
            "query_to_xml_and_xmlschema",
            "query_to_xmlschema",
        ],
        Dialect::Mysql => &[
            "load_file",
            "sleep",
            "benchmark",
            "get_lock",
            "release_lock",
            "release_all_locks",
            "sys_exec",
            "sys_eval",
        ],
    }
}

/// MySQL and MariaDB execute the content of `/*! ... */` and `/*M! ... */` comments. The MySQL
/// tokenizer already expands `/*!` into tokens, so that content is checked like any other code;
/// MariaDB's `/*M!` stays a comment for the parser, and a comment the server runs while the guard
/// skips it would make the checked query differ from the executed one.
fn has_executable_comment(sql: &str, dialect: &dyn sqlparser::dialect::Dialect) -> bool {
    use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};
    match Tokenizer::new(dialect, sql).tokenize() {
        Ok(tokens) => tokens.iter().any(|token| {
            matches!(token, Token::Whitespace(Whitespace::MultiLineComment(text))
                if text.starts_with('!') || text.starts_with("M!"))
        }),
        // Unreadable text is refused by the parser right after; nothing to add here.
        Err(_) => false,
    }
}

/// `FROM 'data.csv'` makes DuckDB read the file; the parser sees a quoted table name.
fn name_is_string_literal(name: &ObjectName) -> bool {
    name.0
        .iter()
        .filter_map(ObjectNamePart::as_ident)
        .any(|ident| ident.quote_style == Some('\''))
}

/// Puts `LIMIT n` on the outer query when it has none or a larger one, so the engine stops
/// early. Limits that are not plain numbers stay as written; the executor still stops reading.
fn cap_limit(query: &mut Query, cap: u64) {
    let cap_expr = || Expr::value(Value::Number(cap.to_string(), false));
    match &mut query.limit_clause {
        None if query.fetch.is_none() => {
            query.limit_clause = Some(LimitClause::LimitOffset {
                limit: Some(cap_expr()),
                offset: None,
                limit_by: Vec::new(),
            });
        }
        Some(
            LimitClause::LimitOffset {
                limit: Some(limit), ..
            }
            | LimitClause::OffsetCommaLimit { limit, .. },
        ) => {
            if literal_number(limit).is_some_and(|n| n > cap) {
                *limit = cap_expr();
            }
        }
        Some(LimitClause::LimitOffset { limit, .. }) if limit.is_none() => {
            *limit = Some(cap_expr());
        }
        _ => {}
    }
}

fn literal_number(expr: &Expr) -> Option<u64> {
    match expr {
        Expr::Value(v) => match &v.value {
            Value::Number(n, _) => n.parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

fn statement_kind(statement: &Statement) -> String {
    // The first word of the statement is enough to say what it is, without echoing values.
    statement
        .to_string()
        .split_whitespace()
        .next()
        .unwrap_or("unknown")
        .to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(dialect: Dialect) -> GuardContext {
        GuardContext {
            dialect,
            max_rows: 1000,
        }
    }

    fn sqlite(sql: &str) -> Result<GuardedQuery, GuardError> {
        guard(sql, &ctx(Dialect::Sqlite))
    }

    fn duckdb(sql: &str) -> Result<GuardedQuery, GuardError> {
        guard(sql, &ctx(Dialect::Duckdb))
    }

    #[test]
    fn plain_reads_pass_and_get_a_limit() {
        let q = sqlite("SELECT * FROM t WHERE a = 1").unwrap();
        assert_eq!(q.sql(), "SELECT * FROM t WHERE a = 1 LIMIT 1001");
    }

    #[test]
    fn smaller_limits_are_kept_and_larger_ones_capped() {
        assert!(
            sqlite("SELECT 1 LIMIT 5")
                .unwrap()
                .sql()
                .ends_with("LIMIT 5")
        );
        assert!(
            sqlite("SELECT 1 LIMIT 50000")
                .unwrap()
                .sql()
                .ends_with("LIMIT 1001")
        );
        assert!(
            sqlite("SELECT 1 LIMIT 50000 OFFSET 10")
                .unwrap()
                .sql()
                .contains("LIMIT 1001 OFFSET 10")
        );
    }

    #[test]
    fn ctes_unions_subqueries_and_explain_pass() {
        for sql in [
            "WITH x AS (SELECT 1 AS a) SELECT a FROM x",
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) SELECT i FROM n",
            "SELECT a FROM t UNION SELECT b FROM u",
            "SELECT * FROM (SELECT a FROM t) AS s WHERE a IN (SELECT a FROM u)",
            "EXPLAIN QUERY PLAN SELECT * FROM t",
            "select * from t;",
        ] {
            assert!(sqlite(sql).is_ok(), "{sql}");
        }
        assert!(duckdb("EXPLAIN SELECT * FROM t").is_ok());
    }

    #[test]
    fn writes_and_ddl_are_refused() {
        for sql in [
            "DELETE FROM t",
            "UPDATE t SET a = 1",
            "INSERT INTO t VALUES (1)",
            "INSERT INTO t SELECT * FROM u",
            "DROP TABLE t",
            "CREATE TABLE x (a INT)",
            "CREATE TABLE x AS SELECT 1",
            "ALTER TABLE t ADD COLUMN b INT",
            "ATTACH DATABASE 'other.db' AS o",
            "PRAGMA writable_schema = 1",
            "VACUUM",
            "BEGIN",
            "REPLACE INTO t VALUES (1)",
            "EXPLAIN DELETE FROM t",
            "EXPLAIN ANALYZE DELETE FROM t",
        ] {
            assert!(
                matches!(
                    sqlite(sql),
                    Err(GuardError::NotARead { .. } | GuardError::Syntax { .. })
                ),
                "{sql} was accepted"
            );
        }
    }

    #[test]
    fn hidden_writes_are_refused() {
        // Postgres accepts DML in CTEs; if the parser ever does too, the visitor must catch it.
        for sql in [
            "WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x",
            "SELECT 1; DELETE FROM t",
            "SELECT 1;DROP TABLE t",
            "SELECT * INTO backup FROM t",
            "SELECT * FROM t FOR UPDATE",
        ] {
            assert!(sqlite(sql).is_err(), "{sql} was accepted");
            assert!(
                duckdb(sql).is_err(),
                "{sql} was accepted by the DuckDB guard"
            );
        }
    }

    #[test]
    fn case_and_comments_do_not_hide_anything() {
        for sql in [
            "dElEtE FROM t",
            "/* SELECT */ DELETE FROM t",
            "-- harmless\nDROP TABLE t",
            "SELECT 1 /* ; DELETE FROM t */",
        ] {
            let result = sqlite(sql);
            if let Ok(query) = &result {
                // Only the last one passes, and its comment is gone from what runs.
                assert!(!query.sql().to_lowercase().contains("delete"), "{sql}");
            }
        }
        assert!(sqlite("SELECT 1 /* ; DELETE FROM t */").is_ok());
    }

    #[test]
    fn dangerous_functions_are_refused() {
        for sql in [
            "SELECT load_extension('evil')",
            "SELECT readfile('/etc/passwd')",
            "SELECT * FROM t WHERE x = writefile('a', 'b')",
            "SELECT upper(readfile('a'))",
        ] {
            assert!(
                matches!(sqlite(sql), Err(GuardError::ForbiddenFunction { .. })),
                "{sql}"
            );
        }
        for sql in [
            "SELECT * FROM read_csv('/etc/passwd')",
            "SELECT * FROM main.read_parquet('x.parquet')",
            "SELECT * FROM glob('*')",
            "SELECT getenv('HOME')",
            "SELECT * FROM query('DELETE FROM t')",
            "SELECT * FROM (SELECT * FROM read_json_auto('x'))",
        ] {
            assert!(
                matches!(duckdb(sql), Err(GuardError::ForbiddenFunction { .. })),
                "{sql}"
            );
        }
    }

    #[test]
    fn mysql_executable_comments_are_refused() {
        let mysql = |sql: &str| {
            guard(
                sql,
                &GuardContext {
                    dialect: Dialect::Mysql,
                    max_rows: 10,
                },
            )
        };
        for sql in [
            "SELECT 1 /*! ; DELETE FROM t */",
            "SELECT /*!50000 SLEEP(10), */ 1",
            "SELECT 1 /*M! , 2 */",
        ] {
            assert!(mysql(sql).is_err(), "{sql}");
        }
        assert_eq!(
            mysql("SELECT 1 /*M! , 2 */").unwrap_err(),
            GuardError::ExecutableComment
        );
        assert!(mysql("SELECT 1 /* plain comment */").is_ok());
    }

    #[test]
    fn server_functions_are_refused() {
        let pg = |sql: &str| {
            guard(
                sql,
                &GuardContext {
                    dialect: Dialect::Postgres,
                    max_rows: 10,
                },
            )
        };
        for sql in [
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT pg_sleep(100)",
            "SELECT * FROM dblink('host=x', 'DELETE FROM t') AS r(a int)",
            "SELECT query_to_xml('DELETE FROM t', true, true, '')",
            "SELECT nextval('seq')",
            "SELECT set_config('default_transaction_read_only', 'off', false)",
        ] {
            assert!(
                matches!(pg(sql), Err(GuardError::ForbiddenFunction { .. })),
                "{sql}"
            );
        }
        for sql in [
            "SET default_transaction_read_only = off",
            "LOCK TABLE t",
            "COPY t TO '/tmp/x'",
        ] {
            assert!(pg(sql).is_err(), "{sql}");
        }
        assert!(pg("SELECT * FROM t FOR SHARE").is_err());
    }

    #[test]
    fn files_named_in_from_are_refused() {
        assert_eq!(
            duckdb("SELECT * FROM 'secret.csv'").unwrap_err(),
            GuardError::FileInFrom
        );
    }

    #[test]
    fn empty_and_broken_input() {
        assert_eq!(sqlite("  ;; ").unwrap_err(), GuardError::Empty);
        assert!(matches!(sqlite("SELEC 1"), Err(GuardError::Syntax { .. })));
    }

    proptest::proptest! {
        /// Random token soup: the guard must never panic, and whatever it accepts must still be
        /// a single read statement after rendering.
        #[test]
        fn accepted_input_is_always_a_single_read(
            words in proptest::collection::vec(
                proptest::sample::select(vec![
                    "SELECT", "FROM", "WHERE", "WITH", "AS", "(", ")", ",", ";", "*", "t", "u",
                    "a", "1", "'x'", "DELETE", "INSERT", "INTO", "UPDATE", "SET", "=", "UNION",
                    "VALUES", "DROP", "TABLE", "EXPLAIN", "LIMIT", "--", "/*", "*/", "RETURNING",
                    "JOIN", "ON", "readfile", "FOR", "CREATE",
                ]),
                0..24,
            )
        ) {
            let sql = words.join(" ");
            for dialect in [Dialect::Sqlite, Dialect::Duckdb] {
                if let Ok(query) = guard(&sql, &ctx(dialect)) {
                    let parsed = Parser::parse_sql(dialect.parser_dialect().as_ref(), query.sql())
                        .expect("accepted SQL parses");
                    proptest::prop_assert_eq!(parsed.len(), 1);
                    let is_read = match &parsed[0] {
                        Statement::Query(_) => true,
                        Statement::Explain { statement, .. } => matches!(**statement, Statement::Query(_)),
                        _ => false,
                    };
                    proptest::prop_assert!(is_read, "accepted {sql:?} as {}", query.sql());
                }
            }
        }
    }

    #[test]
    fn errors_do_not_echo_values() {
        let error = sqlite("UPDATE t SET password = 'hunter2'").unwrap_err();
        assert!(!error.to_string().contains("hunter2"));
    }
}
