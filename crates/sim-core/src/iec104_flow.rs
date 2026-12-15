//! IEC 60870-5-104 link supervision parameters (t1/t2/t3, k, w).
//!
//! Parsing lives here rather than inside the driver so `simulator check`
//! rejects an impossible window before any socket is opened — a `k` the sender
//! can never satisfy would otherwise only surface as a link that starts fine
//! and then dies at t1.
//!
//! IEC 101 shares the ASDU definitions but not these timers: an unbalanced 101
//! slave answers polls and implements no link supervision (v1 documents t1/t2/t3
//! as the master's job), so the 101 face must not be made to declare them.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::error::{Error, Result, ValidationError};

/// v1 defaults, expressed in milliseconds: t1 15 s, t2 10 s, t3 20 s.
pub const DEFAULT_T1_MS: u64 = 15_000;
pub const DEFAULT_T2_MS: u64 = 10_000;
pub const DEFAULT_T3_MS: u64 = 20_000;
/// IEC 60870-5-104 recommends k = 12, w = 8.
pub const DEFAULT_K: u64 = 12;
pub const DEFAULT_W: u64 = 8;

/// Validated supervision timers and window sizes for one link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Iec104Flow {
    /// Upper bound a full k-window may stay unacknowledged; past it the peer
    /// is declared dead and the connection is cut.
    pub t1: Duration,
    /// Upper bound before received I-frames get their S-frame acknowledgement.
    pub t2: Duration,
    /// Idle period after which the slave sends TESTFR ACT itself.
    pub t3: Duration,
    /// Max unacknowledged APDUs we may have in flight.
    pub k: u16,
    /// Received-frame count that triggers an immediate S-frame.
    pub w: u16,
}

impl Default for Iec104Flow {
    fn default() -> Self {
        Self {
            t1: Duration::from_millis(DEFAULT_T1_MS),
            t2: Duration::from_millis(DEFAULT_T2_MS),
            t3: Duration::from_millis(DEFAULT_T3_MS),
            k: DEFAULT_K as u16,
            w: DEFAULT_W as u16,
        }
    }
}

impl Iec104Flow {
    /// Read `t1_ms`/`t2_ms`/`t3_ms`/`k`/`w` out of a driver's option map and
    /// enforce the protocol's cross-field rules.
    ///
    /// Units are milliseconds like the rest of v2's timing keys (`tick_ms`,
    /// `push_ms`), so one options block never mixes seconds and milliseconds;
    /// v1 spelled the same three timers in seconds and converts losslessly.
    pub fn from_options(
        options: &BTreeMap<String, serde_yaml::Value>,
        pointer: &str,
    ) -> Result<Self> {
        let defaults = Self::default();
        let number = |key: &str, fallback: u64| -> Result<u64> {
            match options.get(key) {
                None => Ok(fallback),
                Some(value) => value.as_u64().ok_or_else(|| {
                    Error::Validation(ValidationError::new(
                        format!("{pointer}/{key}"),
                        format!("{key} must be a non-negative integer (milliseconds)"),
                    ))
                }),
            }
        };
        let millis = |d: Duration| -> u64 { d.as_millis().try_into().unwrap_or(u64::MAX) };
        let t1_ms = number("t1_ms", millis(defaults.t1))?;
        let t2_ms = number("t2_ms", millis(defaults.t2))?;
        let t3_ms = number("t3_ms", millis(defaults.t3))?;
        let k = number("k", u64::from(defaults.k))?;
        let w = number("w", u64::from(defaults.w))?;
        let checked = |key: &str, value: u64| -> Result<u16> {
            if value == 0 || value > u64::from(u16::MAX) {
                return Err(Error::Validation(ValidationError::new(
                    format!("{pointer}/{key}"),
                    format!("{key} must be between 1 and {}", u16::MAX),
                )));
            }
            Ok(value as u16)
        };
        let k = checked("k", k)?;
        let w = checked("w", w)?;
        let flow = Self {
            t1: Duration::from_millis(t1_ms),
            t2: Duration::from_millis(t2_ms),
            t3: Duration::from_millis(t3_ms),
            k,
            w,
        };
        flow.validate(pointer)?;
        Ok(flow)
    }

