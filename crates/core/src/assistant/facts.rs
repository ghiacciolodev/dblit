//! What the database itself says about its columns, gathered by code before the model is asked:
//! the distinct values of columns that have few of them, and an example of how text dates are
//! written. Plus the notes the user wrote about tables and columns.
//!
//! A small model cannot guess that `stato = 4` means cancelled, that the sales channels are
//! `web`, `app` and `negozio`, or that `data_reso` is written `15/03/2025`. Reading a few values
//! costs milliseconds and removes most of the guessing. Values are read from a bounded sample
//! with a timeout, so a large table on a server costs no more than a small one.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::context::{quote, sql_name};
use crate::connect::Database;
use crate::exec::{self, Cell};
use crate::guard::{GuardContext, guard};
use crate::schema::{Schema, Table, TableKind};

/// Distinct values kept per column. Columns with more are not code lists.
const MAX_VALUES: usize = 50;
/// Rows read per column: enough to find every code of a code list, cheap on any table.
const SAMPLE_ROWS: u32 = 10_000;
/// A value longer than this is free text, not a code.
const MAX_VALUE_LEN: usize = 40;
const QUERY_TIMEOUT: Duration = Duration::from_secs(3);
/// Upper bound on the whole pass, for schemas with hundreds of columns.
const TOTAL_BUDGET: Duration = Duration::from_secs(20);

/// Parts of column names that hold personal data. Their values never go to the model, and in a
/// table of people the name columns are left out too.
const PERSONAL: &[&str] = &[
    "email",
    "mail",
    "telefono",
    "phone",
    "cellulare",
    "mobile",
    "fiscale",
    "fiscal",
    "tax",
    "iban",
    "password",
    "pwd",
    "token",
    "secret",
    "indirizzo",
    "address",
    "cognome",
    "surname",
    "lastname",
    "last_name",
    "nascita",
    "birth",
    "ssn",
    "passport",
    "passaporto",
    "carta",
    "card",
    "cap",
    "zip",
    "postcode",
];
/// Name columns, personal only in a table of people.
const NAMES: &[&str] = &["nome", "name", "first_name", "firstname"];

/// One value as the model should write it in SQL: quoted text or a bare number.
pub type Literal = String;

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ColumnFacts {
    /// The distinct values found when `complete`, otherwise empty.
    pub values: Vec<Literal>,
    /// The sample held few enough distinct values to list them all.
    pub complete: bool,
    /// The sample was the whole table, so `values` are all the column holds. Otherwise they are
    /// the ones seen in the first rows, and others may exist further on.
    pub exhaustive: bool,
    /// For text dates and times, one value showing how they are written.
    pub example: Option<Literal>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedColumn {
    table: String,
    column: String,
    facts: ColumnFacts,
}

/// A value of the database written in the question, such as a city name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueHit {
    pub table_id: String,
    pub column: String,
    pub value: Literal,
}

#[derive(Debug, Clone, Default)]
pub struct Facts {
    columns: HashMap<(String, String), ColumnFacts>,
    table_notes: HashMap<String, String>,
    column_notes: HashMap<(String, String), String>,
    /// Written by a model, not the user: shown only where there is no note, and dropped first
    /// when the schema must shrink to fit.
    table_descriptions: HashMap<String, String>,
    column_descriptions: HashMap<(String, String), String>,
}

impl Facts {
    #[must_use]
    pub fn column(&self, table_id: &str, column: &str) -> Option<&ColumnFacts> {
        self.columns
            .get(&(table_id.to_owned(), column.to_lowercase()))
    }

    #[must_use]
    pub fn table_note(&self, table_id: &str) -> Option<&str> {
        self.table_notes.get(table_id).map(String::as_str)
    }

    #[must_use]
    pub fn column_note(&self, table_id: &str, column: &str) -> Option<&str> {
        self.column_notes
            .get(&(table_id.to_owned(), column.to_lowercase()))
            .map(String::as_str)
    }

