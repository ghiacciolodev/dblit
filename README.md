# dblit

A desktop app for Windows, macOS and Linux that connects to a database or imports a file, draws
its logical schema, highlights on the diagram the tables and columns a query uses while you type
it, and answers questions in natural language with an agent that writes and runs read-only SQL.

Everything runs on your computer. The only external service is the language model API, and only
if you choose it over a local model.

> Status: early development. Nothing here is usable yet.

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
just setup   # install frontend dependencies
just dev     # run the app with live reload
just ci      # everything CI checks: formatting, lints, tests
```

`just` with no arguments lists every recipe. See [CONTRIBUTING.md](CONTRIBUTING.md) for the
project layout and conventions, and [docs/adr](docs/adr) for the reasoning behind the main
technical choices.

## License

[MIT](LICENSE)