    /// Enforce the normative relations between the five numbers.
    ///
    /// `t2 < t1 < t3` is what makes the three timers a supervision scheme
    /// rather than three independent waits: an acknowledgement promised later
    /// than t1 would let the link time out before we answered it, and a t1
    /// not strictly below t3 would have the heartbeat race the escape timer.
    /// `k >= 1` guards against a born-dead send window (`in_flight() < k`
    /// would be permanently false), and `w <= floor(2k/3)` keeps our own
    /// acknowledgements ahead of the peer's send window.
    pub fn validate(&self, pointer: &str) -> Result<()> {
        if self.t2 >= self.t1 {
            return Err(Error::Validation(ValidationError::new(
                format!("{pointer}/t2_ms"),
                format!(
                    "iec104 flow control requires t2_ms < t1_ms (got t1_ms={}, t2_ms={})",
                    self.t1.as_millis(),
                    self.t2.as_millis()
                ),
            )));
        }
        if self.t1 >= self.t3 {
            return Err(Error::Validation(ValidationError::new(
                format!("{pointer}/t1_ms"),
                format!(
                    "iec104 flow control requires t1_ms < t3_ms (got t1_ms={}, t3_ms={})",
                    self.t1.as_millis(),
                    self.t3.as_millis()
                ),
            )));
        }
        let w_max = (u32::from(self.k) * 2) / 3;
        if u32::from(self.w) > w_max {
            return Err(Error::Validation(ValidationError::new(
                format!("{pointer}/w"),
                format!(
                    "iec104 flow control requires w <= floor(2*k/3) (got k={}, w={}, max={w_max})",
                    self.k, self.w
                ),
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(pairs: &[(&str, &str)]) -> BTreeMap<String, serde_yaml::Value> {
        pairs
            .iter()
            .map(|(key, value)| {
                (
                    (*key).to_string(),
                    serde_yaml::from_str(value).expect("option value"),
                )
            })
            .collect()
    }

    #[test]
    fn defaults_match_the_v1_second_based_numbers() {
        let flow = Iec104Flow::from_options(&options(&[]), "/drivers/a/options").unwrap();
        assert_eq!(flow, Iec104Flow::default());
        // v1: t1=15 s, t2=10 s, t3=20 s, k=12, w=8.
        assert_eq!(flow.t1, Duration::from_secs(15));
        assert_eq!(flow.t2, Duration::from_secs(10));
        assert_eq!(flow.t3, Duration::from_secs(20));
        assert_eq!((flow.k, flow.w), (12, 8));
        // w=8 is exactly floor(2*12/3), so the default sits on the boundary.
        assert_eq!(u32::from(flow.w), (u32::from(flow.k) * 2) / 3);
    }

    #[test]
    fn overrides_are_taken_verbatim() {
        let flow = Iec104Flow::from_options(
            &options(&[
                ("t1_ms", "3000"),
                ("t2_ms", "1500"),
                ("t3_ms", "6000"),
                ("k", "4"),
                ("w", "2"),
            ]),
            "/drivers/a/options",
        )
        .unwrap();
        assert_eq!(
            flow,
            Iec104Flow {
                t1: Duration::from_millis(3000),
                t2: Duration::from_millis(1500),
                t3: Duration::from_millis(6000),
                k: 4,
                w: 2,
            }
        );
    }

    #[test]
    fn impossible_window_relations_are_rejected_with_a_pointer() {
        for (key, value, expected) in [
            // t2 must stay below t1 or we would be acknowledged after the escape.
            ("t2_ms", "15000", "/drivers/a/options/t2_ms"),
            // t1 must stay below t3 or the heartbeat races the escape timer.
            ("t1_ms", "20000", "/drivers/a/options/t1_ms"),
            // k=0 would make the send gate permanently false.
            ("k", "0", "/drivers/a/options/k"),
            // w beyond 2k/3 would ack slower than the peer is allowed to send.
            ("w", "9", "/drivers/a/options/w"),
            // Non-numeric and out-of-range spellings.
            ("t1_ms", "\"15s\"", "/drivers/a/options/t1_ms"),
            ("k", "70000", "/drivers/a/options/k"),
        ] {
            let error = Iec104Flow::from_options(&options(&[(key, value)]), "/drivers/a/options")
                .expect_err("{key}={value} must be rejected");
            let text = error.to_string();
            assert!(text.contains(expected), "{key}={value}: {text}");
        }
    }

    #[test]
    fn k_and_w_scale_together() {
        // A tighter window stays legal as long as w tracks 2k/3.
        let flow =
            Iec104Flow::from_options(&options(&[("k", "1"), ("w", "1")]), "/drivers/a/options");
        assert!(
            flow.is_err(),
            "k=1 gives floor(2/3)=0 so w=1 cannot ack in time"
        );
        let flow =
            Iec104Flow::from_options(&options(&[("k", "2"), ("w", "1")]), "/drivers/a/options")
                .unwrap();
        assert_eq!((flow.k, flow.w), (2, 1));
    }
}
