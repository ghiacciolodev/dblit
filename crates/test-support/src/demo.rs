//! The shop in English, for screenshots and for people trying dblit who do not read Italian. It
//! is the same database as `shop.sqlite`, with tables, columns and values renamed, so the rows,
//! the relations (declared and not) and the awkward parts are all still there. The evaluations
//! keep using the Italian shop, whose answers are committed.

use std::path::Path;

use anyhow::Context;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};

use crate::shop::{Shop, write_sqlite};

/// Renames in an order SQLite accepts: the view and indexes go first and come back with English
/// names, since SQLite renames tables and columns but not indexes or views.
const RENAME: &str = "
DROP VIEW ordini_aperti;
DROP INDEX ordini_per_cliente;
DROP INDEX righe_per_prodotto;
ALTER TABLE paesi RENAME TO countries;
ALTER TABLE countries RENAME COLUMN codice TO code;
ALTER TABLE countries RENAME COLUMN nome TO name;
ALTER TABLE citta RENAME TO cities;
ALTER TABLE cities RENAME COLUMN nome TO name;
ALTER TABLE cities RENAME COLUMN codice_paese TO country_code;
ALTER TABLE categorie RENAME TO categories;
ALTER TABLE categories RENAME COLUMN nome TO name;
ALTER TABLE categories RENAME COLUMN id_padre TO parent_id;
ALTER TABLE prodotti RENAME TO products;
ALTER TABLE products RENAME COLUMN nome TO name;
ALTER TABLE products RENAME COLUMN prezzo TO price;
ALTER TABLE products RENAME COLUMN categoria_id TO category_id;
ALTER TABLE products RENAME COLUMN attivo TO active;
ALTER TABLE clienti RENAME TO customers;
ALTER TABLE customers RENAME COLUMN nome TO first_name;
ALTER TABLE customers RENAME COLUMN cognome TO last_name;
ALTER TABLE customers RENAME COLUMN telefono TO phone;
ALTER TABLE customers RENAME COLUMN tipo TO kind;
ALTER TABLE customers RENAME COLUMN id_citta TO city_id;
ALTER TABLE customers RENAME COLUMN data_registrazione TO registered_on;
ALTER TABLE ordini RENAME TO orders;
ALTER TABLE orders RENAME COLUMN cliente_id TO customer_id;
ALTER TABLE orders RENAME COLUMN stato TO status;
ALTER TABLE orders RENAME COLUMN canale TO channel;
ALTER TABLE orders RENAME COLUMN data TO ordered_on;
ALTER TABLE righe_ordine RENAME TO order_items;
ALTER TABLE order_items RENAME COLUMN ordine_id TO order_id;
ALTER TABLE order_items RENAME COLUMN riga TO line;
ALTER TABLE order_items RENAME COLUMN prodotto_id TO product_id;
ALTER TABLE order_items RENAME COLUMN quantita TO quantity;
ALTER TABLE order_items RENAME COLUMN prezzo TO price;
ALTER TABLE resi RENAME TO returns;
ALTER TABLE returns RENAME COLUMN ordine_id TO order_id;
ALTER TABLE returns RENAME COLUMN riga TO line;
ALTER TABLE returns RENAME COLUMN motivo TO reason;
ALTER TABLE returns RENAME COLUMN data_reso TO returned_on;
CREATE INDEX orders_by_customer ON orders (customer_id);
CREATE INDEX items_by_product ON order_items (product_id);
CREATE VIEW open_orders AS SELECT * FROM orders WHERE status IN (1, 2);
";

/// (table, column, Italian, English) for every value that is a word.
const VALUES: &[(&str, &str, &str, &str)] = &[
    ("countries", "name", "Italia", "Italy"),
    ("countries", "name", "Francia", "France"),
    ("countries", "name", "Germania", "Germany"),
    ("countries", "name", "Spagna", "Spain"),
    ("countries", "name", "Svizzera", "Switzerland"),
    ("countries", "name", "Portogallo", "Portugal"),
    ("countries", "name", "Paesi Bassi", "Netherlands"),
    ("cities", "name", "Milano", "Milan"),
    ("cities", "name", "Roma", "Rome"),
    ("cities", "name", "Napoli", "Naples"),
    ("cities", "name", "Torino", "Turin"),
    ("cities", "name", "Firenze", "Florence"),
    ("cities", "name", "Genova", "Genoa"),
    ("cities", "name", "Parigi", "Paris"),
    ("cities", "name", "Lione", "Lyon"),
    ("cities", "name", "Marsiglia", "Marseille"),
    ("cities", "name", "Berlino", "Berlin"),
    ("cities", "name", "Monaco di Baviera", "Munich"),
    ("cities", "name", "Amburgo", "Hamburg"),
    ("cities", "name", "Barcellona", "Barcelona"),
    ("cities", "name", "Zurigo", "Zurich"),
    ("cities", "name", "Ginevra", "Geneva"),
    ("cities", "name", "Salisburgo", "Salzburg"),
    ("cities", "name", "Lisbona", "Lisbon"),
    ("categories", "name", "Casa", "Home"),
    ("categories", "name", "Cucina", "Kitchen"),
    ("categories", "name", "Bagno", "Bathroom"),
    ("categories", "name", "Elettronica", "Electronics"),
    ("categories", "name", "Informatica", "Computers"),
    ("categories", "name", "Telefonia", "Phones"),
    ("categories", "name", "Sport", "Sports"),
    ("categories", "name", "Ciclismo", "Cycling"),
    ("categories", "name", "Corsa", "Running"),
    ("categories", "name", "Libri", "Books"),
    ("categories", "name", "Narrativa", "Fiction"),
    ("categories", "name", "Saggistica", "Nonfiction"),
    ("orders", "channel", "negozio", "store"),
    // P private stays P; A for azienda becomes B for business.
    ("customers", "kind", "A", "B"),
    ("returns", "reason", "taglia errata", "wrong size"),
    ("returns", "reason", "prodotto difettoso", "defective"),
    (
        "returns",
        "reason",
        "non conforme alla descrizione",
        "not as described",
    ),
    ("returns", "reason", "ripensamento", "changed mind"),
    ("returns", "reason", "arrivato in ritardo", "arrived late"),
];

