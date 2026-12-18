//! T6.14: per-point `interval_ms` multi-rate refresh.
//!
//! v1 locked this behaviour with `integration_intervals.rs`, which spawned the
//! binary and polled REST for ~3.6 s of wall clock. v2 keeps the same contract
//! but drives the scheduler directly on the **virtual** clock, so the cadence is
//! exact instead of statistical: no polling window, no tolerance band, and a
//! regression shows up as a wrong value on a named tick rather than as a change
//! count that happens to fall outside a range.
//!
//! The semantics under test (`Runtime::new` + `SourceRuntime::due`):
//!   * `interval_ms` defaults to the owning device's `tick_ms`;
//!   * the effective interval is rounded **up** to a whole number of device
//!     ticks, so a sub-tick or off-grid interval can never tick twice within one
//!     device tick;
//!   * an unmapped interval is not a pause: the source still refreshes every
//!     device tick;
//!   * a point that is not due keeps its previous value (it is never zeroed or
//!     advanced early).
//!
//! Rounding bounds how often a source may move; it does **not** guarantee that
//! the first move lands on the first grid point. When one plant mixes device
//! ticks, the loop runs at their gcd and a slow device's first refresh slips one
//! loop step (see `devices_with_different_ticks_run_at_their_own_rate`, which
//! pins the artifact and points at `architecture.md` §5.3 for the mechanism).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sim_core::config::ClockMode;
use sim_core::model::Model;
use sim_core::runtime::Runtime;
use sim_core::scheduler::Scheduler;
use sim_core::value::Value;

fn temp_config(name: &str, content: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "simulator-v2-intervals-{}-{name}",
        std::process::id()
    ));
    fs::write(&path, content).unwrap();
    path
}

/// A virtual-clock scheduler over `config`. The epoch is pinned to 0 so the
/// first source tick lands at `t = 0.0` exactly.
fn virtual_scheduler(path: &Path) -> Scheduler {
    let mut model = Model::load(path).unwrap();
    model.simulation.clock = ClockMode::Virtual;
    model.simulation.epoch_ms = Some(0);
    Scheduler::new(Runtime::new(Arc::new(model)).unwrap())
}

fn float_of(scheduler: &Scheduler, device: &str, variable: &str) -> f64 {
    match scheduler
        .runtime
        .value(device, variable)
        .map(|value| value.value.clone())
    {
        Some(Value::Float(value)) => value,
        other => panic!("{device}.{variable}: expected a float, got {other:?}"),
    }
}

/// One bench device, three ramps that differ only in `interval_ms`.
fn bench_config(name: &str, tick_ms: u64, body: &str) -> PathBuf {
    temp_config(
        name,
        &format!(
            r#"
version: 1
plant: {{ id: intervals }}
simulation: {{ tick_ms: 1000, clock: real }}
device_types:
  bench:
    variables:
{body}
devices:
  - {{ id: dev1, type: bench, tick_ms: {tick_ms} }}
"#
        ),
    )
}

/// A ramp that climbs by `step` from 0 on every *effective* tick.
fn ramp(id: &str, step: u64, interval: Option<u64>) -> String {
    let interval = interval
        .map(|value| format!(", interval_ms: {value}"))
        .unwrap_or_default();
    format!(
        "      - {{ id: {id}, type: f32, kind: measurement, access: R, owner: source, default: 0,\n\
         \x20         source: {{ ramp: {{ step: {step}, min: 0, max: 1000000 }} }}{interval} }}"
    )
}

#[test]
fn interval_ms_gives_two_points_on_one_device_independent_cadence() {
    // 20 ms device tick: fast refreshes every tick, slow every 200 ms (10 ticks).
    let path = bench_config(
        "multi-rate",
        20,
        &format!(
            "{}\n{}\n{}",
            ramp("fast", 1, Some(20)),
            ramp("slow", 100, Some(200)),
            ramp("unmapped", 1, None)
        ),
    );
    let mut scheduler = virtual_scheduler(&path);
    assert_eq!(
        scheduler.base_tick_ms(),
        20,
        "single device -> gcd of one tick"
    );

    let mut fast_changes = 0usize;
    let mut slow_changes = 0usize;
    let mut unmapped_changes = 0usize;
    let mut prev = (0.0f64, 0.0f64, 0.0f64);
    // 21 steps: t = 0.00, 0.02, … 0.40 — two slow intervals plus the t=0 tick.
    for step in 0..21 {
        scheduler.step_virtual().unwrap();
        let now = (
            float_of(&scheduler, "dev1", "fast"),
            float_of(&scheduler, "dev1", "slow"),
            float_of(&scheduler, "dev1", "unmapped"),
        );
        if step > 0 {
            fast_changes += usize::from(now.0 != prev.0);
            slow_changes += usize::from(now.1 != prev.1);
            unmapped_changes += usize::from(now.2 != prev.2);
        }
        // Exact per-step values, not a range: `interval_ms: 200` on a 20 ms tick
        // is 10 device ticks, so the staircase is fully determined.
        assert_eq!(now.0, (step + 1) as f64, "fast at step {step}");
        assert_eq!(
            now.1,
            ((step / 10) + 1) as f64 * 100.0,
            "slow at step {step}"
        );
        assert_eq!(now.2, (step + 1) as f64, "unmapped follows the device tick");
        prev = now;
    }
    assert_eq!(fast_changes, 20, "fast must move on every device tick");
    assert_eq!(slow_changes, 2, "200 ms over 400 ms of sim time = 2 jumps");
    assert_eq!(unmapped_changes, 20, "no interval_ms = per-tick refresh");

    fs::remove_file(path).ok();
}