    /// The values read from the data, as JSON for the app's store. Notes and descriptions have
    /// their own tables and are not part of it.
    #[must_use]
    pub fn values_json(&self) -> String {
        let mut saved: Vec<SavedColumn> = self
            .columns
            .iter()
            .map(|((table, column), facts)| SavedColumn {
                table: table.clone(),
                column: column.clone(),
                facts: facts.clone(),
            })
            .collect();
        saved.sort_by(|a, b| (&a.table, &a.column).cmp(&(&b.table, &b.column)));
        serde_json::to_string(&saved).unwrap_or_else(|_| "[]".into())
    }

    /// Values saved by [`Facts::values_json`]; `None` when the text is not that.
    #[must_use]
    pub fn from_values_json(text: &str) -> Option<Self> {
        let saved: Vec<SavedColumn> = serde_json::from_str(text).ok()?;
        Some(Self {
            columns: saved
                .into_iter()
                .map(|s| ((s.table, s.column), s.facts))
                .collect(),
            ..Self::default()
        })
    }

    #[must_use]
    pub fn table_description(&self, table_id: &str) -> Option<&str> {
        self.table_descriptions.get(table_id).map(String::as_str)
    }

    #[must_use]
    pub fn column_description(&self, table_id: &str, column: &str) -> Option<&str> {
        self.column_descriptions
            .get(&(table_id.to_owned(), column.to_lowercase()))
            .map(String::as_str)
    }

    /// Replaces the generated descriptions, as (table id, column, text); notes stay.
    pub fn set_descriptions(
        &mut self,
        descriptions: impl IntoIterator<Item = (String, Option<String>, String)>,
    ) {
        self.table_descriptions.clear();
        self.column_descriptions.clear();
        for (table, column, text) in descriptions {
            let text = text.trim().to_owned();
            if text.is_empty() {
                continue;
            }
            match column {
                Some(column) => {
                    self.column_descriptions
                        .insert((table, column.to_lowercase()), text);
                }
                None => {
                    self.table_descriptions.insert(table, text);
                }
            }
        }
    }

    /// Every note as (table id, column, text), tables first, in a stable order.
    #[must_use]
    pub fn notes(&self) -> Vec<(String, Option<String>, String)> {
        let mut all: Vec<(String, Option<String>, String)> = self
            .table_notes
            .iter()
            .map(|(t, text)| (t.clone(), None, text.clone()))
            .chain(
                self.column_notes
                    .iter()
                    .map(|((t, c), text)| (t.clone(), Some(c.clone()), text.clone())),
            )
            .collect();
        all.sort();
        all
    }

