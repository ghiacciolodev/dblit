//! Development helpers behind `just setup`, `just seed`, `just certs` and `just release`.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use dblit_test_support::{
    SHOP_SEED, Server, certs, devenv, generate, generate_hostile, sql_dump, write_demo,
    write_duckdb, write_sqlite,
};

#[derive(Parser)]
#[command(name = "dev", about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write the shop sample as SQLite and DuckDB files and as SQL for the containers, and the
    /// English demo copy.
    Seed,
    /// Create .env from .env.example with random passwords, unless it exists.
    Env,
    /// Write the development CA and certificates into dev/certs.
    Certs,
    /// Make the key pair for the development SSH bastion in dev/ssh/keys, unless it exists.
    SshKeys,
    /// Build the signed Windows installer and write latest.json for the updater.
    Release,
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
            // The same shop in English, for screenshots and for trying the app.
            write_demo(&shop, &samples.join("demo.sqlite")).await?;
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
        Command::Release => {
            let manifest = dblit_test_support::release::run(&root)?;
            println!("release ready: {}", manifest.display());
        }
        Command::SshKeys => {
            let folder = root.join("dev").join("ssh").join("keys");
            let key = folder.join("dev_ed25519");
            if key.exists() {
                println!("dev/ssh/keys already has a key pair, left as it is");
                return Ok(());
            }
            std::fs::create_dir_all(&folder)?;
            // ssh-keygen comes with OpenSSH on Windows, macOS and Linux alike.
            let status = std::process::Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "dblit-dev", "-f"])
                .arg(&key)
                .status()
                .map_err(|e| anyhow::anyhow!("ssh-keygen could not run ({e}); install OpenSSH"))?;
            anyhow::ensure!(status.success(), "ssh-keygen failed");
            println!("key pair written to dev/ssh/keys (private key: dev_ed25519)");
        }
        Command::Certs => {
            certs::write(&root.join("dev").join("certs"))?;
            println!("certificates written to dev/certs");
        }
    }
    Ok(())
}
