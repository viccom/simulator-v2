use std::collections::BTreeMap;

use crate::error::Result;
use crate::runtime::Runtime;
use crate::snapshot::Snapshot;

pub struct Scheduler {
    pub runtime: Runtime,
    base_tick_ms: u64,
    next_due_s: BTreeMap<String, f64>,
}

impl Scheduler {
    pub fn new(runtime: Runtime) -> Self {
        let base_tick_ms = runtime
            .devices
            .values()
            .map(|device| device.device.tick_ms)
            .reduce(gcd)
            .unwrap_or(100);
        let next_due_s = runtime.devices.keys().map(|id| (id.clone(), 0.0)).collect();
        Self {
            runtime,
            base_tick_ms,
            next_due_s,
        }
    }

    pub fn base_tick_ms(&self) -> u64 {
        self.base_tick_ms
    }

    pub fn step_virtual(&mut self) -> Result<()> {
        self.runtime.clock.advance_virtual(self.base_tick_ms);
        self.runtime.tick_count += 1;
        let now = self.runtime.clock.now_s();
        let ids: Vec<String> = self.runtime.devices.keys().cloned().collect();
        for id in ids {
            let due = self.next_due_s.get(&id).copied().unwrap_or(0.0);
            if now + 1e-9 >= due {
                self.runtime.update_sources_for_device(&id, now)?;
                let tick_s = self
                    .runtime
                    .devices
                    .get(&id)
                    .map(|device| {
                        device.device.tick_ms as f64 / 1000.0 * self.runtime.clock.time_scale
                    })
                    .unwrap_or(0.0);
                self.next_due_s.insert(id, due + tick_s);
            }
        }
        Ok(())
    }

    pub fn step_virtual_n(&mut self, steps: usize) -> Result<()> {
        for _ in 0..steps {
            self.step_virtual()?;
        }
        Ok(())
    }

    pub fn step_real(&mut self, elapsed_s: f64) -> Result<()> {
        self.runtime
            .clock
            .advance_real(elapsed_s, self.base_tick_ms);
        self.runtime.tick_count += 1;
        let now = self.runtime.clock.now_s();
        let ids: Vec<String> = self.runtime.devices.keys().cloned().collect();
        for id in ids {
            let due = self.next_due_s.get(&id).copied().unwrap_or(0.0);
            if now + 1e-9 >= due {
                self.runtime.update_sources_for_device(&id, now)?;
                let tick_s = self
                    .runtime
                    .devices
                    .get(&id)
                    .map(|device| {
                        device.device.tick_ms as f64 / 1000.0 * self.runtime.clock.time_scale
                    })
                    .unwrap_or(0.0);
                self.next_due_s.insert(id, due + tick_s);
            }
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        self.runtime.snapshot()
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

#[cfg(test)]
mod tests {
    use super::gcd;

    #[test]
    fn gcd_works() {
        assert_eq!(gcd(100, 200), 100);
        assert_eq!(gcd(150, 100), 50);
    }
}