    /// Replaces the user's notes; the column facts stay.
    pub fn set_notes(&mut self, notes: impl IntoIterator<Item = (String, Option<String>, String)>) {
        self.table_notes.clear();
        self.column_notes.clear();
        for (table, column, text) in notes {
            let text = text.trim().to_owned();
            if text.is_empty() {
                continue;
            }
            match column {
                Some(column) => {
                    self.column_notes
                        .insert((table, column.to_lowercase()), text);
                }
                None => {
                    self.table_notes.insert(table, text);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, table_id: &str, column: &str, facts: ColumnFacts) {
        self.columns
            .insert((table_id.to_owned(), column.to_lowercase()), facts);
    }

    /// Columns whose text dates start with the day (`25/03/2025`), as (table id, column).
    #[must_use]
    pub fn day_first_dates(&self) -> Vec<(String, String)> {
        self.text_dates()
            .into_iter()
            .filter(|(_, _, day_first)| *day_first)
            .map(|(table, column, _)| (table, column))
            .collect()
    }

    /// Columns holding dates as text, as (table id, column, written day first), sorted.
    #[must_use]
    pub fn text_dates(&self) -> Vec<(String, String, bool)> {
        let mut found: Vec<(String, String, bool)> = self
            .columns
            .iter()
            .filter_map(|((table, column), f)| {
                let example = f.example.as_deref()?;
                let day_first = super::context::day_first(example);
                let year_first = year_first(example);
                (day_first || year_first).then(|| (table.clone(), column.clone(), day_first))
            })
            .collect();
        found.sort();
        found
    }

    /// Text values of code lists that appear in the question, longest first so `Monaco di
    /// Baviera` wins over a shorter value inside it.
    #[must_use]
    pub fn values_in(&self, question: &str) -> Vec<ValueHit> {
        let question = format!(" {} ", fold(question));
        let mut hits: Vec<ValueHit> = Vec::new();
        for ((table_id, column), facts) in &self.columns {
            for value in &facts.values {
                let Some(text) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) else {
                    // Numbers in a question are years, quantities and limits far more often
                    // than codes.
                    continue;
                };
                let text = fold(&text.replace("''", "'"));
                if text.chars().count() < 3 {
                    continue;
                }
                if question.contains(&format!(" {text} ")) {
                    hits.push(ValueHit {
                        table_id: table_id.clone(),
                        column: column.clone(),
                        value: value.clone(),
                    });
                }
            }
        }
        hits.sort_by(|a, b| {
            b.value
                .len()
                .cmp(&a.value.len())
                .then_with(|| a.table_id.cmp(&b.table_id))
                .then_with(|| a.column.cmp(&b.column))
        });
        hits
    }
}

/// `'2025-03-31'`, possibly followed by a time: dates that start with the year.
fn year_first(literal: &str) -> bool {
    let text = literal.trim_matches('\'');
    let bytes = text.as_bytes();
    bytes.len() >= 10
        && bytes[4] == bytes[7]
        && matches!(bytes[4], b'-' | b'/' | b'.')
        && text[..10]
            .chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Lower case with punctuation turned into spaces, so `Milano?` and `"Milano"` match `milano`.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Reads the column facts of `schema`. Never fails: a column that cannot be read is skipped,
/// and the pass stops early when it runs out of time or is cancelled.
pub async fn gather(db: &Database, schema: &Schema, cancel: &CancellationToken) -> Facts {
    let started = Instant::now();
    let mut facts = Facts::default();
    for table in schema.tables.iter().filter(|t| t.kind == TableKind::Table) {
        let people = is_people(table);
        // Asked lazily: a table with no column worth reading costs no query.
        let mut whole_table: Option<bool> = None;
        for column in &table.columns {
            if cancel.is_cancelled() || started.elapsed() > TOTAL_BUDGET {
                return facts;
            }
            if !worth_reading(schema, table, &column.name, &column.data_type, people) {
                continue;
            }
            let Some(mut found) = read_column(db, schema, table, &column.name, cancel).await else {
                continue;
            };
            let date_like = looks_like_date(&column.name);
            if !(found.complete || date_like && found.example.is_some()) {
                continue;
            }
            if whole_table.is_none() {
                whole_table = Some(sample_is_whole(db, schema, table, cancel).await);
            }
            found.exhaustive = found.complete && whole_table == Some(true);
            facts
                .columns
                .insert((table.id.clone(), column.name.to_lowercase()), found);
        }
    }
    facts
}

fn is_people(table: &Table) -> bool {
    table
        .columns
        .iter()
        .any(|c| personal(&c.name) && !NAMES.contains(&c.name.to_lowercase().as_str()))
}

fn personal(column: &str) -> bool {
    let lower = column.to_lowercase();
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| PERSONAL.contains(&part))
        || PERSONAL.iter().any(|p| p.len() > 4 && lower.contains(p))
}

fn looks_like_date(column: &str) -> bool {
    let lower = column.to_lowercase();
    [
        "data",
        "date",
        "time",
        "giorno",
        "day",
        "_at",
        "_on",
        "ora",
        "timestamp",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

fn worth_reading(
    schema: &Schema,
    table: &Table,
    column: &str,
    data_type: &str,
    people: bool,
) -> bool {
    let kind = data_type.to_lowercase();
    if [
        "blob",
        "bytea",
        "binary",
        "json",
        "geometry",
        "geography",
        "xml",
        "image",
    ]
    .iter()
    .any(|k| kind.contains(k))
    {
        return false;
    }
    if personal(column) || (people && NAMES.contains(&column.to_lowercase().as_str())) {
        return false;
    }
    // Keys are ids: their values say nothing and joins already explain them.
    if table
        .primary_key
        .iter()
        .any(|k| k.eq_ignore_ascii_case(column))
    {
        return false;
    }
    !schema.relations.iter().any(|r| {
        r.from_table == table.id
            && r.from_columns
                .iter()
                .any(|c| c.eq_ignore_ascii_case(column))
    })
}

/// Whether the table has no more rows than one sample reads, so a sample is all of it.
async fn sample_is_whole(
    db: &Database,
    schema: &Schema,
    table: &Table,
    cancel: &CancellationToken,
) -> bool {
    let sql = format!(
        "SELECT COUNT(*) FROM (SELECT 1 AS one FROM {} LIMIT {}) AS s",
        sql_name(schema.dialect, table),
        SAMPLE_ROWS + 1
    );
    let Ok(guarded) = guard(
        &sql,
        &GuardContext {
            dialect: schema.dialect,
            max_rows: 1,
        },
    ) else {
        return false;
    };
    let Ok(result) = exec::run(db, &guarded, QUERY_TIMEOUT, cancel).await else {
        return false;
    };
    let rows = match result.rows.first().and_then(|r| r.first()) {
        Some(Cell::Number(n)) => *n,
        Some(Cell::Text(t)) => t.parse().unwrap_or(f64::MAX),
        _ => f64::MAX,
    };
    rows <= f64::from(SAMPLE_ROWS)
}

async fn read_column(
    db: &Database,
    schema: &Schema,
    table: &Table,
    column: &str,
    cancel: &CancellationToken,
) -> Option<ColumnFacts> {
    let dialect = schema.dialect;
    let col = quote(dialect, column);
    let sql = format!(
        "SELECT DISTINCT {col} FROM (SELECT {col} FROM {} LIMIT {SAMPLE_ROWS}) AS s WHERE {col} IS NOT NULL LIMIT {}",
        sql_name(dialect, table),
        MAX_VALUES + 1
    );
    let guarded = guard(
        &sql,
        &GuardContext {
            dialect,
            max_rows: u32::try_from(MAX_VALUES + 1).unwrap_or(u32::MAX),
        },
    )
    .ok()?;
    let result = exec::run(db, &guarded, QUERY_TIMEOUT, cancel).await.ok()?;
    let mut values: Vec<Literal> = Vec::new();
    for row in &result.rows {
        let literal = match row.first()? {
            Cell::Null => continue,
            Cell::Bool(b) => b.to_string(),
            Cell::Number(n) => format_number(*n),
            Cell::Text(t) => {
                if t.chars().count() > MAX_VALUE_LEN {
                    // Free text: neither a code list nor a format worth showing.
                    return None;
                }
                format!("'{}'", t.replace('\'', "''"))
            }
        };
        values.push(literal);
    }
    let complete = values.len() <= MAX_VALUES && !values.is_empty();
    let example = values.iter().find(|v| v.starts_with('\'')).cloned();
    values.sort();
    Some(ColumnFacts {
        values: if complete { values } else { Vec::new() },
        complete,
        // Set by the caller, which knows whether the sample covered the table.
        exhaustive: false,
        example,
    })
}

fn format_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{n:.0}")
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::sqlite_fixture;

    const DB: &str = "
        CREATE TABLE clienti (id INTEGER PRIMARY KEY, nome TEXT, cognome TEXT, email TEXT,
                              tipo TEXT, id_citta INTEGER REFERENCES citta (id));
        CREATE TABLE citta (id INTEGER PRIMARY KEY, nome TEXT);
        CREATE TABLE ordini (id INTEGER PRIMARY KEY, stato INTEGER, data TEXT, note TEXT);
        INSERT INTO citta VALUES (1, 'Milano'), (2, 'Monaco di Baviera'), (3, 'L''Aquila');
        INSERT INTO clienti VALUES (1, 'Ada', 'Rossi', 'ada@example.com', 'P', 1),
                                   (2, 'Bruno', 'Verdi', NULL, 'A', 2);
        INSERT INTO ordini VALUES
            (1, 1, '2025-03-01', 'consegnare al portiere del palazzo di fronte, piano terra'),
            (2, 4, '2025-03-02', NULL), (3, 4, '2025-03-03', NULL);
    ";

    async fn gathered() -> (tempfile::TempDir, Facts) {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(dir.path(), DB).await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = crate::schema::introspect(&db).await.unwrap();
        let facts = gather(&db, &schema, &CancellationToken::new()).await;
        (dir, facts)
    }

    #[tokio::test]
    async fn code_lists_are_read_and_personal_data_is_not() {
        let (_dir, facts) = gathered().await;
        let stato = facts.column("ordini", "stato").unwrap();
        assert!(stato.complete);
        assert_eq!(stato.values, ["1", "4"]);
        assert_eq!(
            facts.column("clienti", "tipo").unwrap().values,
            ["'A'", "'P'"]
        );
        assert_eq!(
            facts.column("citta", "nome").unwrap().values,
            ["'L''Aquila'", "'Milano'", "'Monaco di Baviera'"]
        );
        // People: name, surname and email stay out; keys too.
        for column in ["nome", "cognome", "email", "id", "id_citta"] {
            assert!(facts.column("clienti", column).is_none(), "{column}");
        }
        // Free text is not a code list.
        assert!(facts.column("ordini", "note").is_none());
    }

    #[tokio::test]
    async fn values_from_part_of_a_large_table_are_not_called_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        // One more row than a sample reads; the code 9 appears only in the last one.
        let path = sqlite_fixture(
            dir.path(),
            "CREATE TABLE big (id INTEGER PRIMARY KEY, kind INTEGER);
             WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 10001)
             INSERT INTO big SELECT x, CASE WHEN x = 10001 THEN 9 ELSE x % 3 END FROM n;",
        )
        .await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = crate::schema::introspect(&db).await.unwrap();
        let facts = gather(&db, &schema, &CancellationToken::new()).await;
        let kind = facts.column("big", "kind").unwrap();
        assert!(kind.complete && !kind.exhaustive, "{kind:?}");

        let (_dir, small) = gathered().await;
        assert!(small.column("ordini", "stato").unwrap().exhaustive);
    }

    #[tokio::test]
    async fn text_dates_keep_an_example_of_their_format() {
        let (_dir, facts) = gathered().await;
        let data = facts.column("ordini", "data").unwrap();
        assert!(data.example.as_deref().unwrap().starts_with("'2025-03-0"));
    }

    #[tokio::test]
    async fn values_written_in_the_question_are_found() {
        let (_dir, facts) = gathered().await;
        let hits = facts.values_in("Quanti clienti abitano a Monaco di Baviera o a Milano?");
        let values: Vec<&str> = hits.iter().map(|h| h.value.as_str()).collect();
        assert_eq!(values, ["'Monaco di Baviera'", "'Milano'"]);
        assert_eq!(hits[0].table_id, "citta");
        assert_eq!(facts.values_in("ordini di aprile").len(), 0);
        // Short codes and numbers are not matched against ordinary words.
        assert_eq!(facts.values_in("a 4 persone").len(), 0);
    }

    #[test]
    fn notes_replace_each_other_and_ignore_blanks() {
        let mut facts = Facts::default();
        facts.set_notes([
            (
                "ordini".into(),
                Some("Stato".into()),
                "4 = annullato".into(),
            ),
            ("ordini".into(), None, "  ".into()),
        ]);
        assert_eq!(facts.column_note("ordini", "stato"), Some("4 = annullato"));
        assert_eq!(facts.table_note("ordini"), None);
    }
}
