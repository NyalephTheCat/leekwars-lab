set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# Everything CI checks.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo test --workspace --all-features
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
    cargo deny check

# Tests (those needing PostgreSQL start throwaway clusters, or skip without the binaries).
test:
    cargo test --workspace --all-features

# Start the user-level ledger cluster (~/.local/share/leekwars/pg, port 5433; created on first use).
db-start:
    cargo run --release -q -p lab -- db init
    cargo run --release -q -p lab -- db start

# Stop the user-level ledger cluster.
db-stop:
    cargo run --release -q -p lab -- db stop

# Install the `lab` binary.
install:
    cargo install --locked --path crates/lab

# Serve the book.
book:
    mdbook serve --open
