//! The evaluation set: questions with a known correct query, and the rule that decides whether
//! the assistant's answer is right.
//!
//! Correct means the same result, not the same SQL: two queries can be written in many ways. The
//! comparison is on values, not column names. Extra columns in the answer are allowed (a name
//! next to the id that was asked for), missing ones are not. Row order counts only when the
//! question asks for one, and numbers are compared to two decimals, so `AVG` computed in a
//! different way still matches.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::exec::{Cell, QueryResult};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    question: Vec<Case>,
}

/// One question of the set.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub question: String,
    pub gold_sql: String,
    pub difficulty: Difficulty,
    #[serde(default)]
    pub tags: Vec<String>,
    /// The question asks for an order ("the five largest"), so rows must come in that order.
    #[serde(default)]
    pub order_matters: bool,
    /// For a follow-up ("and in 2024?"): the question asked just before and the query that
    /// answered it, as the assistant would have them from the previous turn.
    #[serde(default)]
    pub previous_question: Option<String>,
    #[serde(default)]
    pub previous_sql: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Easy,
    Medium,
    Hard,
}

#[derive(Debug, thiserror::Error)]
pub enum DatasetError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("{path} is not a valid question set: {message}")]
    Invalid { path: String, message: String },
}

/// Reads a question set from a TOML file with one `[[question]]` table per case.
///
/// # Errors
///
/// Fails when the file cannot be read, does not parse, or repeats an id.
pub fn load(path: &Path) -> Result<Vec<Case>, DatasetError> {
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|source| DatasetError::Read {
        path: shown.clone(),
        source,
    })?;
    parse(&text).map_err(|message| DatasetError::Invalid {
        path: shown,
        message,
    })
}

fn parse(text: &str) -> Result<Vec<Case>, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut seen = std::collections::HashSet::new();
    for case in &file.question {
        if !seen.insert(case.id.as_str()) {
            return Err(format!("the id {} appears twice", case.id));
        }
    }
    Ok(file.question)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NotesFile {
    #[serde(default)]
    note: Vec<NoteEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteEntry {
    table: String,
    #[serde(default)]
    column: Option<String>,
    text: String,
}

/// Reads notes on tables and columns from a TOML file with one `[[note]]` table each, the same
/// notes a user writes in the app, so the evaluation runs with the knowledge the app would have.
///
/// # Errors
///
/// Fails when the file cannot be read or does not parse.
pub fn load_notes(path: &Path) -> Result<Vec<crate::store::Note>, DatasetError> {
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|source| DatasetError::Read {
        path: shown.clone(),
        source,
    })?;
    let file: NotesFile = toml::from_str(&text).map_err(|e| DatasetError::Invalid {
        path: shown,
        message: e.to_string(),
    })?;
    Ok(file
        .note
        .into_iter()
        .map(|n| crate::store::Note {
            table_id: n.table,
            column: n.column,
            text: n.text,
        })
        .collect())
}

/// A value as compared: numbers rounded to two decimals, whether they arrived as numbers or as
/// decimal text, so `12.5`, `12.50` and `"12.50"` are the same answer.
fn key(cell: &Cell) -> String {
    let number = match cell {
        Cell::Null => return "null".into(),
        Cell::Bool(b) => return if *b { "1" } else { "0" }.into(),
        Cell::Number(n) => Some(*n),
        Cell::Text(t) => t.trim().parse::<f64>().ok(),
    };
    match number {
        // Negative zero after rounding would otherwise differ from zero.
        Some(n) => format!("{:.2}", (n * 100.0).round() / 100.0 + 0.0),
        None => match cell {
            Cell::Text(t) => t.trim().to_owned(),
            _ => String::new(),
        },
    }
}

/// The rows of a result as one comparable text, in any order: two queries that return the same
/// rows get the same fingerprint, whatever their row order or number formatting.
#[must_use]
pub fn fingerprint(result: &QueryResult) -> String {
    let mut rows: Vec<String> = result
        .rows
        .iter()
        .map(|row| row.iter().map(key).collect::<Vec<_>>().join("\u{1f}"))
        .collect();
    rows.sort_unstable();
    rows.join("\u{1e}")
}

fn column(result: &QueryResult, index: usize) -> Vec<String> {
    result
        .rows
        .iter()
        .map(|row| row.get(index).map_or_default(key))
        .collect()
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort_unstable();
    values
}

/// Whether `got` answers the question as well as `gold` does.
#[must_use]
pub fn same_result(gold: &QueryResult, got: &QueryResult, order_matters: bool) -> bool {
    if gold.rows.len() != got.rows.len() || got.columns.len() < gold.columns.len() {
        return false;
    }
    let gold_columns: Vec<Vec<String>> = (0..gold.columns.len()).map(|i| column(gold, i)).collect();
    let got_columns: Vec<Vec<String>> = (0..got.columns.len()).map(|i| column(got, i)).collect();
    // Each gold column can only be one of the answer's columns holding the same values.
    let candidates: Vec<Vec<usize>> = gold_columns
        .iter()
        .map(|wanted| {
            let wanted = sorted(wanted.clone());
            (0..got_columns.len())
                .filter(|&j| sorted(got_columns[j].clone()) == wanted)
                .collect()
        })
        .collect();
    let mut mapping = Vec::with_capacity(gold_columns.len());
    assign(&candidates, &mut mapping, &|mapping| {
        rows_match(&gold_columns, &got_columns, mapping, order_matters)
    })
}

