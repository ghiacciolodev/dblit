# 6. TypeScript types generated from Rust

- Status: accepted
- Date: 2026-11-22

## Context

Every Tauri command has a Rust signature and a TypeScript caller. Written by hand on both sides,
they drift apart silently.

## Decision

Generate the TypeScript commands and types with specta and tauri-specta. The same list of commands
feeds the IPC handler and the export. A test fails when the committed bindings differ from a fresh
export.

## Alternatives

- **Types written twice.** No dependency, but mistakes show up only at run time.
- **ts-rs.** Generates types but not the command wrappers; kept as the fallback.

## Consequences

- tauri-specta is still a release candidate: versions are pinned exactly and upgraded by hand.
- Generated files are excluded from formatting and lint, since edits there would be overwritten.
