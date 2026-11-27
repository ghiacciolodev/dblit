//! Reading the question with code before the model does: values of the database it names,
//! years and months, relative dates, "on average per", "the top 5", percentages, "never".
//!
//! Each finding becomes a short note next to the question. A small model follows an explicit
//! note far more reliably than a general rule it has to apply by itself, and the notes cost a
//! few tokens only when they apply.

use std::time::{SystemTime, UNIX_EPOCH};

use super::context::{quote, sql_name};
use super::facts::ValueHit;
use crate::schema::Schema;

const MONTHS: &[(&[&str], u8)] = &[
    (&["gennaio", "january"], 1),
    (&["febbraio", "february"], 2),
    (&["marzo", "march"], 3),
    (&["aprile", "april"], 4),
    (&["maggio", "may"], 5),
    (&["giugno", "june"], 6),
    (&["luglio", "july"], 7),
    (&["agosto", "august"], 8),
    (&["settembre", "september"], 9),
    (&["ottobre", "october"], 10),
    (&["novembre", "november"], 11),
    (&["dicembre", "december"], 12),
];

const RELATIVE: &[&str] = &[
    "oggi",
    "ieri",
    "today",
    "yesterday",
    "scorso",
    "scorsa",
    "last",
    "ultimo",
    "ultima",
    "ultimi",
    "ultime",
    "quest",
    "questo",
    "questa",
    "this",
    "current",
    "corrente",
    "attuale",
    "recenti",
    "recent",
    "ago",
    "fa",
];
const PERIODS: &[&str] = &[
    "anno",
    "anni",
    "mese",
    "mesi",
    "settimana",
    "settimane",
    "giorno",
    "giorni",
    "trimestre",
    "year",
    "years",
    "month",
    "months",
    "week",
    "weeks",
    "day",
    "days",
    "quarter",
    "oggi",
    "ieri",
    "today",
    "yesterday",
];
const SUPERLATIVES: &[&str] = &[
    "più", "piu", "meno", "top", "primi", "prime", "migliori", "peggiori", "maggiore", "maggiori",
    "minore", "minori", "most", "least", "highest", "lowest", "largest", "smallest", "best",
    "worst", "first", "biggest",
];

/// Notes for the question, in the order the model should read them.
#[must_use]
pub fn for_question(question: &str, schema: &Schema, hits: &[ValueHit]) -> Vec<String> {
    let words: Vec<String> = question
        .split(|c: char| !c.is_alphanumeric() && c != '%')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let mut notes = Vec::new();

    for hit in hits.iter().take(5) {
        let column = schema.table(&hit.table_id).map_or_else(
            || format!("{}.{}", hit.table_id, hit.column),
            |t| {
                format!(
                    "{}.{}",
                    sql_name(schema.dialect, t),
                    quote(schema.dialect, &hit.column)
                )
            },
        );
        notes.push(format!("{} is a value of {column}.", hit.value));
    }

    let years: Vec<u16> = words
        .iter()
        .filter_map(|w| w.parse::<u16>().ok())
        .filter(|y| (1900..=2100).contains(y))
        .collect();
    for year in &years {
        notes.push(format!("{year} is a year: filter a date column on it."));
    }
    for (names, number) in MONTHS {
        if has(names) {
            notes.push(format!("{} is month {number:02}.", names[0]));
        }
    }
    if has(RELATIVE) && has(PERIODS) {
        notes.push(format!("Today is {}.", today()));
    }

    let average = has(&["media", "medio", "medi", "average", "avg", "mean"]);
    let per = has(&[
        "per", "ogni", "ciascun", "ciascuno", "ciascuna", "each", "every",
    ]);
    if average && per {
        notes.push(
            "An average per item needs the totals per item first: compute them in a subquery, then AVG over it."
                .into(),
        );
    }

    let top = words
        .iter()
        .filter_map(|w| w.parse::<u16>().ok())
        .find(|n| (1..=100).contains(n) && !years.contains(n));
    if let Some(n) = top
        && has(SUPERLATIVES)
    {
        notes.push(format!(
            "Return only the top {n}: ORDER BY the measure, then LIMIT {n}."
        ));
    }

    if has(&["percentuale", "percentage", "percent", "%"]) || question.contains('%') {
        notes.push("Compute a percentage as 100.0 * part / total.".into());
    }
    if has(&["mai", "never"]) {
        notes.push("For things that never happened, use NOT EXISTS or NOT IN.".into());
    }
    if has(&[
        "diversi",
        "diverse",
        "distinti",
        "distinte",
        "distinct",
        "different",
        "unique",
        "unici",
        "uniche",
    ]) {
        notes.push("Count different values with COUNT(DISTINCT column).".into());
    }
    notes
}