#[test]
fn interval_ms_is_rounded_up_to_a_whole_device_tick() {
    // The rounding rule lives in `Runtime::new`: `interval_ms` becomes
    // ceil(interval / tick) * tick. A float-tick boundary is exactly where its
    // `>= interval - 1e-9` epsilon does real work, so the rule is checked where
    // it is computed rather than by probing the comparison across its own
    // rounding edge. The cadence consequence of the same rule, driven on the
    // virtual clock, is `interval_ms_rounds_up_to_a_whole_device_tick` below.
    let cases = [(30u64, 20u64, 2u64), (50, 20, 3), (10, 100, 1)];
    for (interval_ms, tick_ms, expected_ticks) in cases {
        let path = bench_config(
            &format!("round-{interval_ms}on{tick_ms}"),
            tick_ms,
            &ramp("value", 1, Some(interval_ms)),
        );
        let mut model = Model::load(&path).unwrap();
        model.simulation.clock = ClockMode::Virtual;
        model.simulation.epoch_ms = Some(0);
        let runtime = Runtime::new(Arc::new(model)).unwrap();
        assert_eq!(
            runtime.devices["dev1"].sources[0]
                .as_ref()
                .expect("source-owned variable")
                .interval_ticks,
            expected_ticks,
            "interval_ms {interval_ms} on a {tick_ms} ms tick"
        );
        fs::remove_file(path).ok();
    }
}

#[test]
fn interval_ms_rounds_up_to_a_whole_device_tick() {
    // 50 ms on a 20 ms tick rounds to 60 ms: the source may only advance on
    // every third device tick, never twice in one tick and never a beat early.
    let path = bench_config("round-up", 20, &ramp("value", 1, Some(50)));
    let mut scheduler = virtual_scheduler(&path);

    let mut last = -1.0f64;
    let mut advances = Vec::new();
    for step in 0..12 {
        scheduler.step_virtual().unwrap();
        let value = float_of(&scheduler, "dev1", "value");
        assert!(
            value >= last,
            "step {step}: a ramp never goes backwards ({last} -> {value})"
        );
        if value != last {
            advances.push(step);
            last = value;
        }
    }
    assert_eq!(
        advances,
        vec![0, 3, 6, 9],
        "interval_ms 50 on tick 20 must act as 60 ms"
    );

    fs::remove_file(path).ok();
}

#[test]
fn interval_ms_below_the_device_tick_acts_as_one_tick() {
    // Clamping happens by rounding up, not by error: 10 ms on a 100 ms tick is
    // one device tick, so the point moves every step and the run still starts.
    let path = bench_config("sub-tick", 100, &ramp("value", 1, Some(10)));
    let mut scheduler = virtual_scheduler(&path);

    for step in 0..5 {
        scheduler.step_virtual().unwrap();
        assert_eq!(
            float_of(&scheduler, "dev1", "value"),
            (step + 1) as f64,
            "sub-tick interval must refresh every device tick at step {step}"
        );
    }

    fs::remove_file(path).ok();
}

#[test]
fn real_clock_jitter_does_not_skip_a_default_source_tick() {
    // Regression (D112): the source gate used to compare `t - last_t` against
    // the interval with a 1 ns epsilon. A real 1 s tick lands a few
    // microseconds short of 1.0 s, so every default source refreshed only on
    // every second device tick and a 100k-point subscription delivered ~60k
    // changes/s instead of 100k. The gate now counts device ticks, so the
    // cadence is exact on both clocks.
    let path = bench_config("jitter-default", 1000, &ramp("value", 1, None));
    let mut model = Model::load(&path).unwrap();
    model.simulation.clock = ClockMode::Real;
    model.simulation.epoch_ms = Some(0);
    let mut scheduler = Scheduler::new(Runtime::new(Arc::new(model)).unwrap());
    for tick in 1..=20 {
        // What the OS actually delivers: 7 us short of the nominal second.
        scheduler.step_real(0.999993).unwrap();
        assert_eq!(
            float_of(&scheduler, "dev1", "value"),
            tick as f64,
            "every device tick must refresh a default source (tick {tick})"
        );
    }

    fs::remove_file(path).ok();
}

