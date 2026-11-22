use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use dblit_core::config;
use dblit_core::paths::AppPaths;

#[derive(Parser)]
#[command(name = "dblit-cli", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the effective configuration; rejected values go to stderr.
    Config,
    /// Print where dblit keeps its configuration, data and logs.
    Paths,
}

fn main() -> ExitCode {
    #[cfg(feature = "dev-env")]
    {
        // A missing .env is normal outside development, so the result is deliberately ignored.
        let _ = dotenvy::dotenv();
    }

    match run(&Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> anyhow::Result<ExitCode> {
    let paths = AppPaths::resolve()?;
    match cli.command {
        Command::Config => {
            let loaded = config::load(&paths.config_file);
            let rendered = toml::to_string_pretty(&loaded.config)
                .context("cannot render the configuration")?;
            print!("{rendered}");
            for warning in &loaded.warnings {
                eprintln!("warning: {warning}");
            }
            // A non-zero exit lets scripts and CI notice a config that only half applied.
            Ok(if loaded.warnings.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
        Command::Paths => {
            println!("config: {}", paths.config_file.display());
            println!("data:   {}", paths.data_dir.display());
            println!("logs:   {}", paths.log_dir.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}