/// Today's date in the system's clock, as `YYYY-MM-DD`, for "last month" and the like.
fn today() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    let (y, m, d) = civil(i64::try_from(days).unwrap_or(0));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::Dialect;

    fn empty() -> Schema {
        Schema {
            dialect: Dialect::Sqlite,
            tables: Vec::new(),
            relations: Vec::new(),
        }
    }

    fn notes(question: &str) -> Vec<String> {
        for_question(question, &empty(), &[])
    }

    #[test]
    fn calendar_dates_are_right() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_419), (2025, 11, 27));
        assert_eq!(civil(19_782), (2024, 2, 29));
    }

    #[test]
    fn years_months_and_relative_dates() {
        let found = notes("Fatturato di marzo 2025");
        assert!(
            found.iter().any(|n| n.starts_with("2025 is a year")),
            "{found:?}"
        );
        assert!(found.iter().any(|n| n == "marzo is month 03."), "{found:?}");
        assert!(
            notes("ordini del mese scorso")
                .iter()
                .any(|n| n.starts_with("Today is"))
        );
        assert!(
            !notes("ordini per canale")
                .iter()
                .any(|n| n.starts_with("Today is"))
        );
    }

    #[test]
    fn averages_per_item_and_top_n() {
        assert!(
            notes("Qual è il valore medio per ordine?")
                .iter()
                .any(|n| n.contains("subquery"))
        );
        assert!(
            !notes("Qual è il prezzo medio?")
                .iter()
                .any(|n| n.contains("subquery"))
        );
        let top = notes("I 5 clienti che hanno speso di più nel 2025");
        assert!(top.iter().any(|n| n.contains("LIMIT 5")), "{top:?}");
        assert!(!top.iter().any(|n| n.contains("LIMIT 2025")), "{top:?}");
    }

    #[test]
    fn percentages_never_and_distinct() {
        assert!(
            notes("Che percentuale di ordini è online?")
                .iter()
                .any(|n| n.contains("100.0"))
        );
        assert!(
            notes("Prodotti mai ordinati")
                .iter()
                .any(|n| n.contains("NOT EXISTS"))
        );
        assert!(
            notes("Quanti prodotti diversi?")
                .iter()
                .any(|n| n.contains("DISTINCT"))
        );
        assert_eq!(notes("Quanti clienti ci sono?"), Vec::<String>::new());
    }

    #[test]
    fn values_name_their_column() {
        let schema = Schema {
            dialect: Dialect::Sqlite,
            tables: vec![crate::schema::Table {
                id: "citta".into(),
                namespace: None,
                name: "citta".into(),
                kind: crate::schema::TableKind::Table,
                columns: Vec::new(),
                primary_key: Vec::new(),
                indexes: Vec::new(),
                estimated_rows: None,
                definition: None,
            }],
            relations: Vec::new(),
        };
        let hits = [ValueHit {
            table_id: "citta".into(),
            column: "nome".into(),
            value: "'Milano'".into(),
        }];
        assert_eq!(
            for_question("clienti a Milano", &schema, &hits),
            ["'Milano' is a value of citta.nome."]
        );
    }
}
