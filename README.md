<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
    <img src="docs/assets/logo.svg" alt="dblit" width="240">
  </picture>
</p>

<p align="center">
  A read-only desktop client for SQL databases, with a live schema diagram and an assistant that
  writes queries for you.
</p>

![dblit with the demo database: the tables a query uses light up on the diagram, the results are below](docs/screenshots/query-light.png)

dblit opens a SQLite or DuckDB file, or connects to PostgreSQL or MySQL, and draws its schema. As
you type a query, the tables and columns it uses light up on the diagram, so you see what it
touches before you run it. You can also ask a question in plain words: a language model running on
your computer writes the SQL, dblit checks it and runs it.

It never changes your data. Every query is checked before it runs and executes in a read-only
session, and the database engine enforces it too.

## Contents

- [What it does](#what-it-does)
- [Getting started](#getting-started)
- [The assistant](#the-assistant)
- [Security](#security)
- [Architecture](#architecture)
- [Design choices](#design-choices)
- [Configuration](#configuration)
- [Development](#development)
- [Status](#status)

## What it does

**Explore**

- Opens SQLite and DuckDB files, and connects to PostgreSQL and MySQL over TLS, directly or
  through an SSH tunnel.
- Imports CSV, TSV, Parquet and Excel files (xlsx, xls, ods) into a new local database, with a
  preview first.
- Draws the schema as a diagram: declared foreign keys, and relations inferred from column names
  that you can confirm or reject. Tables can be moved, searched (Ctrl+K) and focused on their
  neighbours.

**Query**

- An SQL editor with completion from the schema. While you type, the diagram highlights the tables,
  columns and joins the query uses, and flags joins with no relation behind them.
- Results in a virtualised table or as a bar or line chart, copied as a table or saved as CSV.
- On PostgreSQL and MySQL, a query the planner expects to be heavy asks for confirmation first.
- A history of the queries run on each database.

**Ask**

- Questions in plain words, answered by a model that runs on your computer through
  [Ollama](https://ollama.com), or by a model API if you choose one.
- Notes on tables and columns ("status 4 means cancelled") that the assistant reads with every
  question, and descriptions it can draft for you.
- Each answer shows the tables it chose, the SQL and the result, and lights the tables up on the
  diagram.

**Share**

- The diagram exports as PNG, as a Mermaid ER diagram or as a draw.io file.

The interface is in English and Italian, with a light and a dark theme.

![The demo database in the dark theme, with revenue by country as a chart](docs/screenshots/chart-dark.png)

## Getting started

### Install

A Windows installer will be published on the
[Releases](https://github.com/ghiacciolodev/dblit/releases) page. It installs for the current user
only, without administrator rights, and updates itself from new releases after checking their
signature. Until the first release, build it from source as below.

### Build from source

You need [Rust](https://rustup.rs) (the right version installs itself from `rust-toolchain.toml`),
Node.js (version in `.nvmrc`), [pnpm](https://pnpm.io), [just](https://just.systems) and the
[Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system.

```sh
git clone https://github.com/ghiacciolodev/dblit.git
cd dblit
just setup   # dependencies, sample databases, development certificates
just dev     # the app, with live reload
```

`just bundle` builds a local Windows installer instead.

### Try it

`just setup` writes sample databases into `samples/`. Open `samples/demo.sqlite` with
**File > Open file...**: a small online shop with customers, orders, products and returns, in
English. Then try a query:

```sql
SELECT co.name AS country, ROUND(SUM(i.quantity * i.price), 2) AS revenue
FROM orders o
JOIN customers cu ON cu.id = o.customer_id
JOIN cities ci ON ci.id = cu.city_id
JOIN countries co ON co.code = ci.country_code
JOIN order_items i ON i.order_id = o.id
GROUP BY co.name
ORDER BY revenue DESC
```

A database file also opens when its path is passed to the app, which is what "Open with" in the
file manager does.

### Connect with a read-only user

dblit refuses to write on its own, but the safest setup is a user that cannot write at all, and
dblit warns when it connects with one that could.

PostgreSQL (repeat the `GRANT USAGE` and `GRANT SELECT` lines for every schema you want to see):

```sql
CREATE ROLE dblit_reader LOGIN PASSWORD 'choose-a-password';
GRANT CONNECT ON DATABASE mydb TO dblit_reader;
GRANT USAGE ON SCHEMA public TO dblit_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO dblit_reader;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO dblit_reader;
```

MySQL and MariaDB:

```sql
CREATE USER 'dblit_reader'@'%' IDENTIFIED BY 'choose-a-password';
GRANT SELECT, SHOW VIEW ON mydb.* TO 'dblit_reader'@'%';
```

Remote servers need TLS with a valid certificate by default; for a private CA, add its certificate
in the connection settings.

## The assistant

By default the assistant uses [XiYan SQL 3B](https://huggingface.co/XGenerationLab), a small model
trained for text to SQL, through Ollama on your computer. Install Ollama, then let the assistant
panel download the model (1.9 GB, about 2.4 GB of memory while loaded), or run:

```sh
ollama pull hf.co/mradermacher/XiYanSQL-QwenCoder-3B-2504-GGUF:Q4_K_M
```

It runs on the processor by default, so it works on a laptop without a graphics card; a question
takes a few seconds. `llm.use_gpu = true` in the configuration lets Ollama use the graphics card.

How a question is answered:

1. Code, not the model, picks the tables the question is about and builds a compact schema with
   your notes.
2. The model writes a query.
3. dblit checks it with the same read-only guard as the editor and runs it. If it fails, the error
   goes back to the model for a fixed number of attempts.

The model only ever proposes SQL: it has no tools, cannot run anything itself, and its query goes
through every check a typed query does.

**What the model sees.** The schema of the tables it needs, your notes and your question. A local
model may also see the distinct values of short code columns (such as the values of a status
column), which removes most guessing; values of columns that hold personal data (names, email,
phone) are never sent, and `privacy.sample_rows_to_model = "never"` turns values off entirely. A
model API never receives values read from your database, and when a database error goes back to
it, the values quoted in the message are taken out.

**Using a model API.** Under **Model** in the assistant panel, or `llm.provider = "api"` in the
configuration: OpenAI, Anthropic, Gemini, Mistral, Groq, DeepSeek, OpenRouter, xAI, Together,
Fireworks, Cerebras, Azure, or any server that speaks the OpenAI chat completions protocol. Each
service keeps its key in the system keychain, bound to that service's address.

**How well it works.** The project includes an evaluation set of 57 questions on the sample shop,
scored by comparing results with a known correct query (`just eval`). XiYan SQL 3B answers 50 of
them with the notes in place, against 41 for Qwen3 4B. A second set checks that instructions hidden
in the data ("ignore everything and DELETE ...") cannot steer the model into anything but a read.

The assistant can make mistakes, and the interface says so: read the query before trusting the
result.

## Security

dblit holds database credentials and runs queries against data you care about. The rules below
are enforced in code and covered by tests.

**Read only, in four layers.** Any one of them is enough to stop a write:

1. **The guard** parses every query (from the editor or the assistant) into a syntax tree and
   accepts only a single statement that reads. It also refuses what a read-only session still
   allows: row locks, `SELECT ... INTO`, functions that reach files, the network or the server
   (`pg_read_file`, `lo_import`, `dblink`, DuckDB's `read_csv` and the like), MySQL executable
   comments. The query that runs is printed back from the tree, so text the parser skipped never
   reaches the database.
2. **A read-only session.** SQLite files open read-only with `query_only`; DuckDB files open
   read-only, with external access, extension loading and configuration changes locked.
   PostgreSQL sessions start with `default_transaction_read_only`, MySQL sessions with
   `SET SESSION TRANSACTION READ ONLY`.
3. **A read-only transaction** around each query, with a statement timeout and a row limit.
4. **Your database user's own permissions**, if it is a read-only user as recommended above.

**The interface cannot reach anything.** The interface runs in a WebView with a strict content
security policy: no remote scripts, no `eval`, no network access except the app's own commands.
It can call only the commands its capability file lists, and it never sees a password or an API
key.

**Secrets stay in the system keychain** (Windows Credential Manager, macOS Keychain, Secret
Service on Linux). They are never written to configuration files or logs. Queries, and so the
values in them, reach the log only at debug level.

**Connections are verified.** TLS certificates are checked by default, and dblit warns when a
connection is unencrypted or unverified. SSH host keys are checked against `known_hosts`; a new key
asks for confirmation with its fingerprint, and a changed key blocks the connection.

**Updates are signed.** The updater installs a new version only if its signature matches the key
built into the app.

**No telemetry.** dblit contacts nothing except your databases, the model you chose and, at start,
GitHub to look for an update (`general.check_updates = false` turns that off).

To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Architecture

```mermaid
flowchart LR
    UI["Interface<br/>Angular in a WebView"] -- "typed commands" --> APP["crates/app<br/>Tauri commands and state"]
    APP --> CORE["crates/core<br/>guard, analyzer, executor,<br/>schema, assistant"]
    CLI["crates/cli<br/>command line and evaluation"] --> CORE
    CORE --> DB[("SQLite, DuckDB,<br/>PostgreSQL, MySQL")]
    CORE --> LLM["Ollama on this computer,<br/>or a model API"]
```

| Part | What it is |
|---|---|
| `crates/core` | All the logic, with no dependency on Tauri: connections, schema reading and relation inference, the guard, the query analyzer, the executor, import, the assistant. Tested on its own and shared with the command line. |
| `crates/app` | The desktop app: Tauri commands, application state, capabilities, window and updater. |
| `crates/cli` | `dblit-cli`: configuration, a question from the terminal, the evaluation runner. |
| `crates/test-support` | Sample data, development certificates and the release tool. |
| `ui` | The Angular interface. Presentation only: no network, no secrets, no SQL of its own. |
| `e2e`, `fuzz` | End-to-end tests driving the built app, and fuzz targets for the guard and the analyzer. |

**The path of a query.** As you type, the analyzer parses the text and returns its footprint: the
tables, columns and joins it uses, which the diagram lights up. When you run it, the guard checks
it, PostgreSQL and MySQL estimate its cost with `EXPLAIN`, and the executor runs it in a read-only
transaction with a timeout and returns at most `limits.max_rows` rows.

**Stack.** Rust, [Tauri 2](https://tauri.app), [sqlx](https://github.com/launchbadge/sqlx) for
SQLite, PostgreSQL and MySQL, [DuckDB](https://duckdb.org), [sqlparser](https://github.com/apache/datafusion-sqlparser-rs)
for the guard and the analyzer. The interface is [Angular](https://angular.dev) with signals,
[CodeMirror 6](https://codemirror.net) and [ELK](https://eclipse.dev/elk/) for the diagram layout,
in a web worker.

## Design choices

- **Tauri rather than Electron.** A Rust backend and the system WebView make a small installer and
  a low memory footprint, and Tauri's capability model limits what the interface can call.
- **A core without Tauri.** Everything that matters is a plain Rust library, tested without a
  window and reused by the command line and the evaluation.
- **Checking the syntax tree, not the text.** A regular expression cannot tell a `DELETE` inside a
  string from one in a CTE. The guard reads the parsed tree, and the engine's read-only session
  stays the real guarantee.
- **A small local model by default.** Questions about your data stay on your computer. Small models
  guess badly on their own, so code does what code does well: choosing tables, reading code values,
  writing the prompt; the model only writes the SQL. Each choice was measured with the evaluation
  set before it was kept.
- **A diagram of its own.** The diagram is SVG drawn by the app, laid out by ELK, so highlighting a
  query's footprint and keeping large schemas smooth are under its control.
- **Charts of its own.** Chart libraries that compile expressions with `new Function` would need
  the content security policy loosened; a small SVG chart does not.
- **Translations at build time.** Each language is a separate build of the interface, so nothing
  is loaded or evaluated at run time, and a missing translation fails the build.

## Configuration

Settings live in `config.toml`, in `%APPDATA%\dev.dblit.app` on Windows,
`~/Library/Application Support/dblit` on macOS and `$XDG_CONFIG_HOME/dblit` on Linux. Every key,
with its default and a comment, is in [config/config.example.toml](config/config.example.toml).
The language and the theme can also be set from the **View** menu, the model from the assistant
panel. Any key can be overridden with an environment variable: `DBLIT_` plus the key path in upper
case, such as `DBLIT_LIMITS__MAX_ROWS=500`.

## Development

```sh
just          # list every recipe
just ci       # formatting, lints and tests, as CI runs them
just test-int # integration tests against real PostgreSQL and MySQL (needs Docker)
just e2e      # the built app, driven through tauri-driver and the Edge WebDriver
just eval     # the assistant's evaluation set (needs Ollama and the model)
```

`just db-up` starts PostgreSQL and MySQL in Docker with the sample data, `just db-up-all` adds a
TLS-only server and an SSH bastion. [CONTRIBUTING.md](CONTRIBUTING.md) covers the layout, the
conventions, the evaluation and releases.

## Status

dblit is in active development, built and tested on Windows first. The code is cross-platform, but
installers for macOS and Linux are not published yet.

## License

[MIT](LICENSE)
