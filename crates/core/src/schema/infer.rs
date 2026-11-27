//! Relations guessed from naming conventions, for databases that declare few foreign keys.
//!
//! `ordini.cliente_id`, `clienti.id_citta` and `orders.customerId` all point at a table named
//! after the column (in singular or plural, Italian or English) whose primary key is a single
//! column of a compatible type. Guesses are offered, never imposed: the diagram draws them
//! dashed until the user confirms or rejects them.

use std::collections::HashSet;

use super::{Relation, RelationSource, Schema, Table, TableKind};

/// Exact table name match, e.g. `cliente_id` -> `cliente`.
const CONFIDENCE_EXACT: u8 = 90;
/// Plural form, e.g. `cliente_id` -> `clienti`.
const CONFIDENCE_PLURAL: u8 = 80;
/// Column named exactly like another table's primary key other than `id`, e.g. `codice_iso`.
const CONFIDENCE_SAME_KEY: u8 = 60;

/// Adds inferred relations to `schema.relations`, skipping columns already covered by a
/// declared foreign key.
pub fn infer_relations(schema: &mut Schema) {
    let declared: HashSet<(String, String)> = schema
        .relations
        .iter()
        .flat_map(|r| {
            r.from_columns
                .iter()
                .map(|c| (r.from_table.clone(), c.to_lowercase()))
        })
        .collect();

    let mut inferred = Vec::new();
    for table in schema.tables.iter().filter(|t| t.kind == TableKind::Table) {
        for column in &table.columns {
            let lower = column.name.to_lowercase();
            if declared.contains(&(table.id.clone(), lower.clone())) {
                continue;
            }
            // A table's own single-column key is never a reference.
            if table.primary_key.len() == 1 && table.primary_key[0].eq_ignore_ascii_case(&lower) {
                continue;
            }
            if let Some((target, confidence)) =
                best_target(schema, table, &lower, &column.data_type)
            {
                inferred.push(Relation {
                    from_table: table.id.clone(),
                    from_columns: vec![column.name.clone()],
                    to_table: target.id.clone(),
                    to_columns: target.primary_key.clone(),
                    source: RelationSource::Inferred,
                    confidence: Some(confidence),
                });
            }
        }
    }
    schema.relations.extend(inferred);
}

fn best_target<'s>(
    schema: &'s Schema,
    from: &Table,
    column: &str,
    data_type: &str,
) -> Option<(&'s Table, u8)> {
    let candidates = schema.tables.iter().filter(|t| {
        t.kind == TableKind::Table
            && t.primary_key.len() == 1
            && t.id != from.id
            && same_namespace(t, from)
            && compatible(key_type(t), data_type)
    });

    let mut best: Option<(&Table, u8)> = None;
    for target in candidates {
        let name = target.name.to_lowercase();
        let key = target.primary_key[0].to_lowercase();
        let confidence = stem(column).map_or(0, |stem| {
            if name == stem {
                CONFIDENCE_EXACT
            } else if plurals(stem).contains(&name) {
                CONFIDENCE_PLURAL
            } else {
                0
            }
        });
        let confidence = if confidence == 0 && key != "id" && key == column {
            CONFIDENCE_SAME_KEY
        } else {
            confidence
        };
        if confidence > best.map_or(0, |(_, c)| c) {
            best = Some((target, confidence));
        }
    }
    best
}

fn same_namespace(a: &Table, b: &Table) -> bool {
    match (&a.namespace, &b.namespace) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => true,
    }
}

fn key_type(table: &Table) -> &str {
    table
        .columns
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(&table.primary_key[0]))
        .map_or("", |c| c.data_type.as_str())
}

/// The table name a column refers to: `cliente_id`, `id_cliente`, `clienteId`, `cliente_fk`.
fn stem(column: &str) -> Option<&str> {
    for suffix in ["_id", "_fk", "id"] {
        if let Some(stem) = column.strip_suffix(suffix)
            && !stem.is_empty()
            && stem != column
        {
            return Some(stem.trim_end_matches('_'));
        }
    }
    column.strip_prefix("id_").filter(|s| !s.is_empty())
}

/// Plural forms to try, English and Italian. Only used to match existing table names, so a
/// wrong form costs nothing.
fn plurals(stem: &str) -> Vec<String> {
    let mut out = vec![format!("{stem}s"), format!("{stem}es")];
    if let Some(base) = stem.strip_suffix('y') {
        out.push(format!("{base}ies"));
    }
    let italian: &[(&str, &str)] = &[
        ("ca", "che"),
        ("ga", "ghe"),
        ("co", "chi"),
        ("go", "ghi"),
        ("io", "i"),
        ("o", "i"),
        ("a", "e"),
        ("e", "i"),
    ];
    for (singular, plural) in italian {
        if let Some(base) = stem.strip_suffix(singular) {
            out.push(format!("{base}{plural}"));
        }
    }
    out
}

