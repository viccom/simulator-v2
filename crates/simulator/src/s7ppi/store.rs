//! The S7-200 byte image a PPI slave answers reads from.
//!
//! A flat `Vec<u8>` per area code, sized to the highest mapped byte rather than
//! to the CPU's theoretical window, so a mapping at `V` byte 60000 does not cost
//! 60 KB of untouched image on a bench config that only uses the first 20 bytes.
//!
//! The image is a *projection*, never a truth: [`super::server`]'s worker owns it
//! outright (no locks — the IEC 101 session uses the same single-owner shape),
//! the model feeds it on every scan, and a client write lands here first and is
//! then pushed through the unified [`WriteSource::Protocol`] path. If the model
//! rejects that write (owner, access, type), the next scan overwrites the image
//! and the client's next read sees the model's value, which is exactly how a
//! write to a read-only point behaves on real hardware.

use std::collections::{BTreeMap, HashSet};

use sim_core::value::Value;
use sim_core::write::WriteSource;

use crate::plc_common::{decode_num, encode_num, get_bit, set_bit, NumType};
use crate::simulation::SimulationState;

use super::config::{wire_span, PpiArea, PpiMap, PpiType};

/// A S7 item-return code meaning "address out of range in this CPU".
pub const RET_ADDRESS_INVALID: u8 = 0x0A;

/// One area's backing bytes.
#[derive(Debug, Default)]
struct AreaImage {
    bytes: Vec<u8>,
}

/// The image plus the mapping that feeds it.
pub struct Store {
    areas: BTreeMap<u8, AreaImage>,
    maps: Vec<PpiMap>,
    state: std::sync::Arc<SimulationState>,
    /// Points whose absence has already been warned about, so a missing point
    /// logs once per episode instead of once per poll.
    warned: HashSet<String>,
    last_sync_model_version: u64,
}

impl Store {
    /// Build an image sized from the mapping, and prime every area with zeros so
    /// a read of an unmapped byte in a mapped area answers 0 rather than an
    /// address error (matching a CPU whose memory exists but is unused).
    #[must_use]
    pub fn new(maps: Vec<PpiMap>, state: std::sync::Arc<SimulationState>) -> Self {
        let mut areas: BTreeMap<u8, AreaImage> = BTreeMap::new();
        for map in &maps {
            let (start, len) = wire_span(map);
            let need = start as usize + len;
            let image = areas.entry(map.area.code()).or_default();
            if image.bytes.len() < need {
                image.bytes.resize(need, 0);
            }
        }
        Self {
            areas,
            maps,
            state,
            warned: HashSet::new(),
            last_sync_model_version: 0,
        }
    }

    /// The mapping this store projects.
    #[must_use]
    pub fn maps(&self) -> &[PpiMap] {
        &self.maps
    }

    /// Replace the mapping and rebuild the image, keeping the warning set so a
    /// `rebuild` does not spam the log about the same missing point.
    pub fn remap(&mut self, maps: Vec<PpiMap>, model_version: u64) {
        let warned = std::mem::take(&mut self.warned);
        let state = self.state.clone();
        *self = Self::new(maps, state);
        self.warned = warned;
        self.last_sync_model_version = model_version;
        self.sync_once();
    }

    /// Read `len` bytes starting at wire byte `start` of `area`.
    ///
    /// Returns [`None`] when the area is not mapped at all or the range runs off
    /// the end of its image — the slave turns that into the S7 "address invalid"
    /// item return code instead of inventing bytes.
    #[must_use]
    pub fn read(&self, area: PpiArea, start: u32, len: usize) -> Option<Vec<u8>> {
        let image = self.areas.get(&area.code())?;
        let start = usize::try_from(start).ok()?;
        let end = start.checked_add(len)?;
        if end > image.bytes.len() {
            return None;
        }
        Some(image.bytes[start..end].to_vec())
    }

    /// Write `data` at wire byte `start` of `area`, extending nothing: a write
    /// that would grow the image is out of range and refused.
    ///
    /// Returns [`false`] when the range is outside the mapped image.
    pub fn write_bytes(&mut self, area: PpiArea, start: u32, data: &[u8]) -> bool {
        let Some(image) = self.areas.get_mut(&area.code()) else {
            return false;
        };
        let Some(start) = usize::try_from(start).ok() else {
            return false;
        };
        let Some(end) = start.checked_add(data.len()) else {
            return false;
        };
        if end > image.bytes.len() {
            return false;
        }
        image.bytes[start..end].copy_from_slice(data);
        true
    }

