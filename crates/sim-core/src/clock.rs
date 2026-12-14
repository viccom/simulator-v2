use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{ClockMode, SimulationCfg};

#[derive(Debug, Clone)]
pub struct ClockState {
    pub mode: ClockMode,
    pub time_scale: f64,
    pub epoch_ms: i64,
    pub sim_time_s: f64,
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
        };
        assert_eq!(clock.advance_real(10.0, 100), 0.2);
    }
}
