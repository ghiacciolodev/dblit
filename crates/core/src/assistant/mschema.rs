//! The schema and prompt in the form `XiYanSQL` models were trained on: "M-Schema" for the tables
//! and a fixed template whose reference section carries our notes.
//!
//! A small model specialised on one prompt format loses accuracy on any other; its authors say
//! so on the model card. So for models that answer in plain SQL the conversation is this one
//! message, not our English rules and examples. The facts and notes gathered by code still go
//! in: values as the column's examples, notes as column comments and as reference information.
//!
//! Layout, following the M-Schema reference implementation:
//!
//! ```text
//! 【DB_ID】 shop
//! 【Schema】
//! # Table: ordini
//! [
//! (id:INTEGER, Primary Key, Examples: [1, 2, 3]),
//! (stato:INTEGER, 4 = annullato, Examples: [1, 2, 3, 4])
//! ]
//! 【Foreign keys】
//! ordini.cliente_id=clienti.id
//! ```

use std::fmt::Write as _;

use super::context::{Rendered, day_first, sql_name};
use super::facts::{ColumnFacts, Facts};
use crate::llm::estimate_tokens;
use crate::schema::{Schema, Table, TableKind};

/// Code lists up to this size are shown whole; the reference format shows three examples, but a
/// partial list of codes invites the model to guess the rest.
const ALL_VALUES_UP_TO: usize = 12;
const EXAMPLES: usize = 3;
const VIEW_DEFINITION_LEN: usize = 300;

/// Renders the chosen tables as M-Schema within the token budget, dropping what does not fit.
#[must_use]
pub fn render(
    schema: &Schema,
    facts: &Facts,
    database: &str,
    tables: &[usize],
    budget_tokens: u32,
) -> Rendered {
    let mut rendered = Rendered {
        text: format!("【DB_ID】 {database}\n【Schema】\n"),
        included: Vec::new(),
        compacted: Vec::new(),
        dropped: Vec::new(),
    };
    let mut used = estimate_tokens(&rendered.text);
    for &index in tables {
        let Some(table) = schema.tables.get(index) else {
            continue;
        };
        let block = table_block(schema, facts, table);
        let cost = estimate_tokens(&block);
        if used + cost <= budget_tokens {
            used += cost;
            rendered.text.push_str(&block);
            rendered.included.push(index);
        } else {
            rendered.dropped.push(index);
        }
    }

    let mut keys = String::new();
    for relation in &schema.relations {
        let shown = |id: &str| {
            rendered
                .included
                .iter()
                .any(|&i| schema.tables.get(i).is_some_and(|t| t.id == id))
        };
        if !shown(&relation.from_table) || !shown(&relation.to_table) {
            continue;
        }
        let (Some(from), Some(to)) = (
            schema.table(&relation.from_table),
            schema.table(&relation.to_table),
        ) else {
            continue;
        };
        for (a, b) in relation.from_columns.iter().zip(&relation.to_columns) {
            let _ = writeln!(
                keys,
                "{}.{a}={}.{b}",
                sql_name(schema.dialect, from),
                sql_name(schema.dialect, to)
            );
        }
    }
    if !keys.is_empty() {
        rendered.text.push_str("【Foreign keys】\n");
        rendered.text.push_str(&keys);
    }
    rendered
}

fn table_block(schema: &Schema, facts: &Facts, table: &Table) -> String {
    let mut out = format!("# Table: {}", sql_name(schema.dialect, table));
    if let Some(note) = facts.table_note(&table.id) {
        let _ = write!(out, ", {}", one_line(note));
    }
    if table.kind == TableKind::View
        && let Some(definition) = &table.definition
    {
        let _ = write!(out, ", view: {}", shorten(definition, VIEW_DEFINITION_LEN));
    }
    out.push_str("\n[\n");
    let lines: Vec<String> = table
        .columns
        .iter()
        .map(|column| {
            let mut line = format!("({}:{}", column.name, plain_type(&column.data_type));
            if let Some(note) = facts.column_note(&table.id, &column.name) {
                let _ = write!(line, ", {}", one_line(note));
            }
            if table.primary_key.len() == 1 && table.primary_key[0] == column.name {
                line.push_str(", Primary Key");
            }
            if let Some(known) = facts.column(&table.id, &column.name) {
                line.push_str(&examples(known));
            }
            line.push(')');
            line
        })
        .collect();
    out.push_str(&lines.join(",\n"));
    out.push_str("\n]\n");
    out
}

