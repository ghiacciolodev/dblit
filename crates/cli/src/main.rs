mod ask;
mod describe;
mod eval;

use std::path::PathBuf;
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
    /// Ask the assistant a question about a SQLite or DuckDB file, printing every step.
    Ask {
        /// The database file.
        file: PathBuf,
        question: String,
        /// Model to use instead of the configured one (`llm.model` or `llm.api.model`).
        #[arg(long)]
        model: Option<String>,
        /// Ollama on this computer, or the model API with the key from the keychain or
        /// `DBLIT_API_KEY`, instead of `llm.provider`.
        #[arg(long, value_enum)]
        provider: Option<ProviderArg>,
        /// Model API service, with its address and model, instead of `llm.api.service`; implies
        /// `--provider api`. One of groq, openai, anthropic, gemini, mistral, deepseek,
        /// openrouter, xai, together, fireworks, cerebras, azure, custom.
        #[arg(long, value_parser = parse_service)]
        service: Option<config::ApiService>,
        /// Print the messages the model would receive and stop, without calling it.
        #[arg(long)]
        dry_run: bool,
        /// Notes on tables and columns to give the model, as in the app's notes panel.
        #[arg(long)]
        notes: Option<PathBuf>,
    },
    /// Have the model describe every table of a SQLite or DuckDB file, as the app does in the
    /// background, and write the descriptions as a notes file.
    Describe {
        /// The database file.
        file: PathBuf,
        /// Where to write the descriptions.
        #[arg(long)]
        out: PathBuf,
        /// Model to use instead of the configured one (`llm.model` or `llm.api.model`).
        #[arg(long)]
        model: Option<String>,
        /// Ollama on this computer, or the model API, instead of `llm.provider`.
        #[arg(long, value_enum)]
        provider: Option<ProviderArg>,
        /// Model API service instead of `llm.api.service`; implies `--provider api`.
        #[arg(long, value_parser = parse_service)]
        service: Option<config::ApiService>,
        /// Notes the model reads while describing, as the app gives it the user's notes.
        #[arg(long)]
        notes: Option<PathBuf>,
    },
    /// Run the question set against the assistant and report how often it is right.
    Eval {
        /// The database file the questions are about, such as samples/shop.sqlite.
        file: PathBuf,
        /// The question set.
        #[arg(long, default_value = "evals/shop.toml")]
        dataset: PathBuf,
        /// Model to use instead of the configured one (`llm.model` or `llm.api.model`).
        #[arg(long)]
        model: Option<String>,
        /// Ollama on this computer, or the model API with the key from the keychain or
        /// `DBLIT_API_KEY`, instead of `llm.provider`.
        #[arg(long, value_enum)]
        provider: Option<ProviderArg>,
        /// Model API service, with its address and model, instead of `llm.api.service`; implies
        /// `--provider api`. One of groq, openai, anthropic, gemini, mistral, deepseek,
        /// openrouter, xai, together, fireworks, cerebras, azure, custom.
        #[arg(long, value_parser = parse_service)]
        service: Option<config::ApiService>,
        /// Run only the first N questions, for a quick estimate of the duration.
        #[arg(long)]
        limit: Option<usize>,
        /// Run only these question ids (repeat the flag for more).
        #[arg(long)]
        only: Vec<String>,
        /// Repair attempts instead of `llm.max_repair_attempts`.
        #[arg(long)]
        repairs: Option<u8>,
        /// Send every table to the model instead of the ones chosen by name.
        #[arg(long)]
        whole_schema: bool,
        /// Candidate queries per question for plain-SQL models, instead of `llm.candidates`.
        #[arg(long)]
        candidates: Option<u8>,
        /// For plain-SQL models, use the model's own template (M-Schema) instead of dblit's
        /// rules and examples, to compare the two.
        #[arg(long)]
        native_prompt: bool,
        /// Notes on tables and columns; by default `<dataset>-notes.toml` when it exists.
        #[arg(long)]
        notes: Option<PathBuf>,
        /// Run without any notes, to measure what they add.
        #[arg(long)]
        no_notes: bool,
        /// Descriptions written by `dblit-cli describe`, shown where there is no note.
        #[arg(long)]
        descriptions: Option<PathBuf>,
        /// Write every answer, timing and table choice to this JSON file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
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
    paths
        .move_legacy_files()
        .context("cannot move the files of an earlier version")?;
    match &cli.command {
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
        Command::Ask {
            file,
            question,
            model,
            provider,
            service,
            dry_run,
            notes,
        } => {
            let mut loaded = config::load(&paths.config_file);
            apply_provider(&mut loaded.config, *provider, *service);
            for warning in &loaded.warnings {
                eprintln!("warning: {warning}");
            }
            let runtime = tokio::runtime::Runtime::new()?;
            let answered = runtime.block_on(ask::run(
                &loaded.config,
                file,
                model.as_deref(),
                question,
                *dry_run,
                notes.as_deref(),
            ))?;
            Ok(if answered {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            })
        }
        command @ Command::Describe { .. } => run_describe(&paths, command),
        Command::Eval {
            file,
            dataset,
            model,
            provider,
            service,
            limit,
            only,
            repairs,
            whole_schema,
            candidates,
            native_prompt,
            notes,
            no_notes,
            descriptions,
            out,
        } => {
            let mut loaded = config::load(&paths.config_file);
            apply_provider(&mut loaded.config, *provider, *service);
            let options = eval::Options {
                file: file.clone(),
                dataset: dataset.clone(),
                model: model.clone(),
                limit: *limit,
                only: only.clone(),
                repairs: *repairs,
                whole_schema: *whole_schema,
                candidates: *candidates,
                native_prompt: *native_prompt,
                notes: notes.clone(),
                no_notes: *no_notes,
                descriptions: descriptions.clone(),
                out: out.clone(),
            };
            tokio::runtime::Runtime::new()?.block_on(eval::run(&loaded.config, &options))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ProviderArg {
    Local,
    Api,
}

fn apply_provider(
    config: &mut config::Config,
    provider: Option<ProviderArg>,
    service: Option<config::ApiService>,
) {
    if let Some(provider) = provider {
        config.llm.provider = match provider {
            ProviderArg::Local => config::ProviderKind::Local,
            ProviderArg::Api => config::ProviderKind::Api,
        };
    }
    if let Some(service) = service {
        config.llm.provider = config::ProviderKind::Api;
        if service != config.llm.api.service {
            // Another service starts from its own address and model, as in the panel.
            let preset = service.preset();
            config.llm.api.service = service;
            if let (Ok(url), Ok(model)) = (
                config::ApiUrl::try_from(preset.url.to_owned()),
                config::ModelName::try_from(preset.model.to_owned()),
            ) {
                config.llm.api.url = url;
                config.llm.api.model = model;
            }
        }
    }
}

fn parse_service(value: &str) -> Result<config::ApiService, String> {
    config::ApiService::ALL
        .into_iter()
        .find(|s| s.id() == value)
        .ok_or_else(|| format!("unknown service {value}"))
}

fn run_describe(paths: &AppPaths, command: &Command) -> anyhow::Result<ExitCode> {
    let Command::Describe {
        file,
        out,
        model,
        provider,
        service,
        notes,
    } = command
    else {
        return Ok(ExitCode::FAILURE);
    };
    let mut loaded = config::load(&paths.config_file);
    apply_provider(&mut loaded.config, *provider, *service);
    tokio::runtime::Runtime::new()?.block_on(describe::run(
        &loaded.config,
        file,
        model.as_deref(),
        out,
        notes.as_deref(),
    ))?;
    Ok(ExitCode::SUCCESS)
}
