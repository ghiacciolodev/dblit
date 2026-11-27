//! SQLite catalog. The `pragma_*` table-valued functions let one query cover every table, instead
//! of one PRAGMA call per table.

use std::collections::HashMap;

use sqlx::Row;
use sqlx::sqlite::SqlitePool;

use super::{Column, Index, IntrospectError, Relation, RelationSource, Schema, Table, TableKind};
use crate::dialect::Dialect;

/// Tables being built, with a case-insensitive lookup: SQLite matches names regardless of case,
/// so pragma output and foreign key targets may not use the declared spelling.
struct Catalog {
    tables: Vec<Table>,
    index_of: HashMap<String, usize>,
}

impl Catalog {
    fn get(&self, name: &str) -> Option<usize> {
        self.index_of.get(&name.to_lowercase()).copied()
    }
}

pub(super) async fn introspect(pool: &SqlitePool) -> Result<Schema, IntrospectError> {
    let mut catalog = read_objects(pool).await?;
    read_columns(pool, &mut catalog).await?;
    read_indexes(pool, &mut catalog).await?;
    let relations = read_foreign_keys(pool, &catalog).await?;
    read_row_estimates(pool, &mut catalog).await?;

    Ok(Schema {
        dialect: Dialect::Sqlite,
        tables: catalog.tables,
        relations,
    })
}

async fn read_objects(pool: &SqlitePool) -> Result<Catalog, IntrospectError> {
    // sqlite_% names are SQLite's own tables (sequences, statistics).
    let rows = sqlx::query(
        "SELECT m.name, m.type, m.sql FROM sqlite_schema m \
         WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
         ORDER BY m.name",
    )
    .fetch_all(pool)
    .await?;

    let mut catalog = Catalog {
        tables: Vec::with_capacity(rows.len()),
        index_of: HashMap::new(),
    };
    for row in rows {
        let name: String = row.try_get(0)?;
        let kind = if row.try_get::<String, _>(1)? == "view" {
            TableKind::View
        } else {
            TableKind::Table
        };
        let definition = if kind == TableKind::View {
            row.try_get::<Option<String>, _>(2)?
                .map(|sql| super::view_body(&sql))
        } else {
            None
        };
        catalog
            .index_of
            .insert(name.to_lowercase(), catalog.tables.len());
        catalog.tables.push(Table {
            id: name.clone(),
            namespace: None,
            name,
            kind,
            columns: Vec::new(),
            primary_key: Vec::new(),
            indexes: Vec::new(),
            estimated_rows: None,
            definition,
        });
    }
    Ok(catalog)
}

async fn read_columns(pool: &SqlitePool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let rows = sqlx::query(
        "SELECT m.name, p.name, p.type, p.\"notnull\", p.pk \
         FROM sqlite_schema m JOIN pragma_table_info(m.name) p \
         WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
         ORDER BY m.name, p.cid",
    )
    .fetch_all(pool)
    .await?;

    let mut pk_positions: HashMap<usize, Vec<(i64, String)>> = HashMap::new();
    for row in rows {
        let Some(i) = catalog.get(&row.try_get::<String, _>(0)?) else {
            continue;
        };
        let name: String = row.try_get(1)?;
        // pk is the 1-based position inside the primary key, 0 for other columns.
        let pk_position: i64 = row.try_get(4)?;
        if pk_position > 0 {
            pk_positions
                .entry(i)
                .or_default()
                .push((pk_position, name.clone()));
        }
        catalog.tables[i].columns.push(Column {
            name,
            data_type: row.try_get(2)?,
            // SQLite allows NULL in non-integer primary keys unless declared NOT NULL, but a
            // key column holding NULL is a data bug; showing it as required matches intent.
            nullable: row.try_get::<i64, _>(3)? == 0 && pk_position == 0,
        });
    }
    for (i, mut keys) in pk_positions {
        keys.sort_by_key(|(position, _)| *position);
        catalog.tables[i].primary_key = keys.into_iter().map(|(_, name)| name).collect();
    }
    Ok(())
}

async fn read_indexes(pool: &SqlitePool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    // origin 'pk' indexes duplicate the primary key, which is already shown.
    let rows = sqlx::query(
        "SELECT m.name, il.name, il.\"unique\", ii.name \
         FROM sqlite_schema m \
         JOIN pragma_index_list(m.name) il \
         JOIN pragma_index_info(il.name) ii \
         WHERE m.type = 'table' AND il.origin <> 'pk' \
         ORDER BY m.name, il.name, ii.seqno",
    )
    .fetch_all(pool)
    .await?;

    for row in rows {
        let Some(i) = catalog.get(&row.try_get::<String, _>(0)?) else {
            continue;
        };
        let name: String = row.try_get(1)?;
        // Expression indexes have no column name; they are listed without columns.
        let column: Option<String> = row.try_get(3)?;
        let indexes = &mut catalog.tables[i].indexes;
        if indexes.last().is_none_or(|ix| ix.name != name) {
            indexes.push(Index {
                name,
                unique: row.try_get::<i64, _>(2)? != 0,
                columns: Vec::new(),
            });
        }
        if let (Some(ix), Some(column)) = (indexes.last_mut(), column) {
            ix.columns.push(column);
        }
    }
    Ok(())
}