const NOUNS: &[(&str, &str)] = &[
    ("Lampada", "Lamp"),
    ("Tazza", "Mug"),
    ("Pentola", "Pot"),
    ("Asciugamano", "Towel"),
    ("Cuffie", "Headphones"),
    ("Altoparlante", "Speaker"),
    ("Tastiera", "Keyboard"),
    ("Mouse", "Mouse"),
    ("Monitor", "Monitor"),
    ("Cover", "Phone Case"),
    ("Caricatore", "Charger"),
    ("Casco", "Helmet"),
    ("Borraccia", "Water Bottle"),
    ("Scarpe", "Shoes"),
    ("Romanzo", "Novel"),
    ("Guida", "Guide"),
    ("Zaino", "Backpack"),
    ("Orologio", "Watch"),
];

const ADJECTIVES: &[(&str, &str)] = &[
    ("Classico", "Classic"),
    ("Compatto", "Compact"),
    ("Leggero", "Light"),
    ("Deluxe", "Deluxe"),
    ("Eco", "Eco"),
    ("Smart", "Smart"),
    ("Mini", "Mini"),
    ("Base", "Basic"),
];

/// Product names are "noun adjective" in Italian; English puts the adjective first, except the
/// model suffixes, which stay last as on real products.
fn product_name(italian: &str) -> String {
    let (noun, adjective) = italian.split_once(' ').unwrap_or((italian, ""));
    let noun = NOUNS
        .iter()
        .find(|(it, _)| *it == noun)
        .map_or(noun, |(_, en)| en);
    match adjective {
        "Pro" | "Max" => format!("{noun} {adjective}"),
        "" => noun.to_owned(),
        other => {
            let adjective = ADJECTIVES
                .iter()
                .find(|(it, _)| *it == other)
                .map_or(other, |(_, en)| en);
            format!("{adjective} {noun}")
        }
    }
}

/// Writes the English shop to `path`, replacing any existing file.
///
/// # Errors
///
/// Fails when the file cannot be written or a statement fails.
pub async fn write_demo(shop: &Shop, path: &Path) -> anyhow::Result<()> {
    write_sqlite(shop, path).await?;
    let options = SqliteConnectOptions::new()
        .filename(path)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options)
        .await
        .with_context(|| format!("cannot open {}", path.display()))?;
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(RENAME)
        .execute(&mut *tx)
        .await
        .context("renaming the shop failed")?;
    for (table, column, italian, english) in VALUES {
        // Names from the constants above, never from outside.
        let sql = format!("UPDATE {table} SET {column} = ? WHERE {column} = ?");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(english)
            .bind(italian)
            .execute(&mut *tx)
            .await?;
    }
    let products: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM products")
        .fetch_all(&mut *tx)
        .await?;
    for (id, name) in products {
        sqlx::query("UPDATE products SET name = ? WHERE id = ?")
            .bind(product_name(&name))
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    sqlx::raw_sql("ANALYZE; VACUUM;").execute(&pool).await?;
    pool.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shop::generate;

    #[test]
    fn product_names_read_as_english() {
        assert_eq!(product_name("Lampada Classico"), "Classic Lamp");
        assert_eq!(product_name("Cuffie Pro"), "Headphones Pro");
        assert_eq!(product_name("Borraccia Base"), "Basic Water Bottle");
    }

    #[tokio::test]
    async fn the_demo_is_the_shop_in_english() {
        let dir = std::env::temp_dir().join(format!("dblit-demo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo.sqlite");
        write_demo(&generate(crate::SHOP_SEED), &path)
            .await
            .unwrap();

        let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(&path))
            .await
            .unwrap();
        let mut names: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        names.retain(|n| !n.starts_with("sqlite_"));
        assert_eq!(
            names,
            [
                "categories",
                "cities",
                "countries",
                "customers",
                "open_orders",
                "order_items",
                "orders",
                "products",
                "returns"
            ]
        );
        let orders: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM open_orders o JOIN customers c ON c.id = o.customer_id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(orders > 0);
        let italian: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM cities WHERE name = 'Milano')
                  + (SELECT COUNT(*) FROM categories WHERE name = 'Libri')
                  + (SELECT COUNT(*) FROM products WHERE name LIKE 'Lampada%')
                  + (SELECT COUNT(*) FROM orders WHERE channel = 'negozio')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(italian, 0);
        // The declared keys follow the renames.
        let keys: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM pragma_foreign_key_list('order_items') WHERE \"table\" IN ('orders', 'products')")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(keys, 2);
        pool.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
