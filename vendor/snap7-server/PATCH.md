# Local patch: snap7-server 0.1.7

Upstream: <https://github.com/cool0looc/rs-snap7> (MIT, Copyright (c) 2026 cool0looc).
Baseline: crates.io `snap7-server 0.1.7`, git commit
`7dc36ebc9b53f3e02c69f255d7fc3491ae28ee69` (`crates/snap7-server`).
The root manifest pins `=0.1.7` and the vendored crate pins
`snap7-client = "=0.1.7"` so an upstream release cannot silently shadow
the patch.

## Why

`src/dispatch.rs` in 0.1.7 treated every ReadVar/WriteVar item as a
byte-oriented access:

- it ignored `TransportSize::Bit` and `AddressItem::bit_offset`, so
  `DBX n.b` reads returned the whole byte and writes overwrote all
  eight bits instead of merging one;
- it used `AddressItem::length` directly as a byte count, so a WORD
  (`length = 1`, transport `Word`) returned one byte instead of two;
- PLC stop/start requests (`0x28`/`0x29`/`0x2A`) were ACKed without
  updating `DataStore::cpu_state`, and status `0x31` always reported
  RUN.

## Changes

- `handle_read_var`: BIT reads extract the addressed bit and return a
  1-bit data item (transport `0x03`); non-bit reads multiply the element
  count by the transport's element width.
- `handle_write_var`: BIT writes go through the new atomic
  `DataStore::write_bit` (read-modify-write under one lock, so two
  clients changing different bits of the same byte cannot lose one);
  other transports keep writing their payload bytes.
- PLC control commands update `CpuState` using Snap7's client naming
  (`0x28` hot start, `0x29` stop, `0x2A` cold start); status `0x31` and
  SZL `0x0424` report the current state (`0x08` RUN / `0x04` STOP).
- `EventInfo` carries the exact written bytes (`data`), so a write
  callback no longer has to re-read the store and cannot observe a
  later writer's value.
- Read responses are encoded locally so the per-item transport/length
  header matches the returned data.

Everything else (handshake, SZL, clock, DataStore, server accept loop)
is unchanged upstream code.
