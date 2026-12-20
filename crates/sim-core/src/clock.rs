use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Timelike;

use crate::config::{ClockMode, SimulationCfg};

const DAY_SEC: f64 = 86_400.0;

/// Seconds since local midnight for the machine's current wall-clock time.
///
/// `chrono::Local` reads the operating system timezone (including `TZ` on
/// Unix), so this is the operator's local clock rather than a fixed offset.
pub fn host_local_day_sec() -> Option<u32> {
    Some(chrono::Local::now().time().num_seconds_from_midnight())
}

#[derive(Debug, Clone)]
pub struct ClockState {
    pub mode: ClockMode,
    pub time_scale: f64,
    pub epoch_ms: i64,
    pub sim_time_s: f64,
    /// Local wall-clock seconds since midnight when the process started. The
    /// simulator advances this with `sim_time_s`, so scripts that need a
    /// day/night phase share one clock instead of each reading the host clock.
    pub local_day_sec_at_start: Option<u32>,
}

impl ClockState {
    pub fn from_config(config: &SimulationCfg) -> Self {
        let epoch_ms = config.epoch_ms.unwrap_or_else(|| match config.clock {
            ClockMode::Real => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
            ClockMode::Virtual => 0,
        });
        Self {
            mode: config.clock,
            time_scale: config.time_scale,
            epoch_ms,
            sim_time_s: 0.0,
            local_day_sec_at_start: host_local_day_sec(),
        }
    }

    pub fn advance_virtual(&mut self, tick_ms: u64) -> f64 {
        let dt = (tick_ms as f64 / 1000.0) * self.time_scale;
        self.sim_time_s += dt;
        dt
    }

    pub fn advance_real(&mut self, elapsed_s: f64, tick_ms: u64) -> f64 {
        let max_dt = 2.0 * tick_ms as f64 / 1000.0;
        let dt = elapsed_s.min(max_dt).max(0.0) * self.time_scale;
        self.sim_time_s += dt;
        dt
    }

    pub fn now_s(&self) -> f64 {
        self.sim_time_s
    }

    pub fn now_ms(&self) -> i64 {
        self.epoch_ms + (self.sim_time_s * 1000.0).floor() as i64
    }

    /// Local wall-clock seconds since midnight (`0..86399`), advanced by the
    /// simulation clock. `None` keeps the capability unavailable so scripts can
    /// fall back without failing to start.
    pub fn local_day_sec(&self) -> Option<u32> {
        self.local_day_sec_at_start
            .map(|start| (start as f64 + self.sim_time_s).rem_euclid(DAY_SEC).floor() as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_clock_uses_fixed_dt() {
        let mut clock = ClockState {
            mode: ClockMode::Virtual,
            time_scale: 2.0,
            epoch_ms: 1000,
            sim_time_s: 0.0,
            local_day_sec_at_start: Some(0),
        };
        assert_eq!(clock.advance_virtual(100), 0.2);
        assert!((clock.now_s() - 0.2).abs() < 1e-9);
        assert_eq!(clock.now_ms(), 1200);
    }

    #[test]
    fn real_clock_clamps_large_elapsed() {
        let mut clock = ClockState {
            mode: ClockMode::Real,
            time_scale: 1.0,
            epoch_ms: 0,
            sim_time_s: 0.0,
            local_day_sec_at_start: None,
        };
        assert_eq!(clock.advance_real(10.0, 100), 0.2);
    }

    #[test]
    fn local_day_sec_follows_simulation_time_and_wraps() {
        let mut clock = ClockState {
            mode: ClockMode::Virtual,
            time_scale: 1.0,
            epoch_ms: 0,
            sim_time_s: 0.0,
            local_day_sec_at_start: Some(86_390),
        };
        assert_eq!(clock.local_day_sec(), Some(86_390));
        clock.advance_virtual(20_000);
        assert_eq!(clock.local_day_sec(), Some(10));

        clock.local_day_sec_at_start = None;
        assert_eq!(clock.local_day_sec(), None);
    }
}
