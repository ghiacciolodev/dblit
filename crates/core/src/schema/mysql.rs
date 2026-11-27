//! MySQL catalog for the connected database, from `information_schema`.
//!
//! Values are cast to text in SQL: `information_schema` columns change type and collation between
//! MySQL and MariaDB versions, and the driver decodes strictly.

use std::collections::HashMap;

use sqlx::Row;
use sqlx::mysql::MySqlPool;

use super::{Column, Index, IntrospectError, Relation, RelationSource, Schema, Table, TableKind};
use crate::dialect::Dialect;

struct Catalog {
    tables: Vec<Table>,
    index_of: HashMap<String, usize>,
}

impl Catalog {
    /// MySQL table names are case-insensitive on most installations; `information_schema` can
    /// report them in a different case than they were created with.
    fn get(&self, name: &str) -> Option<usize> {
        self.index_of.get(&name.to_lowercase()).copied()
    }
}

pub(super) async fn introspect(pool: &MySqlPool) -> Result<Schema, IntrospectError> {
    let mut catalog = read_objects(pool).await?;
    read_columns(pool, &mut catalog).await?;
    read_primary_keys(pool, &mut catalog).await?;
    let relations = read_foreign_keys(pool, &catalog).await?;
    read_indexes(pool, &mut catalog).await?;
    Ok(Schema {
        dialect: Dialect::Mysql,
        tables: catalog.tables,
        relations,
    })
}

async fn read_objects(pool: &MySqlPool) -> Result<Catalog, IntrospectError> {
    let rows = sqlx::query(
        // VIEW_DEFINITION is empty when the user lacks SHOW VIEW; the view is still listed.
        "SELECT CAST(t.TABLE_NAME AS CHAR), CAST(t.TABLE_TYPE AS CHAR), CAST(t.TABLE_ROWS AS SIGNED),
                CAST(v.VIEW_DEFINITION AS CHAR)
         FROM information_schema.TABLES t
         LEFT JOIN information_schema.VIEWS v
           ON v.TABLE_SCHEMA = t.TABLE_SCHEMA AND v.TABLE_NAME = t.TABLE_NAME
         WHERE t.TABLE_SCHEMA = DATABASE() ORDER BY t.TABLE_NAME",
    )
    .fetch_all(pool)
    .await?;
    let mut catalog = Catalog {
        tables: Vec::with_capacity(rows.len()),
        index_of: HashMap::new(),
    };
    for row in rows {
        let name: String = row.try_get(0)?;
        let kind: String = row.try_get(1)?;
        let estimate: Option<i64> = row.try_get(2)?;
        let definition: Option<String> = row.try_get(3)?;
        catalog
            .index_of
            .insert(name.to_lowercase(), catalog.tables.len());
        catalog.tables.push(Table {
            id: name.clone(),
            namespace: None,
            name,
            kind: if kind == "VIEW" {
                TableKind::View
            } else {
                TableKind::Table
            },
            columns: Vec::new(),
            primary_key: Vec::new(),
            indexes: Vec::new(),
            #[allow(clippy::cast_precision_loss)] // An estimate: precision is not the point.
            estimated_rows: estimate.map(|n| n as f64),
            definition: definition
                .filter(|sql| !sql.trim().is_empty())
                .map(|sql| super::view_body(&sql)),
        });
    }
    Ok(catalog)
}

async fn read_columns(pool: &MySqlPool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let rows = sqlx::query(
        "SELECT CAST(TABLE_NAME AS CHAR), CAST(COLUMN_NAME AS CHAR), CAST(COLUMN_TYPE AS CHAR),
                IS_NULLABLE = 'YES'
         FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE()
         ORDER BY TABLE_NAME, ORDINAL_POSITION",
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(i) = catalog.get(&row.try_get::<String, _>(0)?) else {
            continue;
        };
        catalog.tables[i].columns.push(Column {
            name: row.try_get(1)?,
            data_type: row.try_get(2)?,
            nullable: row.try_get::<i64, _>(3)? != 0,
        });
    }
    Ok(())
}

async fn read_primary_keys(pool: &MySqlPool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let rows = sqlx::query(
        "SELECT CAST(TABLE_NAME AS CHAR), CAST(COLUMN_NAME AS CHAR)
         FROM information_schema.KEY_COLUMN_USAGE
         WHERE TABLE_SCHEMA = DATABASE() AND CONSTRAINT_NAME = 'PRIMARY'
         ORDER BY TABLE_NAME, ORDINAL_POSITION",
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        if let Some(i) = catalog.get(&row.try_get::<String, _>(0)?) {
            catalog.tables[i].primary_key.push(row.try_get(1)?);
        }
    }
    Ok(())
}

async fn read_foreign_keys(
    pool: &MySqlPool,
    catalog: &Catalog,
) -> Result<Vec<Relation>, IntrospectError> {
    // Keys into other databases are skipped: only this database is introspected.
    let rows = sqlx::query(
        "SELECT CAST(TABLE_NAME AS CHAR), CAST(CONSTRAINT_NAME AS CHAR), CAST(COLUMN_NAME AS CHAR),
                CAST(REFERENCED_TABLE_NAME AS CHAR), CAST(REFERENCED_COLUMN_NAME AS CHAR)
         FROM information_schema.KEY_COLUMN_USAGE
         WHERE TABLE_SCHEMA = DATABASE() AND REFERENCED_TABLE_SCHEMA = DATABASE()
           AND REFERENCED_TABLE_NAME IS NOT NULL
         ORDER BY TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION",
    )
    .fetch_all(pool)
    .await?;
    let mut relations: Vec<Relation> = Vec::new();
    let mut current: Option<(String, String)> = None;
    for row in rows {
        let table: String = row.try_get(0)?;
        let constraint: String = row.try_get(1)?;
        let target: String = row.try_get(3)?;
        let (Some(from), Some(to)) = (catalog.get(&table), catalog.get(&target)) else {
            continue;
        };
        // Composite keys span several rows sharing (table, constraint).
        let key = (table, constraint);
        if current.as_ref() != Some(&key) {
            relations.push(Relation {
                from_table: catalog.tables[from].id.clone(),
                from_columns: Vec::new(),
                to_table: catalog.tables[to].id.clone(),
                to_columns: Vec::new(),
                source: RelationSource::Declared,
                confidence: None,
            });
            current = Some(key);
        }
        if let Some(relation) = relations.last_mut() {
            relation.from_columns.push(row.try_get(2)?);
            relation.to_columns.push(row.try_get(4)?);
        }
    }
    Ok(relations)
}

async fn read_indexes(pool: &MySqlPool, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let rows = sqlx::query(
        "SELECT CAST(TABLE_NAME AS CHAR), CAST(INDEX_NAME AS CHAR), NON_UNIQUE = 0,
                CAST(COLUMN_NAME AS CHAR)
         FROM information_schema.STATISTICS
         WHERE TABLE_SCHEMA = DATABASE() AND INDEX_NAME <> 'PRIMARY'
         ORDER BY TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX",
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(i) = catalog.get(&row.try_get::<String, _>(0)?) else {
            continue;
        };
        let name: String = row.try_get(1)?;
        // Functional index parts have no column name.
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
