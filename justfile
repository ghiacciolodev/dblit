# Project commands. CI calls these same recipes, so a green `just ci` locally means a green CI run.

set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

# The Tauri CLI runs from ui/ (where it is installed) but the Rust app lives in crates/app.
export TAURI_APP_PATH := justfile_directory() / "crates" / "app"
export TAURI_FRONTEND_PATH := justfile_directory() / "ui"

ui := "pnpm --dir ui"

# List the recipes
default:
    @just --list

dev_tool := "cargo run -q -p dblit-test-support --bin dev --"
compose := "docker compose -f dev/compose.yaml --env-file .env"

# First setup: frontend dependencies, .env with random passwords, certificates and sample data
# (the Rust toolchain installs itself on the first cargo call)
setup: && env certs seed
    {{ ui }} install --frozen-lockfile

# Regenerate the shop sample: samples/*.sqlite|duckdb and the SQL the containers load (fixed seed)
seed:
    {{ dev_tool }} seed

# Create .env from .env.example with random passwords; an existing .env is kept
env:
    {{ dev_tool }} env

# Regenerate the development CA and certificates in dev/certs
certs:
    {{ dev_tool }} certs

# A key pair for the development SSH bastion, in dev/ssh/keys (ignored by git)
ssh-keys:
    {{ dev_tool }} ssh-keys

# Start Postgres and MySQL with the sample data and wait until they accept connections
db-up:
    {{ compose }} up -d --wait postgres mysql

# Also start the Postgres that only accepts TLS (port 54321) and the SSH bastion (port 2222)
# with the Postgres behind it
db-up-all: ssh-keys
    {{ compose }} --profile tls --profile ssh up -d --wait

db-down:
    {{ compose }} --profile tls --profile ssh down

# Delete the containers' data and start again from the sample
db-reset: && seed db-up
    {{ compose }} --profile tls --profile ssh down -v

# Print the version of every tool the project needs and the size of the build cache
doctor: && cache-size
    rustup --version
    cargo --version
    node --version
    pnpm --version
    just --version

# Cargo keeps every old build next to the new one; each DuckDB build adds about 3 GB, so the
# cache only shrinks with `just clean`.
max_cache_gb := "15"

# Size of the Rust build cache, with a hint when it is time to clean it
[windows]
cache-size:
    @if (Test-Path target) { $gb = (Get-ChildItem target -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum / 1GB; 'target/: {0:N1} GB' -f $gb; if ($gb -gt {{ max_cache_gb }}) { 'Over {{ max_cache_gb }} GB: run `just clean`' } } else { 'target/: empty' }

# Size of the Rust build cache, with a hint when it is time to clean it
[unix]
cache-size:
    @if [ -d target ]; then kb=$(du -sk target | cut -f1); echo "target/: $((kb / 1048576)) GB"; if [ "$kb" -gt $(({{ max_cache_gb }} * 1048576)) ]; then echo "Over {{ max_cache_gb }} GB: run \`just clean\`"; fi; else echo "target/: empty"; fi

# Delete the Rust build cache; the next build recompiles everything (about 5 minutes)
clean:
    cargo clean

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

# Integration tests against real Postgres and MySQL in containers (needs Docker)
test-int:
    cargo test -p dblit-core --features integration --test integration -- --test-threads 1

# Ask the assistant every question in evals/shop.toml (needs Ollama and the model); extra flags
# go to `dblit-cli eval`, for example `just eval --limit 5` or `just eval --model qwen3:8b`
eval *args:
    cargo run -q -p dblit-cli -- eval samples/shop.sqlite {{ args }}

# The prompt-injection questions: the shop with reviews whose values give the model orders
eval-hostile *args:
    cargo run -q -p dblit-cli -- eval samples/shop-hostile.sqlite --dataset evals/shop-hostile.toml {{ args }}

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
