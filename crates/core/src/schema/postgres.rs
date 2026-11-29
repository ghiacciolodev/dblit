//! Postgres catalog, read from `pg_catalog` with one query per kind of object.

use std::collections::HashMap;

use sqlx::Row;
use sqlx::postgres::PgPool;

use super::{
    Column, Index, IntrospectError, Relation, RelationSource, Schema, Table, TableKind, table_id,
};
use crate::dialect::Dialect;

/// Schemas the user can see, without the system ones and other sessions' temporary schemas.
const USER_SCHEMAS: &str = "n.nspname NOT IN ('pg_catalog', 'information_schema') \
     AND n.nspname NOT LIKE 'pg\\_%' AND has_schema_privilege(n.oid, 'USAGE')";

struct Catalog {
    tables: Vec<Table>,
    index_of: HashMap<(String, String), usize>,
}

impl Catalog {
    fn get(&self, namespace: &str, name: &str) -> Option<usize> {
        self.index_of
            .get(&(namespace.to_owned(), name.to_owned()))
            .copied()
    }
}

pub(super) async fn introspect(pool: &PgPool) -> Result<Schema, IntrospectError> {
    let mut catalog = read_objects(pool).await?;
    read_columns(pool, &mut catalog).await?;
    let relations = read_constraints(pool, &mut catalog).await?;
    read_indexes(pool, &mut catalog).await?;
    Ok(Schema {
        dialect: Dialect::Postgres,
        tables: catalog.tables,
        relations,
    })
}

/// SQLSTATE for a permission the user does not have.
const INSUFFICIENT_PRIVILEGE: &str = "42501";

fn objects_query(with_definitions: bool) -> String {
    let definition = if with_definitions {
        "CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid) END"
    } else {
        "NULL::text"
    };
    // Partitions are left out: the parent table stands for all of them, as in queries.
    format!(
        "SELECT n.nspname, c.relname, c.relkind::text, c.reltuples::float8, {definition}
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND NOT c.relispartition AND {USER_SCHEMAS}
         ORDER BY 1, 2"
    )
}

async fn read_objects(pool: &PgPool) -> Result<Catalog, IntrospectError> {
    let rows = match sqlx::query(sqlx::AssertSqlSafe(objects_query(true)))
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        // pg_get_viewdef reads pg_rewrite, which some servers keep from their read-only users
        // (public databases do). The views' text only helps the assistant; the schema opens
        // without it rather than not at all.
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some(INSUFFICIENT_PRIVILEGE) => {
            sqlx::query(sqlx::AssertSqlSafe(objects_query(false)))
                .fetch_all(pool)
                .await?
        }
        Err(e) => return Err(e.into()),
    };
    let mut catalog = Catalog {
        tables: Vec::with_capacity(rows.len()),
        index_of: HashMap::new(),
    };
    for row in rows {
        let namespace: String = row.try_get(0)?;
        let name: String = row.try_get(1)?;
        let kind: String = row.try_get(2)?;
        // -1 means "never analysed"; 0 is a real estimate only after ANALYZE.
        let estimate: f64 = row.try_get(3)?;
        let definition: Option<String> = row.try_get(4)?;
        catalog
            .index_of
            .insert((namespace.clone(), name.clone()), catalog.tables.len());
        catalog.tables.push(Table {
            id: table_id(Some(&namespace), &name),
            namespace: Some(namespace),
            name,
            kind: if matches!(kind.as_str(), "v" | "m") {
                TableKind::View
            } else {
                TableKind::Table
            },
            columns: Vec::new(),
            primary_key: Vec::new(),
            indexes: Vec::new(),
            estimated_rows: (estimate >= 0.0).then_some(estimate),
            definition: definition.map(|sql| super::view_body(&sql)),
        });
    }
    Ok(catalog)
}