#[test]
fn real_clock_jitter_preserves_an_explicit_interval() {
    // interval_ms 2000 on a 1000 ms tick is every second device tick. Under
    // the old wall-time gate the 2 s interval was only reached on the third
    // tick (0.999993 + 0.999993 < 2.0), so 20 ticks produced 7 refreshes
    // instead of 10. Counting ticks keeps the every-second-tick cadence.
    let path = bench_config("jitter-explicit", 1000, &ramp("value", 1, Some(2000)));
    let mut model = Model::load(&path).unwrap();
    model.simulation.clock = ClockMode::Real;
    model.simulation.epoch_ms = Some(0);
    let mut scheduler = Scheduler::new(Runtime::new(Arc::new(model)).unwrap());
    let mut last = 0.0f64;
    let mut refreshes = 0usize;
    for _ in 1..=20 {
        scheduler.step_real(0.999993).unwrap();
        let value = float_of(&scheduler, "dev1", "value");
        if value != last {
            refreshes += 1;
            last = value;
        }
    }
    assert_eq!(
        refreshes, 10,
        "interval_ms 2000 on a 1000 ms tick must refresh every second tick"
    );
    assert_eq!(last, 10.0, "20 jittered ticks = 10 refreshes of step 1");

    fs::remove_file(path).ok();
}

#[test]
fn devices_with_different_ticks_run_at_their_own_rate() {
    // Two devices, 10 ms and 100 ms ticks -> the shared loop runs at their gcd
    // (10 ms) and each device keeps its own beat. This is the shape v1 checked
    // by watching two REST points over one wall-clock window; here the ticks are
    // counted on the virtual clock instead.
    let path = temp_config(
        "two-devices",
        r#"
version: 1
plant: { id: intervals }
simulation: { tick_ms: 1000, clock: real }
device_types:
  fast_bench:
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: { ramp: { step: 1, min: 0, max: 1000000 } } }
  slow_bench:
    variables:
      - { id: value, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: { ramp: { step: 100, min: 0, max: 1000000 } } }
devices:
  - { id: fast_dev, type: fast_bench, tick_ms: 10 }
  - { id: slow_dev, type: slow_bench, tick_ms: 100 }
"#,
    );
    let mut scheduler = virtual_scheduler(&path);
    assert_eq!(
        scheduler.base_tick_ms(),
        10,
        "the loop period is the gcd of the device ticks"
    );

    let mut slow = -1.0f64;
    let mut advances = Vec::new();
    for step in 0..101 {
        scheduler.step_virtual().unwrap();
        assert_eq!(
            float_of(&scheduler, "fast_dev", "value"),
            (step + 1) as f64,
            "the 10 ms device moves on every loop step (step {step})"
        );
        let slow_now = float_of(&scheduler, "slow_dev", "value");
        if slow_now != slow {
            advances.push(step);
            slow = slow_now;
        }
    }

    // The slow device advances on every one of its own 100 ms ticks. The loop
    // runs at the 10 ms gcd, so after the first tick (t=0.01) the slow device
    // is next due at t=0.10 — nine loop steps later, not ten, because its grid
    // starts at t=0 while the loop's first step lands at t=0.01. That one-off
    // 90 ms first interval is the only startup artifact; every later interval
    // is exactly 100 ms. Before D112 the source gate compared wall time against
    // the interval, so this 0.09 s gap failed `>= 0.1 - 1e-9` and the beat at
    // step 9 was lost entirely (the second advance only came at step 19).
    assert_eq!(
        advances,
        vec![0, 9, 19, 29, 39, 49, 59, 69, 79, 89, 99],
        "the 100 ms device advances on every one of its ticks after the first"
    );
    assert_eq!(
        slow, 1_100.0,
        "101 loop steps = 11 slow refreshes of step 100"
    );

    fs::remove_file(path).ok();
}

#[test]
fn model_rejects_interval_ms_on_a_client_owned_variable() {
    // interval_ms only means anything for a scheduled source; on an externally
    // written point it would silently promise a refresh that never happens.
    let path = temp_config(
        "interval-on-client",
        r#"
version: 1
plant: { id: intervals }
device_types:
  bench:
    variables:
      - { id: value, type: f32, kind: control, access: RW, owner: client, default: 0,
          interval_ms: 500 }
devices:
  - { id: dev1, type: bench }
"#,
    );
    let error = Model::load(&path).unwrap_err().to_string();
    assert!(
        error.contains("interval_ms is only valid for owner: source"),
        "{error}"
    );
    // C2 validates the type declaration even when a device instantiates it,
    // so the first pointer is the type definition that carries the mistake.
    assert!(
        error.contains("/device_types/bench/variables/value"),
        "{error}"
    );

    fs::remove_file(path).ok();
}

#[test]
fn model_rejects_interval_ms_outside_the_supported_range() {
    for value in ["5", "0", "60001"] {
        let path = temp_config(
            &format!("interval-range-{value}"),
            &format!(
                r#"
version: 1
plant: {{ id: intervals }}
device_types:
  bench:
    variables:
      - {{ id: value, type: f32, kind: measurement, access: R, owner: source, default: 0,
          source: {{ ramp: {{ step: 1, min: 0, max: 1000000 }} }}, interval_ms: {value} }}
devices:
  - {{ id: dev1, type: bench }}
"#
            ),
        );
        let error = Model::load(&path).unwrap_err().to_string();
        assert!(
            error.contains("interval_ms") && error.contains("must be between 10 and 60000"),
            "interval_ms {value}: {error}"
        );
        fs::remove_file(path).ok();
    }
}
