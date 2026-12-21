set shell := ["bash", "-uc"]

fmt:
    cargo fmt --all -- --check

clippy:
    cargo clippy -j 2 --workspace --all-targets -- -D warnings

test:
    cargo test -j 2 --workspace

web-test:
    node --test crates/simulator/web/test/generation.test.mjs

schema-check:
    python3 tools/check_schema.py

# apps/desktop-console is excluded from the workspace (Tauri must stay out of
# the main lock file), so its tests have to be wired into the gate explicitly.
desktop-console:
    cargo fmt --manifest-path apps/desktop-console/core/Cargo.toml -- --check
    cargo clippy -j 2 --manifest-path apps/desktop-console/core/Cargo.toml --all-targets -- -D warnings
    cargo test -j 2 --manifest-path apps/desktop-console/core/Cargo.toml

gate: fmt clippy test web-test schema-check desktop-console

demo-package:
    ./scripts/build-demo-package.sh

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
    cargo build -j 2 -p simulator --no-default-features --features modbus-rtu
    cargo clippy -j 2 -p simulator --features full --all-targets -- -D warnings
    # T6.7: the full tier must run the **unit** tests too. `cargo build --features full`
    # never compiles a test target, and `gate`'s workspace test only covers the default
    # tier, so a `cfg`-sensitive unit test could be red in full and stay invisible to the
    # gate (this is exactly how the stale registry assertion slipped through M5).
    cargo test -j 2 -p simulator --features full --lib
    # The RTU face must stay out of the default build: serialport only appears
    # when modbus-rtu is enabled, so this lookup has to fail on default features.
    ! cargo tree -p simulator -i serialport
    cargo tree -p simulator --features modbus-rtu -i serialport
    # D124: the Lua serial client is opt-in for the same reason, and must pull
    # serialport only when its feature is requested.
    cargo tree -p simulator --features lua-io-serial -i serialport

m4-e2e:
    cargo test -j 2 -p simulator --test driver_manager
    cargo test -j 2 -p simulator --test config_api
    cargo test -j 2 -p simulator --test iec104_e2e
    cargo test -j 2 -p simulator --test iec104_third_party
    cargo test -j 2 -p simulator --test feature_gates

# M5 protocol faces. Each case lands with its task; keep the recipe name stable
# so gate-full grows instead of being rewritten.
m5-e2e:
    cargo test -j 2 -p simulator --features modbus-rtu --test modbus_rtu_e2e
    cargo test -j 2 -p simulator --features modbus-rtu --test run_smoke
    cargo test -j 2 -p simulator --features full --test iec101_e2e
    cargo test -j 2 -p simulator --features full --test pmu_e2e
    cargo test -j 2 -p simulator --features full --test s7_e2e
    cargo test -j 2 -p simulator --features full --test eip_e2e
    cargo test -j 2 -p simulator --features full --test melsec_e2e
    cargo test -j 2 -p simulator --features full --test fins_e2e
    cargo test -j 2 -p simulator --features full --test dlms_e2e
    cargo test -j 2 -p simulator --features full --test run_smoke
    cargo test -j 2 -p simulator --test migration
    cargo test -j 2 -p simulator --test differential
    cargo test -j 2 -p simulator --test examples
    cargo test -j 2 -p simulator --test quality_projection

# M6-A protocol-coverage closure: IEC104 link supervision (T6.3/T6.15) and the
# OPC UA security surface + subscriptions (T6.11/T6.11a). Keep this recipe and
# grow gate-full, rather than folding new faces into m3/m4/m5.
m6a-e2e:
    cargo test -j 2 -p simulator --test iec104_flow
    cargo test -j 2 -p simulator --test iec104_e2e
    cargo test -j 2 -p simulator --test iec104_third_party
    cargo test -j 2 -p simulator --test opcua_e2e
    cargo test -j 2 -p simulator --test opcua_security_e2e

# M6-B: non-numeric projection (bytes -> m_bo_na_1) and SQ=1 packing (iec104),
# the S7 type/lifecycle test debt (s7_types, s7_lifecycle), the EIP faces
# (eip_types, eip_rebuild, eip_io), and the T6.14 boundary collection
# (intervals: per-point cadence; dlms_lifecycle: object projection + pre-AARQ).
# T6.14's Modbus cases ride m3-e2e's modbus_e2e and m5-e2e's modbus_rtu_e2e,
# and its MELSEC/FINS rebuild cases ride m5-e2e, so they are not repeated here.
m6b-e2e:
    cargo test -j 2 -p simulator --test iec104_types
    cargo test -j 2 -p sim-core --test intervals
    cargo test -j 2 -p simulator --features full --test dlms_lifecycle
    cargo test -j 2 -p simulator --features full --test mapping_guardrails
    cargo test -j 2 -p simulator --features full --test s7_types
    cargo test -j 2 -p simulator --features full --test s7_lifecycle
    cargo test -j 2 -p simulator --features full --test eip_types
    cargo test -j 2 -p simulator --features full --test eip_rebuild
    cargo test -j 2 -p simulator --features full --test eip_io

# T6.9: every M5 face ships a complete example, and each example actually
# starts (ports rewritten, serial faces on a pty). `schema-check` in `gate`
# validates the same files against the plant schema.
examples-e2e:
    cargo test -j 2 -p simulator --features full --test examples_faces

# M7 configuration API + embedded console. `config_crud_e2e` freezes the
# REST contract, `web_e2e` freezes the embedded assets/CSP; the validation
# tests cover C1/C2/C5/C6 and disabled projections.
hmi-e2e:
    cargo test -j 2 -p simulator --test hmi_adapter_e2e

lua-io-e2e:
    cargo test -j 2 -p sim-lua --features io-serial --test io_serial

m7-e2e:
    cargo test -j 2 -p sim-core --test config_validation
    cargo test -j 2 -p sim-core --test driver_point_scope
    cargo test -j 2 -p sim-core --test device_enabled
    cargo test -j 2 -p sim-lua --test disabled_device
    cargo test -j 2 -p simulator --test config_crud_e2e
    cargo test -j 2 -p simulator --test web_e2e
    cargo test -j 2 -p simulator --test toggle_matrix
    cargo test -j 2 -p simulator --test driver_validation
    cargo test -j 2 -p simulator --features "modbus,s7,rest" --test disabled_projection

# T3.1c: the S7-200 PPI serial face. `s7ppi_e2e` drives the slave with hand-built
# frames over a socat pty; `s7ppi_interop` drives the same slave with python-snap7's
# own PPIClient and prints SKIP (rather than passing silently) when
# SIM_PYTHON_SNAP7_DIR is unset — docs/verification.md records which ran.
# The lib case pins the frame/PDU vectors that need no line at all.
s7ppi-e2e:
    cargo test -j 2 -p simulator --features s7-ppi --test s7ppi_e2e
    cargo test -j 2 -p simulator --features s7-ppi --test s7ppi_interop
    cargo test -j 2 -p simulator --features full --lib s7ppi

# T3.2f: DL/T 645-2007 meter slave. `dlt645_e2e` drives both the TCP wrapper
# and a serial pty with an independently written master; the lib case pins the
# frame/DI/BCD vectors that need no line at all.
dlt645-e2e:
    cargo test -j 2 -p simulator --features dlt645 --test dlt645_e2e
    cargo test -j 2 -p simulator --features full --lib dlt645

gate-full: gate m3-e2e m4-e2e m5-e2e m6a-e2e m6b-e2e m7-e2e hmi-e2e s7ppi-e2e dlt645-e2e examples-e2e feature-matrix
