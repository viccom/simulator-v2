# M5 protocol faces — one complete, runnable example each

`examples/plant.example.yaml` covers the M3/M4 faces (Modbus TCP, OPC UA, IEC 104,
REST). This directory adds one self-contained example for every protocol face
that landed in M5. Each file is a complete plant: read it, run it, point a real
client at it.

| File | Face | Transport / default port | Client hint |
|---|---|---|---|
| `modbus-rtu.yaml` | Modbus RTU slave | serial `/dev/ttyUSB0`, 9600 8N1 | `mbpoll -m rtu -b 9600 -P none -a 1` |
| `iec101.yaml` | IEC 60870-5-101 slave | serial `/dev/ttyUSB1`, 9600 8E1, link addr 1 | any unbalanced 101 master |
| `pmu.yaml` | PMU / synchrophasor | TCP 4712 (mgmt) + 4713 (data), 25 fps | any C37.118 client |
| `s7.yaml` | S7comm server | TCP **1102** (see note) | snap7 / S7 HMI, rack 0 slot 0 |
| `s7ppi.yaml` | S7-200 PPI slave | serial `/dev/ttyUSB2`, 19200 8E1, station 2 | python-snap7 `PPIClient` / rs-snap7 `PpiClient` |
| `eip.yaml` | EtherNet/IP adapter | TCP 44818, implicit TCP 44819 / UDP 2222 | any CIP tag client |
| `melsec.yaml` | MELSEC MC 3E/4E | TCP 5007 | QnU (3E) or iQ-R (4E) client |
| `fins.yaml` | OMRON FINS | UDP 9600 + TCP 9601, node 1 | FINS client on either stack |
| `dlms.yaml` | DLMS/COSEM meter | TCP 4059, SAP 1 | any wrapper-mode DLMS client |
| `dlt645.yaml` | DL/T 645-2007 meter | TCP 2404, station 111111111111 | rs-iot `dlt645Client` / any 645-2007 master |

## Run one

```bash
cargo run -p simulator --features full -- run examples/faces/pmu.yaml
```

`--features full` compiles every face; a default build only has Modbus, OPC UA,
IEC 104, REST and Lua, and `check`/`run` will refuse a face that is not compiled
in rather than silently skipping it.

Each example also enables the REST face on `127.0.0.1:2808x` (the last digit
matches the table order) so the same values can be inspected or written without
a protocol client:

```bash
curl -s localhost:28083/api/v1/drivers | jq
curl -s localhost:28083/api/v1/devices/pmu1/values | jq
```

## Ports

The examples use the conventional port for each protocol **when it is
unprivileged**, so a stock client connects without extra flags: 4712/4713 (PMU),
44818 (EtherNet/IP), 5007 (MC), 9600/9601 (FINS), 4059 (DLMS). S7's real port is
102, which needs root on Linux, so the example uses **1102** — point the client
at 1102 explicitly.

Each file's header comment lists its memory layout (DB/IOA/DM/D registers, COSEM
objects) so you can drive it without reverse-engineering the config.

## Serial faces need a line

`modbus-rtu.yaml`, `iec101.yaml` and `s7ppi.yaml` bind real device paths. Without hardware,
create a virtual pair and edit the `bind:` to the near end:

```bash
socat -d -d pty,raw,echo=0,link=/tmp/ttyV0 \
             pty,raw,echo=0,link=/tmp/ttyV1 &
# then bind "/tmp/ttyV0" and run the master against /tmp/ttyV1
```

Honest limit, same as the e2e suites: a pty carries no parity bits, so 8E1/8N1
differences are configuration- and framing-level only on a virtual line.

## What is verified

- `just schema-check` validates every file here against `schema/plant.schema.yaml`.
- `cargo test -p simulator --features full --test examples_faces` runs
  `simulator check` on each and then **starts** each one (rewriting ports to free
  ones, and substituting a pty for the serial faces), asserting that every
  enabled driver reaches `Running` with a real bind and that `/readyz` answers.
  Protocol behaviour itself is covered by the e2e suites; what these cases add is
  that the shipped example is not merely loadable.
