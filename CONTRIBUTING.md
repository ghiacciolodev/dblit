# Contributing

## Layout

| Path | What it is |
|---|---|
| `crates/core` | All the logic. No Tauri dependency, so it is tested on its own and reused by the CLI. |
| `crates/app` | The Tauri binary: commands, state, capabilities, startup. |
| `crates/cli` | `dblit-cli`: configuration, introspection and, later, the evaluation set. |
| `ui` | The Angular interface. Presentation only: no network access, no secrets, no SQL. |
| `config/config.example.toml` | Every configuration key with its default. A test keeps it in sync with the code. |
| `docs/adr` | Architecture decision records. |

## Commands

Run `just` to list them. The ones you need most:

- `just dev`: the app with live reload.
- `just ci`: formatting, lints and tests, exactly as CI runs them.
- `just bindings`: regenerate the TypeScript bindings after changing a Tauri command or a type it
  uses. CI fails if they are stale.
- `just seed`: regenerate the sample databases in `samples/`.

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