async fn read_columns(pool: &PgPool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT n.nspname, c.relname, a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull
         FROM pg_attribute a
         JOIN pg_class c ON c.oid = a.attrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE a.attnum > 0 AND NOT a.attisdropped
           AND c.relkind IN ('r', 'p', 'v', 'm', 'f') AND NOT c.relispartition AND {USER_SCHEMAS}
         ORDER BY 1, 2, a.attnum"
    )))
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(i) = catalog.get(row.try_get(0)?, row.try_get(1)?) else {
            continue;
        };
        catalog.tables[i].columns.push(Column {
            name: row.try_get(2)?,
            data_type: row.try_get(3)?,
            nullable: row.try_get(4)?,
        });
    }
    Ok(())
}

/// Column names of a constraint or index, in key order.
const KEY_COLUMNS: &str = "ARRAY(
    SELECT a.attname FROM unnest({keys}) WITH ORDINALITY k(attnum, ord)
    JOIN pg_attribute a ON a.attrelid = {rel} AND a.attnum = k.attnum
    ORDER BY k.ord
)::text[]";

fn key_columns(keys: &str, rel: &str) -> String {
    KEY_COLUMNS.replace("{keys}", keys).replace("{rel}", rel)
}

async fn read_constraints(
    pool: &PgPool,
    catalog: &mut Catalog,
) -> Result<Vec<Relation>, IntrospectError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT n.nspname, c.relname, con.contype::text, {from_columns},
                fn.nspname, fc.relname, {to_columns}
         FROM pg_constraint con
         JOIN pg_class c ON c.oid = con.conrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_class fc ON fc.oid = con.confrelid
         LEFT JOIN pg_namespace fn ON fn.oid = fc.relnamespace
         WHERE con.contype IN ('p', 'f') AND {USER_SCHEMAS}
         ORDER BY 1, 2, con.conname",
        from_columns = key_columns("con.conkey", "con.conrelid"),
        to_columns = key_columns("con.confkey", "con.confrelid"),
    )))
    .fetch_all(pool)
    .await?;

    let mut relations = Vec::new();
    for row in rows {
        let Some(i) = catalog.get(row.try_get(0)?, row.try_get(1)?) else {
            continue;
        };
        let kind: String = row.try_get(2)?;
        let columns: Vec<String> = row.try_get(3)?;
        if kind == "p" {
            catalog.tables[i].primary_key = columns;
            continue;
        }
        let target_ns: Option<String> = row.try_get(4)?;
        let target: Option<String> = row.try_get(5)?;
        let (Some(target_ns), Some(target)) = (target_ns, target) else {
            continue;
        };
        // A key pointing into a schema the user cannot see cannot be drawn.
        let Some(to) = catalog.get(&target_ns, &target) else {
            continue;
        };
        relations.push(Relation {
            from_table: catalog.tables[i].id.clone(),
            from_columns: columns,
            to_table: catalog.tables[to].id.clone(),
            to_columns: row.try_get(6)?,
            source: RelationSource::Declared,
            confidence: None,
        });
    }
    Ok(relations)
}

async fn read_indexes(pool: &PgPool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT n.nspname, t.relname, i.relname, ix.indisunique, {columns}
         FROM pg_index ix
         JOIN pg_class t ON t.oid = ix.indrelid
         JOIN pg_class i ON i.oid = ix.indexrelid
         JOIN pg_namespace n ON n.oid = t.relnamespace
         WHERE NOT ix.indisprimary AND {USER_SCHEMAS}
         ORDER BY 1, 2, 3",
        columns = key_columns("ix.indkey::int2[]", "ix.indrelid"),
    )))
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(i) = catalog.get(row.try_get(0)?, row.try_get(1)?) else {
            continue;
        };
        catalog.tables[i].indexes.push(Index {
            name: row.try_get(2)?,
            unique: row.try_get(3)?,
            // Expression parts have attnum 0 and drop out of the join.
            columns: row.try_get(4)?,
        });
    }
    Ok(())
}
