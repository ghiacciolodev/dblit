//! `DuckDB` catalog, read through the `duckdb_*()` table functions.

use std::collections::HashMap;
use std::sync::Mutex;

use duckdb::Connection;

use super::{
    Column, Index, IntrospectError, Relation, RelationSource, Schema, Table, TableKind, table_id,
};
use crate::dialect::Dialect;

/// Separator for list columns flattened to text: a control character cannot appear in a name
/// typed by a person, so splitting on it is safe.
const SEP: char = '\u{1f}';

/// Tables being built, keyed by lower-case (namespace, name) because `DuckDB` folds identifiers.
struct Catalog {
    tables: Vec<Table>,
    index_of: HashMap<(String, String), usize>,
}

impl Catalog {
    fn get(&self, namespace: &str, name: &str) -> Option<usize> {
        self.index_of.get(&key(namespace, name)).copied()
    }
}

pub(super) fn introspect(conn: &Mutex<Connection>) -> Result<Schema, IntrospectError> {
    let conn = conn.lock().map_err(|_| IntrospectError::Interrupted)?;
    let mut catalog = read_objects(&conn)?;
    read_columns(&conn, &mut catalog)?;
    let relations = read_constraints(&conn, &mut catalog)?;
    read_indexes(&conn, &mut catalog)?;

    Ok(Schema {
        dialect: Dialect::Duckdb,
        tables: catalog.tables,
        relations,
    })
}

fn read_objects(conn: &Connection) -> Result<Catalog, IntrospectError> {
    let mut stmt = conn.prepare(
        "SELECT schema_name, table_name, 'table', estimated_size, NULL
         FROM duckdb_tables() WHERE NOT internal AND NOT temporary
         UNION ALL
         SELECT schema_name, view_name, 'view', NULL, sql
         FROM duckdb_views() WHERE NOT internal AND NOT temporary
         ORDER BY 1, 2",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<i64>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;

    let mut catalog = Catalog {
        tables: Vec::new(),
        index_of: HashMap::new(),
    };
    for row in rows {
        let (namespace, name, kind, estimate, sql) = row?;
        catalog
            .index_of
            .insert(key(&namespace, &name), catalog.tables.len());
        catalog.tables.push(Table {
            id: table_id(Some(&namespace), &name),
            namespace: Some(namespace),
            name,
            kind: if kind == "view" {
                TableKind::View
            } else {
                TableKind::Table
            },
            columns: Vec::new(),
            primary_key: Vec::new(),
            indexes: Vec::new(),
            #[allow(clippy::cast_precision_loss)] // An estimate: precision is not the point.
            estimated_rows: estimate.map(|n| n as f64),
            definition: sql.map(|sql| super::view_body(&sql)),
        });
    }
    Ok(catalog)
}

fn read_columns(conn: &Connection, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let mut stmt = conn.prepare(
        "SELECT schema_name, table_name, column_name, data_type, is_nullable
         FROM duckdb_columns() WHERE NOT internal
         ORDER BY schema_name, table_name, column_index",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            Column {
                name: row.get(2)?,
                data_type: row.get(3)?,
                nullable: row.get(4)?,
            },
        ))
    })?;
    for row in rows {
        let (namespace, table, column) = row?;
        if let Some(i) = catalog.get(&namespace, &table) {
            catalog.tables[i].columns.push(column);
        }
    }
    Ok(())
}

/// Primary keys go onto their tables; foreign keys come back as relations.
fn read_constraints(
    conn: &Connection,
    catalog: &mut Catalog,
) -> Result<Vec<Relation>, IntrospectError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT schema_name, table_name, constraint_type,
                array_to_string(constraint_column_names, chr({sep})),
                referenced_table,
                array_to_string(referenced_column_names, chr({sep}))
         FROM duckdb_constraints()
         WHERE constraint_type IN ('PRIMARY KEY', 'FOREIGN KEY')
         ORDER BY schema_name, table_name, constraint_index",
        sep = u32::from(SEP)
    ))?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;

    let mut relations: Vec<Relation> = Vec::new();
    for row in rows {
        let (namespace, table, kind, columns, target, target_columns) = row?;
        let Some(i) = catalog.get(&namespace, &table) else {
            continue;
        };
        let columns = split(columns.as_deref());
        if kind == "PRIMARY KEY" {
            catalog.tables[i].primary_key = columns;
            continue;
        }
        // DuckDB foreign keys always point inside the same schema.
        let Some(to) = target
            .as_deref()
            .and_then(|target| catalog.get(&namespace, target))
        else {
            continue;
        };
        let relation = Relation {
            from_table: catalog.tables[i].id.clone(),
            from_columns: columns,
            to_table: catalog.tables[to].id.clone(),
            to_columns: split(target_columns.as_deref()),
            source: RelationSource::Declared,
            confidence: None,
        };
        // Some versions list a key on both tables it connects.
        if !relations.contains(&relation) {
            relations.push(relation);
        }
    }
    Ok(relations)
}

