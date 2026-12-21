# Modbus TCP / UDP / RTU-over-TCP client over `ctx.io` (live slave example)

Two simulator devices read a Modbus TCP slave through the opt-in Lua client
transport (`lua.io.enable: true`, `ctx.io`):

| Device | Unit | Function | Addresses | Access |
|---|---:|---|---|---|
| `u1` | 1 | FC04 (input registers) | 0..5 | read-only (no holding registers on this slave) |
| `u2` | 2 | FC03 (holding registers) | 0..3 | read + FC06 single-register write |

`retry.lua` is copied from rs-iot `stdlib_seed/util/retry.lua` (MIT, vendored
from freeioe). `modbus.lua` does MBAP framing, adapted from rs-iot
`examples/lua-scripts/modbus-like/main.lua`.

Full `ctx.io` reference (API, timing model, TCP/UDP/serial examples,
troubleshooting): [`docs/lua-io.md`](../../docs/lua-io.md).

## Run

```bash
simulator check examples/modbus-lua-io/plant.yaml
simulator run examples/modbus-lua-io/plant.yaml
```

The slave address and port are in `lua.io.allow`, `devices[].params` (`framing:
tcp | rtu`, default `tcp`; `transport: tcp | udp`, default `tcp`; `framing: rtu`
forces TCP and appends the Modbus CRC16), and the REST bind is `127.0.0.1:28080`. This example
needs the external slave, so it is not part of `examples_faces`; `just
schema-check` still validates its schema. The checked-in plant currently uses
`framing: rtu`.

## Reads and writes

Reads are projected into model variables every 300 ms (`u1.ir0..ir5`,
`u2.hr0..hr3`). `ctx.io` is intentionally refused inside `on_write`, so a
client write queues `{addr, value}` and the next `on_tick` sends FC06 and
verifies the echo:

```bash
curl -s http://127.0.0.1:28080/api/v1/values
curl -s -X PUT -H 'Content-Type: application/json' -d '{"value":13107}' \
  http://127.0.0.1:28080/api/v1/values/u2/hr0
curl -s -X PUT -H 'Content-Type: application/json' -d '{"value":17476}' \
  http://127.0.0.1:28080/api/v1/values/u2/hr1
```

`u1` supports an optional `write_probe: true`: at startup the script attempts
FC06 on addr 0/1 (`0x1111`, `0x2222`) once and logs the result. The reference
slave answers `illegal function (0x01)` because unit 1 only exposes FC04 input
registers; the checked-in plant sets it to `false`.