#[derive(PartialEq, Eq)]
enum Family {
    Integer,
    Text,
    Real,
    Decimal,
    Other(String),
    Any,
}

/// Type family following SQLite's affinity rules, which also cover DuckDB's type names well
/// enough for this purpose.
fn family(data_type: &str) -> Family {
    let t = data_type.to_lowercase();
    if t.is_empty() {
        Family::Any
    } else if t.contains("int") {
        Family::Integer
    } else if ["char", "text", "clob", "string", "varchar"]
        .iter()
        .any(|k| t.contains(k))
    {
        Family::Text
    } else if ["real", "floa", "doub"].iter().any(|k| t.contains(k)) {
        Family::Real
    } else if ["dec", "numeric"].iter().any(|k| t.contains(k)) {
        Family::Decimal
    } else {
        Family::Other(t)
    }
}

fn compatible(a: &str, b: &str) -> bool {
    let (a, b) = (family(a), family(b));
    a == Family::Any || b == Family::Any || a == b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::Dialect;
    use crate::schema::{Column, RelationSource};

    fn table(name: &str, key: &str, columns: &[(&str, &str)]) -> Table {
        Table {
            id: name.into(),
            namespace: None,
            name: name.into(),
            kind: TableKind::Table,
            columns: columns
                .iter()
                .map(|(n, t)| Column {
                    name: (*n).into(),
                    data_type: (*t).into(),
                    nullable: true,
                })
                .collect(),
            primary_key: vec![key.into()],
            indexes: Vec::new(),
            estimated_rows: None,
            definition: None,
        }
    }

    fn schema(tables: Vec<Table>) -> Schema {
        Schema {
            dialect: Dialect::Sqlite,
            tables,
            relations: Vec::new(),
        }
    }

    fn found(schema: &Schema) -> Vec<(String, String, u8)> {
        schema
            .relations
            .iter()
            .map(|r| {
                (
                    format!("{}.{}", r.from_table, r.from_columns[0]),
                    r.to_table.clone(),
                    r.confidence.unwrap_or(0),
                )
            })
            .collect()
    }

    #[test]
    fn italian_and_english_conventions() {
        let mut s = schema(vec![
            table(
                "clienti",
                "id",
                &[("id", "INTEGER"), ("id_citta", "INTEGER")],
            ),
            table("citta", "id", &[("id", "INTEGER")]),
            table("categorie", "id", &[("id", "INTEGER")]),
            table(
                "prodotti",
                "id",
                &[("id", "INTEGER"), ("categoria_id", "INTEGER")],
            ),
            table("customers", "id", &[("id", "INT")]),
            table("orders", "id", &[("id", "INT"), ("customerId", "BIGINT")]),
        ]);
        infer_relations(&mut s);
        let mut f = found(&s);
        f.sort();
        assert_eq!(
            f,
            [
                ("clienti.id_citta".into(), "citta".into(), 90),
                ("orders.customerId".into(), "customers".into(), 80),
                ("prodotti.categoria_id".into(), "categorie".into(), 80),
            ]
        );
        assert!(
            s.relations
                .iter()
                .all(|r| r.source == RelationSource::Inferred)
        );
    }

    #[test]
    fn incompatible_types_and_declared_keys_are_skipped() {
        let mut s = schema(vec![
            table("users", "id", &[("id", "INTEGER")]),
            table("posts", "id", &[("id", "INTEGER"), ("user_id", "TEXT")]),
            table("likes", "id", &[("id", "INTEGER"), ("post_id", "INTEGER")]),
        ]);
        s.relations.push(Relation {
            from_table: "likes".into(),
            from_columns: vec!["post_id".into()],
            to_table: "posts".into(),
            to_columns: vec!["id".into()],
            source: RelationSource::Declared,
            confidence: None,
        });
        infer_relations(&mut s);
        assert_eq!(s.relations.len(), 1, "{:?}", s.relations);
    }

    #[test]
    fn shared_key_names_match() {
        let mut s = schema(vec![
            table("paesi", "codice_iso", &[("codice_iso", "CHAR(2)")]),
            table(
                "fornitori",
                "id",
                &[("id", "INTEGER"), ("codice_iso", "CHAR(2)")],
            ),
        ]);
        infer_relations(&mut s);
        assert_eq!(
            found(&s),
            [("fornitori.codice_iso".into(), "paesi".into(), 60)]
        );
    }

    #[test]
    fn stems() {
        assert_eq!(stem("cliente_id"), Some("cliente"));
        assert_eq!(stem("id_cliente"), Some("cliente"));
        assert_eq!(stem("customerid"), Some("customer"));
        assert_eq!(stem("id"), None);
        assert_eq!(stem("nome"), None);
    }
}