fn read_indexes(conn: &Connection, catalog: &mut Catalog) -> Result<(), IntrospectError> {
    let mut stmt = conn.prepare(
        "SELECT schema_name, table_name, index_name, is_unique, CAST(expressions AS VARCHAR)
         FROM duckdb_indexes()
         ORDER BY schema_name, table_name, index_name",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    for row in rows {
        let (namespace, table, name, unique, expressions) = row?;
        if let Some(i) = catalog.get(&namespace, &table) {
            catalog.tables[i].indexes.push(Index {
                name,
                unique,
                columns: parse_expressions(expressions.as_deref()),
            });
        }
    }
    Ok(())
}

fn key(namespace: &str, name: &str) -> (String, String) {
    (namespace.to_lowercase(), name.to_lowercase())
}

fn split(list: Option<&str>) -> Vec<String> {
    list.filter(|s| !s.is_empty())
        .map_or_else(Vec::new, |s| s.split(SEP).map(str::to_owned).collect())
}

/// `duckdb_indexes()` reports expressions as text such as `[customer_id, "Order Date"]`. Only
/// plain column references are kept; an expression index shows no columns.
fn parse_expressions(text: Option<&str>) -> Vec<String> {
    let Some(inner) = text
        .map(str::trim)
        .and_then(|t| t.strip_prefix('['))
        .and_then(|t| t.strip_suffix(']'))
    else {
        return Vec::new();
    };
    inner
        .split(',')
        .map(|part| part.trim().trim_matches('\'').trim_matches('"'))
        .filter(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::connect::Database;
    use crate::schema::{TableKind, introspect};
    use crate::test_support::{SHOP_SQL, duckdb_fixture};

    #[tokio::test]
    async fn reads_tables_keys_and_relations() {
        let dir = tempfile::tempdir().unwrap();
        let path = duckdb_fixture(dir.path(), SHOP_SQL);
        let db = Database::open_file(&path).await.unwrap();
        let schema = introspect(&db).await.unwrap();

        let ids: Vec<_> = schema.tables.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "main.big_orders",
                "main.customers",
                "main.order_lines",
                "main.orders"
            ]
        );
        assert_eq!(
            schema.table("main.big_orders").unwrap().kind,
            TableKind::View
        );
        // DuckDB rewrites the text it stores; the filter is what matters.
        let definition = schema
            .table("main.big_orders")
            .unwrap()
            .definition
            .clone()
            .unwrap();
        assert!(
            definition.to_lowercase().contains("status = 1"),
            "{definition}"
        );
        assert!(
            !definition.to_uppercase().starts_with("CREATE"),
            "{definition}"
        );
        assert_eq!(
            schema.table("main.order_lines").unwrap().primary_key,
            ["order_id", "line_no"]
        );
        let customers = schema.table("main.customers").unwrap();
        assert!(!customers.columns[1].nullable);

        assert_eq!(schema.relations.len(), 2, "{:?}", schema.relations);
        let to_customers = schema
            .relations
            .iter()
            .find(|r| r.from_table == "main.orders")
            .unwrap();
        assert_eq!(to_customers.to_table, "main.customers");
        assert_eq!(to_customers.to_columns, ["id"]);

        let orders = schema.table("main.orders").unwrap();
        assert_eq!(orders.indexes[0].columns, ["customer_id"]);
    }

    #[test]
    fn index_expressions_keep_plain_columns_only() {
        assert_eq!(
            super::parse_expressions(Some("[a, \"b\", lower(c)]")),
            ["a", "b"]
        );
        assert_eq!(super::parse_expressions(None), Vec::<String>::new());
    }
}
