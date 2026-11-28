//! Worked examples written from the open database, shown to the model as earlier turns of the
//! conversation before the real question.
//!
//! A small model copies patterns far better than it follows rules, and examples on its own tables
//! show it the exact names, quoting and dialect to use. Each example teaches one habit that
//! failed in the evaluation: comparing with a listed value, grouping by key and name (two
//! products can share a name), and averaging per item through a subquery.

use super::context::{quote, sql_name};
use super::facts::Facts;
use super::prompt::ReplyFormat;
use crate::schema::{Relation, RelationSource, Schema, Table, TableKind};

/// A question and the answer the model should give to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    pub question: String,
    pub tables: Vec<String>,
    pub plan: String,
    pub sql: String,
}

impl Example {
    /// The answer as the model must write it in `format`.
    #[must_use]
    pub fn reply(&self, format: ReplyFormat) -> String {
        let tables: Vec<&str> = self.tables.iter().map(String::as_str).collect();
        format.example(&tables, &self.plan, &self.sql)
    }
}

/// Up to three examples, built from `preferred` tables first so they look like the question at
/// hand, then from the rest of the schema.
#[must_use]
pub fn build(schema: &Schema, facts: &Facts, preferred: &[usize]) -> Vec<Example> {
    let order: Vec<&Table> = preferred
        .iter()
        .filter_map(|&i| schema.tables.get(i))
        .chain(
            schema
                .tables
                .iter()
                .enumerate()
                .filter(|(i, _)| !preferred.contains(i))
                .map(|(_, t)| t),
        )
        .filter(|t| t.kind == TableKind::Table)
        .collect();

    let mut examples = Vec::new();
    if let Some(example) = value_filter(schema, facts, &order) {
        examples.push(example);
    }
    if let Some((child, parent, relation, label)) = parent_child(schema, &order) {
        examples.push(count_per_parent(schema, child, parent, relation, label));
        examples.push(average_per_parent(schema, child, parent, relation));
    }
    examples
}

fn example(question: String, tables: &[&Table], plan: String, sql: String) -> Example {
    Example {
        question,
        tables: tables.iter().map(|t| t.name.clone()).collect(),
        plan,
        sql,
    }
}

/// "How many orders have channel 'web'?" on the first text code list found.
fn value_filter(schema: &Schema, facts: &Facts, order: &[&Table]) -> Option<Example> {
    for table in order {
        for column in &table.columns {
            let Some(column_facts) = facts.column(&table.id, &column.name) else {
                continue;
            };
            let Some(value) = column_facts
                .values
                .iter()
                .find(|v| v.starts_with('\''))
                .filter(|_| column_facts.complete && column_facts.values.len() >= 2)
            else {
                continue;
            };
            let name = sql_name(schema.dialect, table);
            let col = quote(schema.dialect, &column.name);
            return Some(example(
                format!("How many {} have {} {}?", table.name, column.name, value),
                &[table],
                format!(
                    "Count the rows of {} whose {} is {value}.",
                    table.name, column.name
                ),
                format!("SELECT COUNT(*) FROM {name} WHERE {col} = {value}"),
            ));
        }
    }
    None
}

/// A declared single-column relation whose parent has a readable label column.
fn parent_child<'a>(
    schema: &'a Schema,
    order: &[&'a Table],
) -> Option<(&'a Table, &'a Table, &'a Relation, &'a str)> {
    for child in order {
        for relation in schema.relations.iter().filter(|r| {
            r.from_table == child.id
                && r.from_columns.len() == 1
                && r.source != RelationSource::Inferred
        }) {
            let Some(parent) = schema.table(&relation.to_table) else {
                continue;
            };
            if parent.id == child.id {
                continue;
            }
            if let Some(label) = label_column(parent) {
                return Some((child, parent, relation, label));
            }
        }
    }
    None
}

