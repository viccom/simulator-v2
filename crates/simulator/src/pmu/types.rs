//! PMU channel configuration as declared in a v2 plant file.
//!
//! The GB/T 26865.2-2011 frame layout lives in [`super::config`]; this file owns
//! only the *user-facing* declaration: which model points feed which wire
//! channels. Names become the CFG frame's CHNAM table, so the same ASCII/width
//! rules as v1 apply and are enforced by [`validate_cfg`].

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Upper bound on total channels: keeps the CFG frame's `u16` SIZE field
/// well-formed (same cap as v1).
pub const PMU_MAX_CHANNELS: usize = 2000;

/// One phasor channel: a wire name plus the two model points feeding its
/// rectangular components.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PmuPhasor {
    pub name: String,
    pub re: String,
    pub im: String,
}

/// One named scalar PMU channel (analog or digital) backed by a single point.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PmuNamed {
    pub name: String,
    pub point: String,
}

/// A PMU driver instance's channel table, parsed from `driver.options.channels`
/// (the bind/port and rate live on the driver like every other face).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PmuCfg {
    /// PMU identifier echoed in every frame header (1..=8 ASCII).
    pub idcode: String,
    /// Station name carried in the CFG frame's STN field (≤16 ASCII).
    pub stn: String,
    /// Phasor channels: each projects two points as one rectangular int16
    /// phasor. Non-empty for a useful substation.
    pub phasors: Vec<PmuPhasor>,
    /// Optional frequency channel, referencing a point in Hz.
    #[serde(default)]
    pub freq: Option<String>,
    /// Optional ROCOF (dfreq) channel point, in Hz/s.
    #[serde(default)]
    pub dfreq: Option<String>,
    /// Analog channels, each projecting one point as a raw i16.
    #[serde(default)]
    pub analogs: Vec<PmuNamed>,
    /// Digital (bool) channels, packed 16 bits per digital word.
    #[serde(default)]
    pub digitals: Vec<PmuNamed>,
}

impl PmuCfg {
    /// Load-time validation: wire-format rules only (ASCII within width,
    /// non-empty phasors, unique channel names, capped channel count). Point
    /// references are deliberately NOT checked here — they resolve by name at
    /// runtime, so a missing point samples 0 with a warning instead of failing
    /// the whole driver (v1 semantics, kept for parity).
    pub fn validate(&self) -> Result<(), String> {
        if self.idcode.is_empty() || !self.idcode.is_ascii() || self.idcode.len() > 8 {
            return Err(format!(
                "pmu idcode must be 1..=8 ASCII characters (got {} bytes {:?})",
                self.idcode.len(),
                self.idcode
            ));
        }
        if !self.stn.is_ascii() || self.stn.len() > 16 {
            return Err(format!(
                "pmu stn must be at most 16 ASCII characters (got {} bytes {:?})",
                self.stn.len(),
                self.stn
            ));
        }
        if self.phasors.is_empty() {
            return Err("pmu phasors must not be empty".to_string());
        }
        let channels = self.phasors.len() + self.analogs.len() + self.digitals.len();
        if channels > PMU_MAX_CHANNELS {
            return Err(format!(
                "pmu channel count must be <= {PMU_MAX_CHANNELS} (got {channels})"
            ));
        }
        let mut seen = BTreeSet::new();
        for name in self
            .phasors
            .iter()
            .map(|p| &p.name)
            .chain(self.analogs.iter().map(|a| &a.name))
            .chain(self.digitals.iter().map(|d| &d.name))
        {
            if !name.is_ascii() || name.len() > 16 {
                return Err(format!("pmu channel name {name:?} must be 1..=16 ASCII"));
            }
            if !seen.insert(name.as_str()) {
                return Err(format!("pmu channel name {name:?} is declared twice"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PmuCfg {
        PmuCfg {
            idcode: "SIMPMU1".into(),
            stn: "SIM-STN".into(),
            phasors: vec![PmuPhasor {
                name: "Ua".into(),
                re: "ua_re".into(),
                im: "ua_im".into(),
            }],
            freq: Some("freq".into()),
            dfreq: Some("rocof".into()),
            analogs: vec![PmuNamed {
                name: "Ua_an".into(),
                point: "an0".into(),
            }],
            digitals: (0..4)
                .map(|i| PmuNamed {
                    name: format!("dg{i}"),
                    point: format!("dg{i}"),
                })
                .collect(),
        }
    }

    #[test]
    fn sample_validates() {
        sample()
            .validate()
            .expect("the e2e-shaped section is valid");
    }

    #[test]
    fn rejects_bad_idcode_and_stn() {
        let mut cfg = sample();
        cfg.idcode = "TOO_LONG_99".into();
        assert_eq!(cfg.idcode.len(), 11);
        let error = cfg
            .validate()
            .expect_err("an 11-byte idcode must be refused");
        assert!(error.contains("idcode"), "{error}");

        let mut cfg = sample();
        cfg.stn = "seventeen-chars".into();
        assert_eq!(cfg.stn.len(), 15, "sanity: the fixture must still be 15");
        cfg.stn = "a-very-long-station".into();
        let error = cfg.validate().expect_err("an over-16 stn must be refused");
        assert!(error.contains("stn"), "{error}");
    }

    #[test]
    fn rejects_empty_phasors_and_duplicate_names() {
        let mut cfg = sample();
        cfg.phasors.clear();
        assert!(cfg.validate().unwrap_err().contains("phasors"));

        let mut cfg = sample();
        cfg.analogs.push(PmuNamed {
            name: "Ua".into(),
            point: "other".into(),
        });
        assert!(cfg.validate().unwrap_err().contains("twice"));
    }
}