    /// Read one bit of a mapped area.
    #[must_use]
    pub fn read_bit(&self, area: PpiArea, byte: u32, bit: u8) -> Option<bool> {
        let image = self.areas.get(&area.code())?;
        let index = usize::try_from(byte).ok()?;
        let raw = *image.bytes.get(index)?;
        get_bit(raw, bit).ok()
    }

    /// Set one bit of a mapped area.
    pub fn write_bit(&mut self, area: PpiArea, byte: u32, bit: u8, on: bool) -> bool {
        let Some(image) = self.areas.get_mut(&area.code()) else {
            return false;
        };
        let Some(index) = usize::try_from(byte).ok() else {
            return false;
        };
        let Some(raw) = image.bytes.get_mut(index) else {
            return false;
        };
        match set_bit(*raw, bit, on) {
            Ok(next) => {
                *raw = next;
                true
            }
            Err(_) => false,
        }
    }

    /// Push every mapped model point into the image. Returns how many bytes
    /// actually changed, which lets the worker skip a needless rewrite scan when
    /// the simulation ticked without moving a mapped value.
    pub fn sync_once(&mut self) -> usize {
        let mut changed = 0usize;
        // Collect first, write second: `self.read_point` needs `&self.state`
        // while the image borrow must not straddle it.
        let updates: Vec<(PpiArea, u32, PpiType, Option<u8>, f64)> = self
            .maps
            .iter()
            .filter_map(|map| {
                let value = self.read_point(&map.point)?;
                Some((map.area, wire_span(map).0, map.ty, map.bit, value))
            })
            .collect();
        for (area, start, ty, bit, value) in updates {
            let width = ty.width();
            let changed_here = match bit {
                Some(bit) => {
                    let desired = value != 0.0;
                    match self.read_bit(area, start, bit) {
                        Some(current) if current == desired => false,
                        Some(_) => self.write_bit(area, start, bit, desired),
                        None => false,
                    }
                }
                None => {
                    let mut encoded = vec![0u8; width];
                    // Encode with the type the mapping declares: 1.5 into an
                    // `f32` mapping is not the same four bytes as into a `u32`.
                    let Some(num) = ty.num_type() else {
                        continue;
                    };
                    if encode_num(num, value, &mut encoded).is_err() {
                        continue;
                    }
                    match self.read(area, start, width) {
                        Some(current) if current == encoded => false,
                        Some(_) => self.write_bytes(area, start, &encoded),
                        None => false,
                    }
                }
            };
            if changed_here {
                changed += 1;
            }
        }
        changed
    }

    /// The model version the last sync saw, so the worker can skip a sync when
    /// neither the model nor the tick has advanced.
    #[must_use]
    pub fn last_sync_model_version(&self) -> u64 {
        self.last_sync_model_version
    }

    /// Record the model version a sync ran against.
    pub fn set_last_sync_model_version(&mut self, version: u64) {
        self.last_sync_model_version = version;
    }

    /// After a client write lands in the image, decode every mapping the written
    /// range touches and push it into the model.
    ///
    /// Returns the number of points handed to the model. A model rejection is
    /// not undone here — the next [`Self::sync_once`] re-asserts the truth.
    pub fn writeback(&mut self, area: PpiArea, start: u32, len: usize) -> usize {
        let end = start.saturating_add(len as u32);
        let touched: Vec<PpiMap> = self
            .maps
            .iter()
            .filter(|map| {
                if map.area != area {
                    return false;
                }
                let (map_start, map_len) = wire_span(map);
                map_start < end && start < map_start.saturating_add(map_len as u32)
            })
            .cloned()
            .collect();
        let mut pushed = 0usize;
        for map in touched {
            let (map_start, map_len) = wire_span(&map);
            match map.bit {
                Some(bit) => {
                    let Some(on) = self.read_bit(map.area, map_start, bit) else {
                        continue;
                    };
                    let (device, variable) = split_point(&map.point);
                    if self
                        .state
                        .write(device, variable, Value::Bool(on), WriteSource::Protocol)
                        .is_ok()
                    {
                        pushed += 1;
                    }
                }
                None => {
                    let Some(bytes) = self.read(map.area, map_start, map_len) else {
                        continue;
                    };
                    let ty = map.ty.num_type();
                    let Some(value) = decode_num_option(ty, &bytes) else {
                        continue;
                    };
                    let (device, variable) = split_point(&map.point);
                    let value = if matches!(map.ty, PpiType::Bool) {
                        Value::Bool(value != 0.0)
                    } else {
                        Value::Float(value)
                    };
                    if self
                        .state
                        .write(device, variable, value, WriteSource::Protocol)
                        .is_ok()
                    {
                        pushed += 1;
                    }
                }
            }
        }
        pushed
    }

