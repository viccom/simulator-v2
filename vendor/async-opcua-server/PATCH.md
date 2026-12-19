# Local patch: async-opcua-server 0.19.0

Upstream: <https://github.com/freeopcua/async-opcua> (MPL-2.0; `LICENSE.md`
is the upstream license). Baseline: crates.io `async-opcua-server 0.19.0`,
git commit `9ad28fc011002398f2e8a95696a50408a14531d9`
(`async-opcua-server`). The root manifest pins `async-opcua = "=0.19.0"` and
the simulator dev-deps `async-opcua-client` / `async-opcua-types` to
`=0.19.0`; the vendored crate pins its `async-opcua-*` dependencies to
`=0.19.0` as well, so an upstream release cannot silently shadow the patch.

## Why

`SyncSampler::run_internal` in `src/node_manager/utils/sync_sampler.rs` runs a
100 ms `tokio::time::interval`, ignores the `Instant` returned by
`tick.tick().await`, and records `last_sample = Instant::now()` — the wake
time, a few microseconds after the scheduled tick. Ten ticks later, if the
next tick wakes even slightly earlier than the previous sample did, the item
is still a few microseconds short of `last_sample + sampling_interval` and
misses that tick, waiting a full 100 ms for the next one. A requested 1 s
sampling interval therefore alternates 1000 ms / 1100 ms (measured with the
read-callback histogram in the capacity probe), averaging ~1035–1060 ms.
That caps server-side sampling at ~95–97% of nominal at **any** monitored-item
count (1K, 10K and 100K all lose the same ~3–5%; 100K adds ~1–2% load loss),
which shows up on the client as 92–95% notifications/s and `source_ts` gaps of
2000 ms. The simulation source itself is not at fault: at `tick_ms: 1000`,
100,000/100,000 values change every tick.

`SimpleNodeManagerImpl::init` clamps the sampler loop to at least 100 ms
(`min_sampling_interval_ms.max(100.0)`), so lowering the server limit does
not help. Upstream `master` still had the same `Instant::now()` code as of
2026-12-19 (last change to this file was 2025-09-10).

Upstream PR: <https://github.com/FreeOpcUa/async-opcua/pull/336>
(opened 2026-12-19; delete this vendor directory once a release includes it).

## Changes

`src/node_manager/utils/sync_sampler.rs`, in `run_internal`:

```rust
// before
tick.tick().await;
let now = Instant::now();

// after
let now = tick.tick().await.into_std();
```

`tokio::time::Instant::into_std()` converts tokio's scheduled tick instant
(the return value of `tick.tick().await`) to `std::time::Instant`, so both
the due check and `last_sample` use the tick grid. Everything else is
unchanged upstream code. (`Cargo.toml` only tightens the `async-opcua-*`
dependency versions to `=0.19.0`.)

## Verification

- `cargo test -j 2 --release -p simulator --features opcua --test opcua_capacity -- --ignored --nocapture subscription_100k_items`
  (100K items, `tick_ms: 1000`, 1 s sampling, 30 s): reads **3,000,000**
  (100.0% of nominal, was ~93.7%). With `SIM_OPCUA_CAP_QUEUE_SIZE=10`
  notifications are **2,995,000** (99.8%) and every first-item `source_ts`
  delta is 1000 ms (`{1000: 32}`). With `queue_size=1` notifications stay at
  93.3% because the client publish queue coalesces; that is a client
  subscription parameter, not the sampler.
- 1K-point plant, `tick_ms: 500` ramp source (every tick changes), 1 s
  sampling, 30 s: reads **30,000** (1000/s, 100%), every sample notifies
  (31,000 counted including the drain boundary batch).
- Regression guard: `crates/simulator/tests/opcua_sampler_cadence.rs` asserts
  that a 200 ms sampling interval on a 100 ms sampler loop reads every item at
  the nominal 25 samples in 5 s (patched: **250 reads in 5.00 s**; unpatched:
  **180 reads**, because each sample slips 200 -> 300 ms); `opcua_capacity`
  also asserts reads >= 98% of nominal for sampling intervals >= 1 s.

## Upgrade / exit

When upgrading the `async-opcua` family:

1. Check upstream `async-opcua-server/src/node_manager/utils/sync_sampler.rs`.
2. If upstream now uses the scheduled tick instant, delete this directory and
   the `async-opcua-server` entry under `[patch.crates-io]` in the root
   `Cargo.toml`, bump the `=0.19.0` pins to the new version, and run
   `just gate` plus the capacity probe.
3. Otherwise copy the new `async-opcua-server` version into this directory,
   re-apply the one-line change above, update the `=...` pins and this file,
   and rerun the same checks.
