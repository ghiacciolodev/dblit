# dblit

A desktop app for Windows, macOS and Linux that connects to a database or imports a file, draws
its logical schema, highlights on the diagram the tables and columns a query uses while you type
it, and answers questions in natural language with an agent that writes and runs read-only SQL.

Everything runs on your computer. The only external service is the language model API, and only
if you choose it over a local model.

> Status: early development. It opens SQLite and DuckDB files and connects to PostgreSQL and
> MySQL; the natural-language agent is not there yet.

## Using a read-only database user

dblit refuses to write on its own, but the safest setup is a user that cannot write at all. dblit
warns when it connects with a user that could.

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

Remote servers need TLS with a valid certificate by default; for a private CA, add its
certificate in the connection's settings.

## Principles

- **Read only.** dblit never writes to your database. Every query is checked before it runs and
  executes inside a read-only session.
- **Secrets stay in the system keychain.** Passwords and API keys are never written to disk in
  plain text, never logged and never sent to the interface layer.
- **No telemetry.**

## Development

Requirements: [Rust](https://rustup.rs) (the exact version installs itself from
`rust-toolchain.toml`), Node.js (version in `.nvmrc`), [pnpm](https://pnpm.io),
[just](https://just.systems) and the
[Tauri system dependencies](https://tauri.app/start/prerequisites/) for your platform.

```sh
just setup   # dependencies, .env with random passwords, dev certificates, sample data
just db-up   # PostgreSQL and MySQL with the sample data, in Docker (optional)
just dev     # run the app with live reload
just ci      # everything CI checks: formatting, lints, tests
```

`just` with no arguments lists every recipe. See [CONTRIBUTING.md](CONTRIBUTING.md) for the
project layout and conventions, and [docs/adr](docs/adr) for the reasoning behind the main
technical choices.

## License

[MIT](LICENSE)