/// `VARCHAR(20)` becomes `VARCHAR`, as in the reference format: lengths cost tokens and say
/// nothing about how to query the column.
fn plain_type(data_type: &str) -> String {
    data_type
        .split('(')
        .next()
        .unwrap_or(data_type)
        .trim()
        .to_uppercase()
}

fn examples(known: &ColumnFacts) -> String {
    let bare = |v: &String| v.trim_matches('\'').replace("''", "'");
    if known.complete && !known.values.is_empty() {
        let take = if known.values.len() <= ALL_VALUES_UP_TO {
            known.values.len()
        } else {
            EXAMPLES
        };
        let shown: Vec<String> = known.values.iter().take(take).map(bare).collect();
        return format!(", Examples: [{}]", shown.join(", "));
    }
    match &known.example {
        Some(example) if day_first(example) => {
            format!(", day/month/year, Examples: [{}]", bare(example))
        }
        Some(example) => format!(", Examples: [{}]", bare(example)),
        None => String::new(),
    }
}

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

/// Habits the evaluation showed a small model lacks, given as reference information: the
/// template has no place for rules, and this section is where it looks for hints.
const RULES: &[&str] = &[
    "Write text values in single quotes.",
    "The total of order lines is quantity times the price on the line itself.",
    "When grouping by something that has a name, group by its key and its name: names can repeat.",
    "An average per order, per customer or per year needs the totals per item first: compute them in a subquery grouped by the item, then AVG over it.",
];

/// The single user message of the `XiYanSQL` template. The reference information takes the
/// notes found in the question, then the dialect's date habits and the general rules; the
/// template asks the question twice, as in training.
#[must_use]
pub fn prompt(
    dialect: crate::dialect::Dialect,
    schema_text: &str,
    question: &str,
    notes: &[String],
) -> String {
    let dialect_label = dialect.label();
    let date_hint = super::prompt::dialect_hints(dialect).trim_start_matches("- ");
    let evidence = notes
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(date_hint))
        .chain(RULES.iter().copied())
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "你是一名{dialect_label}专家，现在需要阅读并理解下面的【数据库schema】描述，以及可能用到的【参考信息】，并运用{dialect_label}知识生成sql语句回答【用户问题】。\n【用户问题】\n{question}\n\n【数据库schema】\n{schema_text}\n【参考信息】\n{evidence}\n\n【用户问题】\n{question}\n\n```sql"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::Database;
    use crate::test_support::{SHOP_SQL, sqlite_fixture};

    #[tokio::test]
    async fn tables_columns_values_and_keys_follow_the_reference_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(dir.path(), SHOP_SQL).await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = crate::schema::introspect(&db).await.unwrap();
        let mut facts = Facts::default();
        facts.insert(
            "orders",
            "status",
            ColumnFacts {
                values: vec!["1".into(), "4".into()],
                complete: true,
                exhaustive: true,
                example: None,
            },
        );
        facts.set_notes([(
            "orders".into(),
            Some("status".into()),
            "4 = cancelled".into(),
        )]);
        let orders = schema.tables.iter().position(|t| t.id == "orders").unwrap();
        let customers = schema
            .tables
            .iter()
            .position(|t| t.id == "customers")
            .unwrap();

        let text = render(&schema, &facts, "shop", &[orders, customers], 4000).text;
        assert!(
            text.starts_with("【DB_ID】 shop\n【Schema】\n# Table: orders\n[\n"),
            "{text}"
        );
        assert!(text.contains("(id:INTEGER, Primary Key)"), "{text}");
        assert!(
            text.contains("(status:INTEGER, 4 = cancelled, Examples: [1, 4])"),
            "{text}"
        );
        assert!(
            text.contains("【Foreign keys】\norders.customer_id=customers.id\n"),
            "{text}"
        );
    }

    #[test]
    fn the_prompt_ends_inside_a_sql_fence_with_the_notes_as_evidence() {
        let text = prompt(
            crate::dialect::Dialect::Sqlite,
            "S",
            "Q?",
            &["n1".into(), "n2".into()],
        );
        assert!(text.starts_with("你是一名SQLite专家"));
        assert!(
            text.contains("【参考信息】\nn1\nn2\nDates are usually TEXT"),
            "{text}"
        );
        assert!(
            text.contains("Write text values in single quotes."),
            "{text}"
        );
        assert!(text.ends_with("【用户问题】\nQ?\n\n```sql"));
        assert_eq!(plain_type("varchar(20)"), "VARCHAR");
    }
}