/// The column a person would use to name a row: a name or title, else the first text column
/// that is not a key.
fn label_column(table: &Table) -> Option<&str> {
    let not_key = |name: &str| !table.primary_key.iter().any(|k| k == name);
    table
        .columns
        .iter()
        .find(|c| {
            let lower = c.name.to_lowercase();
            not_key(&c.name)
                && [
                    "nome",
                    "name",
                    "titolo",
                    "title",
                    "descrizione",
                    "description",
                    "label",
                ]
                .contains(&lower.as_str())
        })
        .or_else(|| {
            table.columns.iter().find(|c| {
                let kind = c.data_type.to_lowercase();
                not_key(&c.name)
                    && (kind.contains("char") || kind.contains("text") || kind.contains("string"))
            })
        })
        .map(|c| c.name.as_str())
}

fn count_per_parent(
    schema: &Schema,
    child: &Table,
    parent: &Table,
    relation: &Relation,
    label: &str,
) -> Example {
    let d = schema.dialect;
    let fk = quote(d, &relation.from_columns[0]);
    let pk = quote(d, &relation.to_columns[0]);
    let label_sql = quote(d, label);
    example(
        format!(
            "How many {} are there for each {}?",
            child.name, parent.name
        ),
        &[child, parent],
        format!(
            "Join {} to {}, count per {}; group by its key too, since two rows can share a {label}.",
            child.name, parent.name, parent.name
        ),
        format!(
            "SELECT p.{label_sql}, COUNT(*) AS n FROM {} c JOIN {} p ON c.{fk} = p.{pk} GROUP BY p.{pk}, p.{label_sql} ORDER BY n DESC",
            sql_name(d, child),
            sql_name(d, parent)
        ),
    )
}

fn average_per_parent(
    schema: &Schema,
    child: &Table,
    parent: &Table,
    relation: &Relation,
) -> Example {
    let d = schema.dialect;
    let fk = quote(d, &relation.from_columns[0]);
    example(
        format!(
            "On average, how many {} does each {} have?",
            child.name, parent.name
        ),
        &[child],
        format!(
            "Count {} per {} in a subquery, then average the counts.",
            child.name, parent.name
        ),
        format!(
            "SELECT AVG(n) FROM (SELECT c.{fk}, COUNT(*) AS n FROM {} c GROUP BY c.{fk}) AS counts",
            sql_name(d, child)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::facts::ColumnFacts;
    use crate::assistant::prompt::parse_reply;
    use crate::connect::Database;
    use crate::guard::{GuardContext, guard};
    use crate::test_support::{SHOP_SQL, sqlite_fixture};

    #[tokio::test]
    async fn examples_use_real_names_and_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(dir.path(), SHOP_SQL).await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = crate::schema::introspect(&db).await.unwrap();
        let mut facts = Facts::default();
        facts.insert(
            "customers",
            "email",
            ColumnFacts {
                values: vec!["'a@example.com'".into(), "'b@example.com'".into()],
                complete: true,
                exhaustive: true,
                example: None,
            },
        );

        let examples = build(&schema, &facts, &[]);
        assert_eq!(examples.len(), 3, "{examples:?}");
        assert!(examples[0].question.contains("customers"), "{examples:?}");
        assert!(
            examples[1].sql.contains("GROUP BY p.id, p.name"),
            "{examples:?}"
        );
        assert!(
            examples[2].sql.contains("AVG(n) FROM (SELECT"),
            "{examples:?}"
        );
        assert!(
            examples[0]
                .reply(ReplyFormat::Json)
                .starts_with(r#"{"tables":["#),
            "{examples:?}"
        );
        for example in &examples {
            let parsed = parse_reply(&example.reply(ReplyFormat::Json)).unwrap();
            assert_eq!(example.reply(ReplyFormat::Sql), parsed.sql);
            let checked = guard(
                &parsed.sql,
                &GuardContext {
                    dialect: schema.dialect,
                    max_rows: 10,
                },
            );
            assert!(checked.is_ok(), "{}: {checked:?}", parsed.sql);
            let footprint = crate::analyze::analyze(&parsed.sql, &schema);
            assert!(
                footprint.diagnostics.is_empty(),
                "{:?}",
                footprint.diagnostics
            );
        }
    }

    #[test]
    fn a_schema_without_relations_or_values_gets_no_examples() {
        let schema = Schema {
            dialect: crate::dialect::Dialect::Sqlite,
            tables: Vec::new(),
            relations: Vec::new(),
        };
        assert_eq!(build(&schema, &Facts::default(), &[]).len(), 0);
    }
}
