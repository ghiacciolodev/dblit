# 2. All logic in Rust, the interface only presents

- Status: accepted
- Date: 2026-11-22

## Context

The webview runs JavaScript and renders values that come from user databases. Anything it can
reach, a bug or a hostile value could reach too.

## Decision

The webview never opens network connections, never sees passwords or API keys and never runs SQL.
It calls typed Tauri commands; the Rust process does the work. A strict Content Security Policy
and a capability that allows only the app's own commands enforce this.

## Alternatives

- **Logic in the frontend.** Simpler to start, but secrets and queries would pass through the
  webview.

## Consequences

- `dblit-core` holds the logic, has no Tauri dependency and is reused by the CLI.
- Every new command must be listed in `build.rs` and granted in the capability file.
