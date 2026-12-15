//! Quality projection for protocol faces that cannot carry a quality field.
//!
//! D37 splits the faces in two: OPC UA maps quality onto a StatusCode and
//! IEC 104 onto QDS, and both do that inside their own drivers. The remaining
//! faces (Modbus TCP/RTU, S7, EtherNet/IP, MELSEC, FINS, PMU, DLMS) have no
//! quality field on the wire at all, so a degraded value would otherwise reach
//! the client indistinguishable from a healthy one.
//!
//! [`QualityWatcher`] closes that gap without inventing wire semantics: the
//! projected value is unchanged, and each degradation *episode* of a point is
//! warned about once. An episode ends when the point reads `Good` again, so a
//! recovery followed by a new fault warns again (D63).

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use sim_core::quality::Quality;

/// Tracks which projected points are currently inside a degradation episode.
///
/// Keyed by `device.variable` rather than by driver: the same bad point read
/// over Modbus, S7 and REST is one fault, and whoever projects it first reports
/// it. `SimulationState` owns the single instance protocol faces read through.
pub struct QualityWatcher {
    degraded: Mutex<HashSet<String>>,
    /// Mirror of `degraded.len()`, read before locking so the healthy case
    /// (which is every read of every point that is not faulty) costs one atomic
    /// load instead of a lock plus a key allocation.
    ///
    /// Acquire/Release pairs the guard with the set it mirrors (both are written
    /// inside the lock, so a thread that observes a non-zero count also sees the
    /// set). A thread that reads a stale zero skips the lock, which can only
    /// delay *closing* an episode until its next read; protocol faces poll
    /// continuously, so recovery is still observed. Opening an episode always
    /// warns, because the warning is emitted by the thread that inserted under
    /// the lock — not by the reader that skipped it.
    count: AtomicUsize,
}

impl Default for QualityWatcher {
    fn default() -> Self {
        Self {
            degraded: Mutex::new(HashSet::new()),
            count: AtomicUsize::new(0),
        }
    }
}

impl QualityWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one projection of `device.variable` at `quality`, warning on
    /// stderr when this read opens a new degradation episode.
    ///
    /// Takes the halves separately so a healthy read never builds a key: a
    /// Modbus FC3 of 125 registers is 125 calls per request.
    pub fn check(&self, face: &str, device: &str, variable: &str, quality: Quality) {
        if quality == Quality::Good && self.count.load(Ordering::Acquire) == 0 {
            return;
        }
        let point = format!("{device}.{variable}");
        let mut degraded = self
            .degraded
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if quality == Quality::Good {
            // Recovery closes the episode so a later fault is reported again.
            if degraded.remove(point.as_str()) {
                self.count.store(degraded.len(), Ordering::Release);
            }
            return;
        }
        if degraded.insert(point.clone()) {
            self.count.store(degraded.len(), Ordering::Release);
            eprintln!(
                "warning: [{face}] point {point} is {} and has no quality field on this protocol; serving the last value",
                quality_slug(quality)
            );
        }
    }

    /// Returns `true` only when this read **opens** a new degradation episode,
    /// without printing. Used by tests and by callers that own their logging.
    pub fn observe(&self, point: &str, quality: Quality) -> bool {
        let mut degraded = self
            .degraded
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if quality == Quality::Good {
            degraded.remove(point);
            self.count.store(degraded.len(), Ordering::Release);
            return false;
        }
        let fresh = degraded.insert(point.to_string());
        self.count.store(degraded.len(), Ordering::Release);
        fresh
    }

    /// Points currently inside a degradation episode, sorted.
    pub fn degraded_points(&self) -> Vec<String> {
        let degraded = self
            .degraded
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut points: Vec<String> = degraded.iter().cloned().collect();
        points.sort();
        points
    }
}

fn quality_slug(quality: Quality) -> &'static str {
    match quality {
        Quality::Good => "good",
        Quality::Uncertain => "uncertain",
        Quality::Bad => "bad",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D37/D63: one warning per degradation episode, none while it lasts, and
    /// a fresh one after recovery. This is the whole contract of the watcher.
    #[test]
    fn a_degradation_episode_is_reported_once() {
        let watcher = QualityWatcher::new();
        assert!(
            !watcher.observe("dev1.value", Quality::Good),
            "healthy reads never warn"
        );
        assert!(
            watcher.observe("dev1.value", Quality::Bad),
            "the first bad read opens the episode"
        );
        assert!(
            !watcher.observe("dev1.value", Quality::Bad),
            "sustained degradation must not repeat (200 ms tick would flood the log)"
        );
        assert!(!watcher.observe("dev1.value", Quality::Uncertain));
        assert_eq!(watcher.degraded_points(), vec!["dev1.value".to_string()]);

        assert!(
            !watcher.observe("dev1.value", Quality::Good),
            "recovery is not a degradation event"
        );
        assert!(
            watcher.degraded_points().is_empty(),
            "recovery closes the episode"
        );
        assert!(
            watcher.observe("dev1.value", Quality::Bad),
            "a fault after recovery is a new episode and warns again"
        );
    }

    #[test]
    fn episodes_are_tracked_per_point() {
        let watcher = QualityWatcher::new();
        assert!(watcher.observe("dev1.a", Quality::Bad));
        assert!(watcher.observe("dev1.b", Quality::Uncertain));
        assert!(!watcher.observe("dev1.a", Quality::Bad));
        // Recovering one point must not clear another one's episode.
        assert!(!watcher.observe("dev1.a", Quality::Good));
        assert_eq!(watcher.degraded_points(), vec!["dev1.b".to_string()]);
        assert!(watcher.observe("dev1.a", Quality::Bad));
    }

    /// `check` is the face-facing entry point: it prints on a new episode and
    /// stays silent afterwards, driven by the same state `observe` uses.
    #[test]
    fn check_shares_state_with_observe() {
        let watcher = QualityWatcher::new();
        watcher.check("modbus", "dev1", "value", Quality::Bad);
        assert!(
            !watcher.observe("dev1.value", Quality::Bad),
            "check must have opened the episode observe reads"
        );
        assert_eq!(watcher.degraded_points(), vec!["dev1.value".to_string()]);
    }

    /// The healthy fast path must not take the lock or allocate a key, and it
    /// must stay that way after an episode closes (otherwise every protocol
    /// read pays for a fault that ended).
    #[test]
    fn the_fast_path_reopens_after_every_point_recovers() {
        let watcher = QualityWatcher::new();
        watcher.check("s7", "dev1", "a", Quality::Bad);
        assert_eq!(watcher.degraded_points(), vec!["dev1.a".to_string()]);
        watcher.check("s7", "dev1", "a", Quality::Good);
        assert!(watcher.degraded_points().is_empty(), "episode closed");
        // Still exactly one entry after a fresh fault, i.e. the counter did not
        // drift and the fast path did not swallow the new episode.
        watcher.check("s7", "dev1", "a", Quality::Uncertain);
        assert_eq!(watcher.degraded_points(), vec!["dev1.a".to_string()]);
    }
}
