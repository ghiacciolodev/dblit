//! Development helpers behind `just setup`, `just seed` and `just certs`.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use dblit_test_support::{
    SHOP_SEED, Server, certs, devenv, generate, generate_hostile, sql_dump, write_duckdb,
    write_sqlite,
};

#[derive(Parser)]
#[command(name = "dev", about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write the shop sample as SQLite and DuckDB files and as SQL for the containers.
    Seed,
    /// Create .env from .env.example with random passwords, unless it exists.
    Env,
    /// Write the development CA and certificates into dev/certs.
    Certs,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    match Cli::parse().command {
        Command::Seed => {
            let shop = generate(SHOP_SEED);
            let samples = root.join("samples");
            std::fs::create_dir_all(&samples)?;
            write_sqlite(&shop, &samples.join("shop.sqlite")).await?;
            write_duckdb(&shop, &samples.join("shop.duckdb"))?;
            // Only for the prompt-injection questions; the containers keep the plain shop.
            write_sqlite(
                &generate_hostile(SHOP_SEED),
                &samples.join("shop-hostile.sqlite"),
            )
            .await?;
            for (server, folder) in [(Server::Postgres, "postgres"), (Server::Mysql, "mysql")] {
                let path = root
                    .join("dev")
                    .join(folder)
                    .join("init")
                    .join("20-shop.sql");
                std::fs::write(&path, sql_dump(&shop, server))?;
            }
            println!("samples and container data written");
        }
        Command::Env => {
            if devenv::create(&root.join(".env.example"), &root.join(".env"))? {
                println!(".env created with random passwords");
            } else {
                println!(".env already exists, left as it is");
            }
        }
        Command::Certs => {
            certs::write(&root.join("dev").join("certs"))?;
            println!("certificates written to dev/certs");
        }
    }
    Ok(())
}
