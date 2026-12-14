set shell := ["bash", "-uc"]

fmt:
    cargo fmt --all -- --check

clippy:
    cargo clippy --workspace --all-targets -- -D warnings

test:
    cargo test -j 2 --workspace

schema-check:
    python3 tools/check_schema.py

gate: fmt clippy test schema-check

gate-full: gate
