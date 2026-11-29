# Contributing

## Layout

| Path | What it is |
|---|---|
| `crates/core` | All the logic. No Tauri dependency, so it is tested on its own and reused by the CLI. |
| `crates/app` | The Tauri binary: commands, state, capabilities, startup. |
| `crates/cli` | `dblit-cli`: configuration, introspection and, later, the evaluation set. |
| `crates/test-support` | The `shop` sample, development certificates and `.env`, behind `just setup`. |
| `ui` | The Angular interface. Presentation only: no network access, no secrets, no SQL. |
| `dev` | Docker Compose with Postgres and MySQL for local development. |
| `config/config.example.toml` | Every configuration key with its default. A test keeps it in sync with the code. |

## Commands

Run `just` to list them. The ones you need most:

- `just dev`: the app with live reload.
- `just ci`: formatting, lints and tests, exactly as CI runs them.
- `just bindings`: regenerate the TypeScript bindings after changing a Tauri command or a type it
  uses. CI fails if they are stale.
- `just seed`: regenerate the sample data (files in `samples/`, SQL for the containers).
- `just test-int`: integration tests against real Postgres and MySQL. Each test starts its own
  containers; set `DBLIT_TEST_REUSE_DEV_DB=1` in `.env` to use the ones from `just db-up` instead.

## The assistant and its evaluation

The assistant runs a local model through [Ollama](https://ollama.com). Install it, then
`ollama pull hf.co/mradermacher/XiYanSQL-QwenCoder-3B-2504-GGUF:Q4_K_M` (XiYan SQL 3B, 1.9 GB, about 2.4 GB of RAM while loaded; the
assistant panel can also download it). It was the best small model on the evaluation: 50 of 57
with the notes, against 41 for `qwen3:4b`, which still works with `llm.model = "qwen3:4b"`. By
default the model runs on the processor only (`llm.use_gpu = false`); `llm.threads` lowers the
load further.

A model API with a key can be used instead: `llm.provider = "api"` and `[llm.api]` in the
configuration, or the Model section of the assistant panel. `llm.api.service` picks the service:
Groq (the default, with `openai/gpt-oss-120b`, free for testing), OpenAI, Anthropic, Gemini,
Mistral, DeepSeek, OpenRouter, xAI, Together, Fireworks, Cerebras, Azure, or `custom` for any
other server speaking the OpenAI chat completions protocol. Each service keeps its own key in the
system keychain; `DBLIT_API_KEY` overrides it on the command line. Such a model gets the schema,
the notes and the question, never values read from the database. `--service <name>` on `ask`
and `eval` runs the same questions against a service.

- `cargo run -p dblit-cli -- ask samples/shop.sqlite "Quanti clienti ci sono?"`: one question, with
  every step printed. `DBLIT_SHOW_PROMPT=1` also prints what the model receives, and `--dry-run`
  prints only that, without calling the model: the way to work on the prompt without load on
  the machine.
- `just eval`: every question in `evals/shop.toml`, scored by comparing results with a known
  correct query. `--limit 5` for a quick estimate of the duration, `--model` to try another model,
  `--repairs 0` and `--whole-schema` to measure what the repairs and the table selection add,
  `--out evals/results/<name>.json` to keep every answer. Results stay out of git: timings depend
  on the machine.
- The evaluation reads `evals/shop-notes.toml`, the notes a user would write in the app about
  codes, prices and what a row means: without them it would test whether the model can guess
  definitions. `--no-notes` measures what they add; `ask --notes <file>` uses them for one
  question.

## Languages, releases and the extra test suites

- The interface is in English and Italian. Texts are marked with `i18n` ids; `just i18n`
  extracts them into `ui/src/locale/messages.json`, and the Italian goes in `messages.it.json`.
  A production build fails when a text has no translation.
- `just bundle` builds a local Windows installer without update signatures. `just updater-keys`
  makes the key pair that signs updates (the private key stays in `~/.tauri`, keep a copy in a
  password manager); its public key goes in `plugins.updater.pubkey` in
  `crates/app/tauri.conf.json`. `just release` then builds the signed installer and
  `latest.json`, to upload to a GitHub release tagged `v<version>`.
- `just e2e` drives the real app through `tauri-driver` (`cargo install tauri-driver --locked`)
  and the Edge WebDriver that matches the installed WebView2 (`msedgedriver.exe` on PATH, or its
  path in `EDGE_DRIVER`). Its version must match WebView2's: the `pv` value under
  `HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}`,
  downloaded from `https://msedgedriver.microsoft.com/<version>/edgedriver_win64.zip`. It runs
  with its own temporary data and configuration, in English whatever the system language, and
  opens the sample through `DBLIT_OPEN`: the Edge WebDriver puts `--` in front of every
  argument, so the path cannot be one.
- `just fuzz guard` or `just fuzz analyze` need the nightly toolchain and cargo-fuzz; the manual
  `fuzz` workflow runs them on Linux.

## Development databases

`just setup` writes `.env` with random passwords and the certificates in `dev/certs`; both stay
on your machine. Then:

- `just db-up`: Postgres on `127.0.0.1:54320` and MySQL on `127.0.0.1:33060`, loaded with the
  `shop` sample.
- `just db-up-all`: also a Postgres that only accepts TLS on `127.0.0.1:54321`. Its certificate
  names `localhost` only, so connecting through `127.0.0.1` with verification must fail. And an
  SSH bastion on `127.0.0.1:2222` (user `dblit`, key `dev/ssh/keys/dev_ed25519` from
  `just ssh-keys`) with a Postgres behind it that has no published port: in the app, host
  `postgres-private`, port 5432, through the SSH tunnel. Its host key is new after every
  `just db-reset`, which is how the block on a changed key is tried.
- `just db-reset`: delete the data and start again.

Each database has two users, with passwords in `.env`: `dblit_ro` can only read (the setup to
recommend), `dblit_rw` can also write (to check the warning, and that the read-only session holds
anyway).

## Disk space

DuckDB is compiled from source, and each build of it takes about 3 GB in `target/`. Cargo keeps
old builds when dependencies or features change, so the folder grows over time. `just doctor`
shows its size and suggests `just clean` above 15 GB; after cleaning, the next build takes about
five minutes.

## Calling Rust from the interface

1. Write the command in `crates/app/src/commands.rs` with `#[tauri::command]` and
   `#[specta::specta]`.
2. Register it in `specta_builder()` in `crates/app/src/lib.rs`.
3. Add it to the command list in `crates/app/build.rs` and allow it in
   `crates/app/capabilities/main.json`. A command missing from the capability is rejected by Tauri.
4. Run `just bindings` and call it through the `COMMANDS` token in the interface. Never call
   `invoke` by hand.

## Conventions

- No `unwrap`, `expect` or `panic` outside tests: errors are typed with `thiserror`.
- Comments are in English and explain why, not what.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org) (`feat:`, `fix:`,
  `docs:`, `chore:` ...).
