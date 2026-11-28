//! Descriptions of tables and columns written by the model: one call per table, so the prompt
//! stays small, in the background and saved, so it is paid once per table.
//!
//! The reply is plain lines, `name: description`, not JSON: the SQL models answer plain text far
//! more reliably than a format they were not trained on. Lines that name no column are ignored.

use std::fmt::Write as _;

use tokio_util::sync::CancellationToken;

use super::AssistError;
use super::context::render_table;
use super::facts::Facts;
use crate::llm::{GenerateRequest, LlmError, Message, Provider, Role};
use crate::schema::{Schema, Table};

/// A description is a hint, not documentation: anything longer is cut.
const MAX_LEN: usize = 160;
/// One line per column of a wide table fits comfortably.
const MAX_OUTPUT_TOKENS: u32 = 900;

const SYSTEM: &str = "You document database tables for other developers. For the table given, \
write one line for the table and one line per column, in the language the names are written in, \
in this form and nothing else:
table: <what one row of the table is>
<column>: <what it holds, at most 12 words>
Say only what the names, types, keys, relations and values show. When the meaning of a code is \
not shown, say it is a code and list its values. Never invent meanings.";

/// What the model wrote about one table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableDescription {
    pub table: Option<String>,
    /// (column name as in the schema, description).
    pub columns: Vec<(String, String)>,
}

/// A short stable hash of what a description depends on: the table's name, columns and types.
/// A table whose fingerprint changed is described again; the others keep their description.
#[must_use]
pub fn fingerprint(table: &Table) -> String {
    // FNV-1a: stable across builds and platforms, unlike the standard library's hasher.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |text: &str| {
        for byte in text.bytes().chain(std::iter::once(0)) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    feed(&table.id);
    for column in &table.columns {
        feed(&column.name);
        feed(&column.data_type);
    }
    format!("{hash:016x}")
}

/// The fingerprint of the whole schema, for values read from it: any table added, removed or
/// changed gives another.
#[must_use]
pub fn schema_fingerprint(schema: &Schema) -> String {
    let mut parts: Vec<String> = schema.tables.iter().map(fingerprint).collect();
    parts.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in parts.concat().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The prompt for one table: its DDL with keys, values and notes, and the columns of the tables
/// it points to, which often say what an id means.
fn prompt(schema: &Schema, facts: &Facts, table: &Table) -> String {
    let mut out = render_table(schema, facts, table, None);
    let related: Vec<&Table> = schema
        .relations
        .iter()
        .filter(|r| r.from_table == table.id)
        .filter_map(|r| schema.table(&r.to_table))
        .collect();
    if !related.is_empty() {
        out.push_str("\nTables it points to:\n");
        for other in related {
            let columns: Vec<&str> = other.columns.iter().map(|c| c.name.as_str()).collect();
            let _ = writeln!(out, "{}({})", other.name, columns.join(", "));
        }
    }
    out
}

/// Reads `name: text` lines. The table line may say `table` or the table's own name.
#[must_use]
pub fn parse(table: &Table, reply: &str) -> TableDescription {
    let mut description = TableDescription::default();
    for line in reply.lines() {
        let line = line.trim().trim_start_matches(['-', '*', ' ']);
        let Some((name, text)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().trim_matches(['`', '"', '\'', '*']).trim();
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let text: String = text.chars().take(MAX_LEN).collect();
        if name.eq_ignore_ascii_case("table") || name.eq_ignore_ascii_case(&table.name) {
            description.table.get_or_insert(text);
        } else if let Some(column) = table
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            && !description.columns.iter().any(|(c, _)| c == &column.name)
        {
            description.columns.push((column.name.clone(), text));
        }
    }
    description
}

/// Asks the model to describe one table.
///
/// # Errors
///
/// Fails when the model cannot be reached or the work is cancelled.
pub async fn describe_table<P: Provider>(
    provider: &P,
    schema: &Schema,
    facts: &Facts,
    table: &Table,
    cancel: &CancellationToken,
) -> Result<TableDescription, AssistError> {
    let request = GenerateRequest {
        messages: vec![
            Message::new(Role::System, SYSTEM),
            Message::new(Role::User, prompt(schema, facts, table)),
        ],
        format: None,
        max_output_tokens: MAX_OUTPUT_TOKENS,
        temperature: 0.0,
        seed: 7,
    };
    match provider.generate(&request, &|_| {}, cancel).await {
        Ok(generated) => Ok(parse(table, &generated.text)),
        Err(LlmError::Cancelled) => Err(AssistError::Cancelled),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Column;

    fn table() -> Table {
        let column = |name: &str, data_type: &str| Column {
            name: name.into(),
            data_type: data_type.into(),
            nullable: false,
        };
        Table {
            id: "ordini".into(),
            namespace: None,
            name: "ordini".into(),
            kind: crate::schema::TableKind::Table,
            columns: vec![column("id", "INTEGER"), column("stato", "INTEGER")],
            primary_key: vec!["id".into()],
            indexes: Vec::new(),
            estimated_rows: None,
            definition: None,
        }
    }

    #[test]
    fn reads_lines_for_the_table_and_known_columns_only() {
        let reply = "ordini: un ordine di un cliente\n\
                     - **stato**: codice dello stato, valori 1, 2, 3, 4\n\
                     id: identificativo\n\
                     totale: non esiste\n\
                     Note: anything else is ignored\n\
                     STATO: a second line for the same column is ignored";
        let parsed = parse(&table(), reply);
        assert_eq!(parsed.table.as_deref(), Some("un ordine di un cliente"));
        assert_eq!(
            parsed.columns,
            [
                (
                    "stato".to_owned(),
                    "codice dello stato, valori 1, 2, 3, 4".to_owned()
                ),
                ("id".to_owned(), "identificativo".to_owned()),
            ]
        );
    }

    #[test]
    fn the_fingerprint_changes_with_the_columns_only() {
        let a = table();
        let mut b = table();
        b.estimated_rows = Some(10.0);
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b.columns[1].data_type = "TEXT".into();
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }
}