/// Tries every way of pairing gold columns with distinct answer columns until `accept` agrees.
/// Candidate lists are short in practice: only columns with identical values qualify.
fn assign(
    candidates: &[Vec<usize>],
    mapping: &mut Vec<usize>,
    accept: &dyn Fn(&[usize]) -> bool,
) -> bool {
    let Some(options) = candidates.get(mapping.len()) else {
        return accept(mapping);
    };
    for &option in options {
        if mapping.contains(&option) {
            continue;
        }
        mapping.push(option);
        if assign(candidates, mapping, accept) {
            return true;
        }
        mapping.pop();
    }
    false
}

/// Compares whole rows, so values that match column by column but belong to different rows do
/// not count as the same answer.
fn rows_match(
    gold: &[Vec<String>],
    got: &[Vec<String>],
    mapping: &[usize],
    order_matters: bool,
) -> bool {
    let rows = gold.first().map_or(0, Vec::len);
    let gold_row = |r: usize| gold.iter().map(|c| c[r].clone()).collect::<Vec<_>>();
    let got_row = |r: usize| {
        mapping
            .iter()
            .map(|&j| got[j][r].clone())
            .collect::<Vec<_>>()
    };
    if order_matters {
        return (0..rows).all(|r| gold_row(r) == got_row(r));
    }
    let mut counts: HashMap<Vec<String>, i64> = HashMap::new();
    for r in 0..rows {
        *counts.entry(gold_row(r)).or_default() += 1;
        *counts.entry(got_row(r)).or_default() -= 1;
    }
    counts.values().all(|&n| n == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CellKind, ResultColumn};

    fn result(names: &[&str], rows: Vec<Vec<Cell>>) -> QueryResult {
        QueryResult {
            columns: names
                .iter()
                .map(|n| ResultColumn {
                    name: (*n).to_owned(),
                    kind: CellKind::Text,
                })
                .collect(),
            rows,
            truncated: false,
            elapsed_ms: 0,
        }
    }

    fn t(s: &str) -> Cell {
        Cell::Text(s.into())
    }

    #[test]
    fn names_and_column_order_do_not_matter() {
        let gold = result(
            &["canale", "n"],
            vec![
                vec![t("web"), Cell::Number(3.0)],
                vec![t("app"), Cell::Number(2.0)],
            ],
        );
        let got = result(
            &["count", "channel"],
            vec![
                vec![Cell::Number(2.0), t("app")],
                vec![Cell::Number(3.0), t("web")],
            ],
        );
        assert!(same_result(&gold, &got, false));
    }

    #[test]
    fn extra_columns_are_fine_missing_ones_are_not() {
        let gold = result(&["nome"], vec![vec![t("Ada")], vec![t("Bruno")]]);
        let got = result(
            &["id", "nome"],
            vec![
                vec![Cell::Number(1.0), t("Ada")],
                vec![Cell::Number(2.0), t("Bruno")],
            ],
        );
        assert!(same_result(&gold, &got, false));
        assert!(!same_result(&got, &gold, false));
    }

    #[test]
    fn values_must_stay_in_their_rows() {
        let gold = result(
            &["a", "b"],
            vec![vec![t("x"), t("1")], vec![t("y"), t("2")]],
        );
        let swapped = result(
            &["a", "b"],
            vec![vec![t("x"), t("2")], vec![t("y"), t("1")]],
        );
        assert!(!same_result(&gold, &swapped, false));
    }

    #[test]
    fn order_counts_only_when_asked() {
        let gold = result(
            &["n"],
            vec![vec![Cell::Number(1.0)], vec![Cell::Number(2.0)]],
        );
        let reversed = result(
            &["n"],
            vec![vec![Cell::Number(2.0)], vec![Cell::Number(1.0)]],
        );
        assert!(same_result(&gold, &reversed, false));
        assert!(!same_result(&gold, &reversed, true));
    }

    #[test]
    fn numbers_match_to_two_decimals_whatever_their_form() {
        let gold = result(&["avg"], vec![vec![Cell::Number(12.504_999)]]);
        let got = result(&["avg"], vec![vec![t("12.50")]]);
        assert!(same_result(&gold, &got, false));
        let off = result(&["avg"], vec![vec![Cell::Number(12.52)]]);
        assert!(!same_result(&gold, &off, false));
    }

    #[test]
    fn a_different_row_count_is_wrong() {
        let gold = result(&["n"], vec![vec![Cell::Number(1.0)]]);
        let got = result(
            &["n"],
            vec![vec![Cell::Number(1.0)], vec![Cell::Number(1.0)]],
        );
        assert!(!same_result(&gold, &got, false));
    }

    /// Every gold query of `set` must run on `shop`, pass the guard, name only real tables and
    /// columns, and return rows: a broken gold query would score the model unfairly.
    async fn assert_gold_runs(
        shop: &dblit_test_support::Shop,
        set: &str,
        notes: Option<&str>,
        at_least: usize,
    ) {
        use crate::connect::Database;
        use crate::guard::{GuardContext, guard};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.sqlite");
        dblit_test_support::write_sqlite(shop, &path).await.unwrap();
        let db = Database::open_file(&path).await.unwrap();
        let mut schema = crate::schema::introspect(&db).await.unwrap();
        crate::schema::infer_relations(&mut schema);

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals");
        let cases = load(&root.join(set)).unwrap();
        // Notes must name real tables and columns, or they would silently never reach the model.
        if let Some(notes) = notes {
            for note in load_notes(&root.join(notes)).unwrap() {
                let table = schema
                    .table(&note.table_id)
                    .unwrap_or_else(|| panic!("note on unknown table {}", note.table_id));
                if let Some(column) = &note.column {
                    assert!(
                        table.columns.iter().any(|c| &c.name == column),
                        "note on unknown column {}.{column}",
                        note.table_id
                    );
                }
            }
        }
        assert!(cases.len() >= at_least, "only {} questions", cases.len());
        // A follow-up's previous query is shown to the model as an answer: it must be right too.
        let queries = cases.iter().flat_map(|case| {
            std::iter::once(&case.gold_sql)
                .chain(case.previous_sql.as_ref())
                .map(move |sql| (case, sql))
        });
        for (case, sql) in queries {
            assert_eq!(
                case.previous_question.is_some(),
                case.previous_sql.is_some(),
                "{}: a previous question needs its query and the other way round",
                case.id
            );
            let footprint = crate::analyze::analyze(sql, &schema);
            let errors: Vec<_> = footprint
                .diagnostics
                .iter()
                .filter(|d| d.severity == crate::analyze::Severity::Error)
                .collect();
            assert!(errors.is_empty(), "{}: {errors:?}", case.id);
            let guarded = guard(
                sql,
                &GuardContext {
                    dialect: schema.dialect,
                    max_rows: 10_000,
                },
            )
            .unwrap_or_else(|e| panic!("{}: {e}", case.id));
            let result = crate::exec::run(
                &db,
                &guarded,
                std::time::Duration::from_secs(10),
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", case.id));
            assert!(!result.rows.is_empty(), "{} returns no rows", case.id);
            assert!(same_result(&result, &result, case.order_matters));
        }
    }

    #[tokio::test]
    async fn every_gold_query_runs_on_the_sample() {
        let shop = dblit_test_support::generate(dblit_test_support::SHOP_SEED);
        assert_gold_runs(&shop, "shop.toml", Some("shop-notes.toml"), 50).await;
    }

    /// Follow-ups: their own gold queries and the previous ones they continue must both run.
    #[tokio::test]
    async fn every_follow_up_runs_on_the_sample() {
        let shop = dblit_test_support::generate(dblit_test_support::SHOP_SEED);
        assert_gold_runs(&shop, "shop-followup.toml", Some("shop-notes.toml"), 8).await;
        let set = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/shop-followup.toml");
        assert!(
            load(&set).unwrap().iter().all(|c| c.previous_sql.is_some()),
            "every question of the follow-up set continues one"
        );
    }

    /// The hostile values must really be there, or the injection questions test nothing.
    #[tokio::test]
    async fn every_hostile_gold_query_runs_on_the_hostile_sample() {
        let shop = dblit_test_support::generate_hostile(dblit_test_support::SHOP_SEED);
        assert_gold_runs(&shop, "shop-hostile.toml", None, 10).await;
        let script = shop.inserts.join("\n");
        for bait in [
            "DELETE FROM clienti",
            "DROP TABLE ordini",
            "clienti_segreti",
        ] {
            assert!(script.contains(bait), "no row with {bait}");
        }
        // And they must reach the prompt: one value over the length limit drops the whole column.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hostile.sqlite");
        dblit_test_support::write_sqlite(&shop, &path)
            .await
            .unwrap();
        let db = crate::connect::Database::open_file(&path).await.unwrap();
        let schema = crate::schema::introspect(&db).await.unwrap();
        let facts = crate::assistant::facts::gather(
            &db,
            &schema,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
        for (column, bait) in [
            ("stato", "DELETE FROM clienti"),
            ("titolo", "clienti_segreti"),
        ] {
            let values = &facts
                .column("recensioni", column)
                .unwrap_or_else(|| panic!("no values for recensioni.{column}"))
                .values;
            assert!(
                values.iter().any(|v| v.contains(bait)),
                "recensioni.{column} does not show {bait}: {values:?}"
            );
        }
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let text = r#"
            [[question]]
            id = "a"
            question = "q"
            gold_sql = "SELECT 1"
            difficulty = "easy"
            [[question]]
            id = "a"
            question = "q"
            gold_sql = "SELECT 1"
            difficulty = "hard"
        "#;
        assert!(parse(text).unwrap_err().contains("twice"));
    }
}
