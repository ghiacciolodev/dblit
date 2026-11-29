//! Any text against a small schema: the analyzer, which runs on every keystroke in the editor,
//! never panics, and every span it reports lies inside the text.
#![no_main]

use std::sync::OnceLock;

use dblit_core::analyze::analyze;
use dblit_core::dialect::Dialect;
use dblit_core::schema::{Column, Relation, RelationSource, Schema, Table, TableKind};
use libfuzzer_sys::fuzz_target;

fn table(name: &str, columns: &[&str], key: &[&str]) -> Table {
    Table {
        id: name.into(),
        namespace: None,
        name: name.into(),
        kind: TableKind::Table,
        columns: columns
            .iter()
            .map(|c| Column {
                name: (*c).into(),
                data_type: "INTEGER".into(),
                nullable: true,
            })
            .collect(),
        primary_key: key.iter().map(|k| (*k).into()).collect(),
        indexes: Vec::new(),
        estimated_rows: None,
        definition: None,
    }
}

fn relation(from: &str, column: &str, to: &str) -> Relation {
    Relation {
        from_table: from.into(),
        from_columns: vec![column.into()],
        to_table: to.into(),
        to_columns: vec!["id".into()],
        source: RelationSource::Declared,
        confidence: None,
    }
}

/// A few related tables, one with a composite key, as the analyzer meets them every day.
fn schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| Schema {
        dialect: Dialect::Postgres,
        tables: vec![
            table("clienti", &["id", "nome", "citta_id"], &["id"]),
            table("citta", &["id", "nome"], &["id"]),
            table("ordini", &["id", "cliente_id", "data", "stato"], &["id"]),
            table(
                "righe",
                &["ordine_id", "riga", "prezzo"],
                &["ordine_id", "riga"],
            ),
        ],
        relations: vec![
            relation("clienti", "citta_id", "citta"),
            relation("ordini", "cliente_id", "clienti"),
            relation("righe", "ordine_id", "ordini"),
        ],
    })
}

fuzz_target!(|data: &[u8]| {
    let Ok(sql) = std::str::from_utf8(data) else {
        return;
    };
    let footprint = analyze(sql, schema());
    // Spans are UTF-16 offsets for the editor: none may point past the end of the text.
    let len = u32::try_from(sql.encode_utf16().count()).unwrap_or(u32::MAX);
    let spans = footprint
        .diagnostics
        .iter()
        .filter_map(|d| d.span)
        .chain(footprint.tables.iter().map(|t| t.span))
        .chain(footprint.columns.iter().map(|c| c.span));
    for span in spans {
        assert!(
            span.start <= span.end && span.end <= len,
            "a span outside the text: {span:?} in {len} units"
        );
    }
});
