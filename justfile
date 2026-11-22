# Project commands. CI calls these same recipes, so a green `just ci` locally means a green CI run.

set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

# The Tauri CLI runs from ui/ (where it is installed) but the Rust app lives in crates/app.
export TAURI_APP_PATH := justfile_directory() / "crates" / "app"
export TAURI_FRONTEND_PATH := justfile_directory() / "ui"

ui := "pnpm --dir ui"

# List the recipes
default:
    @just --list

# First setup: frontend dependencies (the Rust toolchain installs itself on the first cargo call)
setup:
    {{ ui }} install --frozen-lockfile

# Print the version of every tool the project needs
doctor:
    rustup --version
    cargo --version
    node --version
    pnpm --version
    just --version

# Run the desktop app with live reload
dev:
    {{ ui }} tauri dev

# Format Rust and frontend code
fmt:
    cargo fmt --all
    {{ ui }} format

# Fail if anything is not formatted
fmt-check:
    cargo fmt --all --check
    {{ ui }} format:check

# The app binary embeds the frontend, so clippy on it needs a built ui/dist
lint: build-ui
    cargo clippy --workspace --all-targets -- -D warnings
    {{ ui }} lint

# Unit tests, Rust and frontend
test: build-ui
    cargo test --workspace
    {{ ui }} test

# Regenerate ui/src/app/core/ipc/bindings.ts from the Rust commands
bindings:
    cargo test -p dblit-app --lib -- --ignored write_bindings

build-ui:
    {{ ui }} build

# Installer for the current platform
bundle:
    {{ ui }} tauri build

# Licences, advisories and allowed sources for Rust crates; known vulnerabilities in npm packages
audit:
    cargo deny check
    {{ ui }} audit --prod

# Everything CI checks
ci: fmt-check lint test
