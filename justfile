set shell := ["bash", "-uc"]

fmt:
    cargo fmt --all -- --check

clippy:
    cargo clippy -j 2 --workspace --all-targets -- -D warnings

test:
    cargo test -j 2 --workspace

schema-check:
    python3 tools/check_schema.py

gate: fmt clippy test schema-check

m3-e2e:
    cargo test -j 2 -p simulator --test modbus_e2e
    cargo test -j 2 -p simulator --test opcua_e2e
    cargo test -j 2 -p simulator --test rest_e2e
    cargo test -j 2 -p simulator --test cross_protocol
    cargo test -j 2 -p simulator --test run_smoke

gate-full: gate m3-e2e
