//! Writes the `shop` sample as SQLite and DuckDB files: `seed [folder]` (default `samples`).

use std::path::PathBuf;

use dblit_test_support::{SHOP_SEED, generate, write_duckdb, write_sqlite};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let folder = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("samples"), PathBuf::from);
    std::fs::create_dir_all(&folder)?;

    let shop = generate(SHOP_SEED);
    let sqlite = folder.join("shop.sqlite");
    let duckdb = folder.join("shop.duckdb");
    write_sqlite(&shop, &sqlite).await?;
    write_duckdb(&shop, &duckdb)?;

    println!("{}", sqlite.display());
    println!("{}", duckdb.display());
    Ok(())
}