    /// Project one model point into a float.
    ///
    /// Takes `&self` on purpose: `sync_once` iterates `self.maps` while reading
    /// points, so a `&mut self` here would collide with that borrow. Missing
    /// points are collected separately by [`Self::warn_missing`].
    fn read_point(&self, point_ref: &str) -> Option<f64> {
        let (device, variable) = point_ref.split_once('.')?;
        let value = self.state.project("s7ppi", device, variable)?;
        Some(match &value.value {
            Value::Bool(on) => f64::from(u8::from(*on)),
            other => other.as_f64().unwrap_or(0.0),
        })
    }

    /// Note a mapped point the model does not (yet) have.
    #[must_use]
    pub fn missing_points(&self) -> usize {
        self.warned.len()
    }

    /// Warn once per point about a mapping whose model point is absent.
    pub fn warn_missing(&mut self, point_ref: &str) {
        if self.warned.insert(point_ref.to_string()) {
            let reason = self.state.absence_reason(point_ref);
            eprintln!(
                "[s7ppi] mapped point {point_ref} is not projected ({reason}); reads 0 until it is"
            );
        }
    }
}

fn decode_num_option(ty: Option<NumType>, bytes: &[u8]) -> Option<f64> {
    let ty = ty?;
    decode_num(ty, bytes).ok()
}

