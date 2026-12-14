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

feature-matrix:
    cargo clippy -j 2 -p simulator --no-default-features --features rest --all-targets -- -D warnings
    cargo build -j 2 -p simulator --no-default-features --features rest
    cargo test -j 2 -p simulator --no-default-features --features rest
    cargo build -j 2 -p simulator
    cargo build -j 2 -p simulator --features full

m4-e2e:
    cargo test -j 2 -p simulator --test driver_manager
    cargo test -j 2 -p simulator --test config_api
    cargo test -j 2 -p simulator --test iec104_e2e
    cargo test -j 2 -p simulator --test iec104_third_party
    cargo test -j 2 -p simulator --test feature_gates

gate-full: gate m3-e2e m4-e2e feature-matrix