async fn read_foreign_keys(
    pool: &SqlitePool,
    catalog: &Catalog,
) -> Result<Vec<Relation>, IntrospectError> {
    let rows = sqlx::query(
        "SELECT m.name, f.id, f.\"table\", f.\"from\", f.\"to\" \
         FROM sqlite_schema m JOIN pragma_foreign_key_list(m.name) f \
         WHERE m.type = 'table' ORDER BY m.name, f.id, f.seq",
    )
    .fetch_all(pool)
    .await?;

    let mut relations: Vec<Relation> = Vec::new();
    // Composite keys span several rows sharing (table, id).
    let mut current: Option<(String, i64)> = None;
    for row in rows {
        let table: String = row.try_get(0)?;
        let id: i64 = row.try_get(1)?;
        let target: String = row.try_get(2)?;
        let from: String = row.try_get(3)?;
        let to: Option<String> = row.try_get(4)?;

        let (Some(from_i), Some(to_i)) = (catalog.get(&table), catalog.get(&target)) else {
            // A key pointing to a missing table is legal in SQLite; it cannot be drawn.
            continue;
        };
        let key = (table, id);
        if current.as_ref() != Some(&key) {
            relations.push(Relation {
                from_table: catalog.tables[from_i].id.clone(),
                from_columns: Vec::new(),
                to_table: catalog.tables[to_i].id.clone(),
                to_columns: Vec::new(),
                source: RelationSource::Declared,
                confidence: None,
            });
            current = Some(key);
        }
        if let Some(relation) = relations.last_mut() {
            relation.from_columns.push(from);
            if let Some(to) = to {
                relation.to_columns.push(to);
            }
        }
    }

    // `REFERENCES t` without columns points at t's primary key.
    for relation in &mut relations {
        if relation.to_columns.is_empty()
            && let Some(target) = catalog.tables.iter().find(|t| t.id == relation.to_table)
        {
            relation.to_columns.clone_from(&target.primary_key);
        }
    }
    Ok(relations)
}

/// SQLite keeps row counts only after `ANALYZE`, in `sqlite_stat1`. The first number of `stat`
/// is the row count of the table.
async fn read_row_estimates(
    pool: &SqlitePool,
    catalog: &mut Catalog,
) -> Result<(), IntrospectError> {
    let has_stats: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sqlite_stat1'",
    )
    .fetch_optional(pool)
    .await?;
    if has_stats.is_none() {
        return Ok(());
    }
    let rows = sqlx::query("SELECT tbl, stat FROM sqlite_stat1")
        .fetch_all(pool)
        .await?;
    for row in rows {
        let table: String = row.try_get(0)?;
        let stat: Option<String> = row.try_get(1)?;
        let count = stat
            .as_deref()
            .and_then(|s| s.split_whitespace().next())
            .and_then(|n| n.parse::<f64>().ok());
        if let (Some(i), Some(count)) = (catalog.get(&table), count) {
            let current = catalog.tables[i].estimated_rows.unwrap_or(0.0);
            catalog.tables[i].estimated_rows = Some(current.max(count));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::connect::Database;
    use crate::schema::{TableKind, introspect};
    use crate::test_support::{SHOP_SQL, sqlite_fixture};

    #[tokio::test]
    async fn reads_tables_keys_indexes_and_relations() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(dir.path(), SHOP_SQL).await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = introspect(&db).await.unwrap();

        let ids: Vec<_> = schema.tables.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["big_orders", "customers", "order_lines", "orders"]);
        assert_eq!(schema.table("big_orders").unwrap().kind, TableKind::View);
        assert_eq!(
            schema.table("big_orders").unwrap().definition.as_deref(),
            Some("SELECT * FROM orders WHERE status = 1")
        );
        assert_eq!(schema.table("orders").unwrap().definition, None);

        let lines = schema.table("order_lines").unwrap();
        assert_eq!(lines.primary_key, ["order_id", "line_no"]);
        let customers = schema.table("customers").unwrap();
        assert!(!customers.columns[1].nullable, "name is NOT NULL");
        assert!(customers.columns[2].nullable, "email is nullable");

        let orders = schema.table("orders").unwrap();
        assert_eq!(orders.indexes.len(), 1);
        assert_eq!(orders.indexes[0].columns, ["customer_id"]);

        assert_eq!(schema.relations.len(), 2);
        let to_customers = schema
            .relations
            .iter()
            .find(|r| r.from_table == "orders")
            .unwrap();
        assert_eq!(to_customers.to_table, "customers");
        assert_eq!(to_customers.from_columns, ["customer_id"]);
        assert_eq!(to_customers.to_columns, ["id"]);
    }

    #[tokio::test]
    async fn implicit_reference_targets_the_primary_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(
            dir.path(),
            "CREATE TABLE a (code TEXT PRIMARY KEY);
             CREATE TABLE b (a_code TEXT REFERENCES a);",
        )
        .await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = introspect(&db).await.unwrap();
        assert_eq!(schema.relations[0].to_columns, ["code"]);
    }

    #[tokio::test]
    async fn row_estimates_come_from_analyze() {
        let dir = tempfile::tempdir().unwrap();
        let path = sqlite_fixture(
            dir.path(),
            "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
             CREATE INDEX t_v ON t (v);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30)
             INSERT INTO t (v) SELECT 'x' || i FROM n;
             ANALYZE;",
        )
        .await;
        let db = Database::open_file(&path).await.unwrap();
        let schema = introspect(&db).await.unwrap();
        assert_eq!(schema.table("t").unwrap().estimated_rows, Some(30.0));
    }
}