fn split_point(point: &str) -> (&str, &str) {
    point.split_once('.').unwrap_or((point, ""))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sim_core::model::Model;

    use super::*;

    fn state_with(vars: &str) -> Arc<SimulationState> {
        let dir = std::env::temp_dir().join(format!(
            "s7ppi-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("plant.yaml");
        std::fs::write(
            &path,
            format!(
                r#"
version: 1
plant: {{ id: s7ppi-store }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
{vars}
devices:
  - {{ id: dev1, type: bench }}
"#
            ),
        )
        .expect("write plant");
        let model = Arc::new(Model::load(&path).expect("load"));
        // A dropped handle stops the tick thread and closes the write channel,
        // so the handle must outlive the test; leaking one per test process is
        // the cheapest correct shape (same as the s7 image tests).
        let sim: &'static mut crate::simulation::SimulationHandle = Box::leak(Box::new(
            crate::simulation::SimulationHandle::new(model).expect("sim"),
        ));
        let _ = std::fs::remove_dir_all(dir);
        sim.state().clone()
    }

    fn maps(yaml: &[&str]) -> Vec<PpiMap> {
        yaml.iter()
            .map(|entry| serde_yaml::from_str(entry).expect("map fixture"))
            .collect()
    }

    #[test]
    fn sync_projects_model_values_into_the_image() {
        let state = state_with(
            r#"      - { id: sp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: { constant: { value: 1.5 } } }
      - { id: fl, type: bool, kind: status, access: R, owner: source, default: true,
          source: { constant: { value: true } } }"#,
        );
        let mut store = Store::new(
            maps(&[
                "{point: dev1.sp, area: v, byte: 0, type: f32}",
                "{point: dev1.fl, area: m, byte: 0, bit: 3, type: bool}",
            ]),
            state,
        );
        store.sync_once();
        // A real f32 1.5 in S7 byte order.
        assert_eq!(
            store.read(PpiArea::V, 0, 4).unwrap(),
            vec![0x3F, 0xC0, 0x00, 0x00]
        );
        assert_eq!(store.read_bit(PpiArea::M, 0, 3), Some(true));
        assert_eq!(store.read_bit(PpiArea::M, 0, 2), Some(false));
        // The second sync is a no-op: nothing moved, so nothing changed.
        assert_eq!(store.sync_once(), 0);
    }

    #[test]
    fn unmapped_areas_and_overruns_read_as_none() {
        let state = state_with(
            r#"      - { id: sp, type: f32, kind: measurement, access: R, owner: source, default: 2.0,
          source: { constant: { value: 2.0 } } }"#,
        );
        let store = Store::new(
            maps(&["{point: dev1.sp, area: v, byte: 0, type: f32}"]),
            state,
        );
        // AI was never mapped: no image exists for it.
        assert_eq!(store.read(PpiArea::Ai, 0, 2), None);
        // V exists but only for 4 bytes.
        assert_eq!(store.read(PpiArea::V, 0, 4).unwrap().len(), 4);
        assert_eq!(store.read(PpiArea::V, 2, 4), None);
        assert_eq!(store.read(PpiArea::V, 0, 5), None);
        // A write that would grow the image is refused, not silently extended.
        let mut store = store;
        assert!(!store.write_bytes(PpiArea::V, 4, &[0, 0]));
        // Prime the image from the model: f32 2.0 is 40 00 00 00 on the wire, so
        // the partial write below also proves it left the untouched half alone.
        store.sync_once();
        assert!(store.write_bytes(PpiArea::V, 2, &[0xAA, 0xBB]));
        assert_eq!(
            store.read(PpiArea::V, 0, 4).unwrap(),
            vec![0x40, 0x00, 0xAA, 0xBB]
        );
    }

    #[test]
    fn item_indexed_areas_address_two_bytes_per_item() {
        let state = state_with(
            r#"      - { id: c1, type: i16, kind: measurement, access: R, owner: source, default: 7,
          source: { constant: { value: 7 } } }
      - { id: c2, type: i16, kind: measurement, access: R, owner: source, default: 9,
          source: { constant: { value: 9 } } }"#,
        );
        let mut store = Store::new(
            maps(&[
                "{point: dev1.c1, area: c, byte: 3, type: i16}",
                "{point: dev1.c2, area: c, byte: 4, type: i16}",
            ]),
            state,
        );
        store.sync_once();
        // Item 3 lives at wire bytes 6..8, item 4 at 8..10.
        assert_eq!(store.read(PpiArea::C, 6, 2).unwrap(), vec![0x00, 0x07]);
        assert_eq!(store.read(PpiArea::C, 8, 2).unwrap(), vec![0x00, 0x09]);
        assert_eq!(store.read(PpiArea::C, 0, 2), Some(vec![0, 0]));
    }

    #[test]
    fn writeback_pushes_the_image_into_the_model() {
        let state = state_with(
            r#"      - { id: sp, type: i16, kind: control, access: RW, owner: client, default: 0 }
      - { id: sw, type: bool, kind: control, access: RW, owner: client, default: false }"#,
        );
        let mut store = Store::new(
            maps(&[
                "{point: dev1.sp, area: v, byte: 0, type: i16}",
                "{point: dev1.sw, area: sm, byte: 0, bit: 1, type: bool}",
            ]),
            state.clone(),
        );
        store.sync_once();
        assert!(store.write_bytes(PpiArea::V, 0, &[0x01, 0x00]));
        assert_eq!(store.writeback(PpiArea::V, 0, 2), 1);
        assert!(store.write_bit(PpiArea::Sm, 0, 1, true));
        assert_eq!(store.writeback(PpiArea::Sm, 0, 1), 1);
        // The tick thread applies requests asynchronously; poll for the effect.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let sp = state.value("dev1", "sp").and_then(|v| v.value.as_f64());
            let sw = state
                .value("dev1", "sw")
                .map(|v| v.value == Value::Bool(true));
            if sp == Some(256.0) && sw == Some(true) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "writeback never landed"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_rejected_writeback_leaves_the_model_alone_and_does_not_panic() {
        let state = state_with(
            r#"      - { id: ro, type: i16, kind: measurement, access: R, owner: source, default: 5,
          source: { constant: { value: 5 } } }"#,
        );
        let mut store = Store::new(
            maps(&["{point: dev1.ro, area: v, byte: 0, type: i16}"]),
            state,
        );
        store.sync_once();
        assert!(store.write_bytes(PpiArea::V, 0, &[0x99, 0x99]));
        // Read-only point: the model refuses, and that is not an error here.
        assert_eq!(store.writeback(PpiArea::V, 0, 2), 0);
    }

    #[test]
    fn remap_rebuilds_the_image_and_resyncs() {
        let state = state_with(
            r#"      - { id: a, type: i16, kind: measurement, access: R, owner: source, default: 1,
          source: { constant: { value: 1 } } }
      - { id: b, type: i16, kind: measurement, access: R, owner: source, default: 2,
          source: { constant: { value: 2 } } }"#,
        );
        let mut store = Store::new(
            maps(&["{point: dev1.a, area: v, byte: 0, type: i16}"]),
            state,
        );
        store.sync_once();
        assert_eq!(store.read(PpiArea::V, 0, 2).unwrap(), vec![0x00, 0x01]);
        store.remap(maps(&["{point: dev1.b, area: v, byte: 4, type: i16}"]), 42);
        // The new mapping is live and the image shrank with it: byte 6 is past
        // the rebuilt extent. Bytes below the highest mapping still read 0, which
        // is the documented behaviour (a CPU whose memory exists but is unused).
        assert_eq!(store.read(PpiArea::V, 4, 2).unwrap(), vec![0x00, 0x02]);
        assert_eq!(store.read(PpiArea::V, 6, 2), None);
        assert_eq!(store.read(PpiArea::V, 0, 2), Some(vec![0, 0]));
        assert_eq!(store.last_sync_model_version(), 42);
    }
}
