// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Shadow-image bridge between the v2 [`SimulationState`] and snap7's
//! [`DataStore`].
//!
//! Two directions, one per tick:
//!   * `sync_once` encodes mapped points into the DataStore (big-endian,
//!     bits merged into their containing byte);
//!   * `on_store_write` (installed as the DataStore write callback)
//!     decodes the affected mapped points and writes them back through the
//!     unified `WriteSource::Protocol` ack path.
//!
//! The callback fires for our own sync writes too; `IN_SYNC_WRITE` skips
//! those on the sync thread, so a client write racing a sync cannot be
//! reverted by a stale encode. For a client write, only the *addressed*
//! mapping is decoded — there is no global read-back.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Arc;

use snap7_server::store::{DataStore, EventInfo};

use sim_core::value::Value;
use sim_core::write::WriteSource;

use crate::plc_common::{decode_num, encode_num, get_bit, NumType};
use crate::simulation::SimulationState;

use super::config::{S7Map, S7Type};

type CellKey = (u8, u16, u32);

/// One planned store mutation. Bit writes go through the atomic
/// read-modify-write so a concurrent client write to a neighbouring bit
/// cannot be lost between our read and write.
enum StoreWrite {
    Bytes(CellKey, Vec<u8>),
    Bit {
        area: u8,
        db: u16,
        start: u32,
        bit: u8,
        on: bool,
    },
}

// `DataStore::write_area` invokes write callbacks synchronously on the
// calling thread. This thread-local marks our own sync writes so the
// callback can ignore them: without it, a client write racing a sync
// could be overwritten by the encode of an older model value.
thread_local! {
    static IN_SYNC_WRITE: Cell<bool> = const { Cell::new(false) };
}

struct SyncWriteGuard {
    previous: bool,
}

impl SyncWriteGuard {
    fn new() -> Self {
        Self {
            previous: IN_SYNC_WRITE.with(|flag| flag.replace(true)),
        }
    }
}

impl Drop for SyncWriteGuard {
    fn drop(&mut self) {
        IN_SYNC_WRITE.with(|flag| flag.set(self.previous));
    }
}

#[derive(Clone)]
pub struct S7Image {
    store: DataStore,
    maps: Arc<Vec<S7Map>>,
    /// `(area code, registered byte extent)`. The store rejects writes
    /// past the extent, bounding client-controlled sparse allocation.
    areas: Arc<Vec<(u8, usize)>>,
    state: Arc<SimulationState>,
    driver_id: String,
    /// Points whose missing-name warning was already emitted.
    warned: Arc<std::sync::Mutex<HashSet<String>>>,
}

impl S7Image {
    pub fn new(store: DataStore, maps: Vec<S7Map>, state: Arc<SimulationState>) -> Self {
        Self::new_with_driver_id(store, maps, state, "s7")
    }

    pub fn new_with_driver_id(
        store: DataStore,
        maps: Vec<S7Map>,
        state: Arc<SimulationState>,
        driver_id: impl Into<String>,
    ) -> Self {
        let mut sizes = std::collections::HashMap::new();
        for map in &maps {
            let end = map.byte as usize + map.ty.width();
            sizes
                .entry(map.area.code())
                .and_modify(|size: &mut usize| *size = (*size).max(end))
                .or_insert(end);
        }
        let mut areas: Vec<(u8, usize)> = sizes.into_iter().collect();
        areas.sort_unstable_by_key(|(area, _)| *area);
        for (area_code, size) in &areas {
            store.register_area(*area_code, *size);
        }
        Self {
            store,
            maps: Arc::new(maps),
            areas: Arc::new(areas),
            state,
            driver_id: driver_id.into(),
            warned: Arc::new(std::sync::Mutex::new(HashSet::new())),
        }
    }

    /// Register the store write callback. Must be called before the
    /// server starts accepting clients.
    pub fn install_writeback(&self) {
        let image = self.clone();
        self.store.on_write(move |info| image.on_store_write(info));
        let image = self.clone();
        self.store.on_read(move |info| {
            tracing::debug!(
                target: "simulator::driver",
                driver_id = image.driver_id.as_str(),
                protocol = "s7",
                event = "read",
                area = info.area,
                db = info.db_number,
                start = info.start,
                count = info.length,
                "s7 data read"
            );
        });
    }

    /// Encode the current model snapshot into the DataStore. Returns the
    /// number of store writes performed.
    pub fn sync_once(&self) -> usize {
        let mut writes: Vec<StoreWrite> = Vec::new();
        for map in self.maps.iter() {
            let Some(value) = self.read_point(&map.point) else {
                self.warn_unserved(&map.point);
                continue;
            };
            let area_code = map.area.code();
            let (db, start) = (map.db, map.byte);
            if map.ty == S7Type::Bool {
                let bit = match map.bit {
                    Some(bit) => bit,
                    None => continue,
                };
                let current = self.store.read_area(area_code, db, start, 1)[0];
                let on = get_bit(current, bit).expect("validated: bit is 0..=7");
                let desired = value != 0.0;
                if on != desired {
                    writes.push(StoreWrite::Bit {
                        area: area_code,
                        db,
                        start,
                        bit,
                        on: desired,
                    });
                }
            } else {
                let ty = map.ty.num_type().expect("validated: non-bool mapping");
                let width = ty.width();
                let mut encoded = [0u8; 4];
                encode_num(ty, value, &mut encoded[..width])
                    .expect("validated: width matches the encoding buffer");
                let current = self.store.read_area(area_code, db, start, width as u32);
                if current.as_slice() != &encoded[..width] {
                    writes.push(StoreWrite::Bytes(
                        (area_code, db, start),
                        encoded[..width].to_vec(),
                    ));
                }
            }
        }
        let n = writes.len();
        {
            // Outside the model read path: DataStore callbacks run
            // synchronously inside write_area and write back through the
            // unified path. The guard tells those callbacks the write is ours.
            let _guard = SyncWriteGuard::new();
            for write in writes {
                match write {
                    StoreWrite::Bytes((area_code, db, start), data) => {
                        self.store.write_area(area_code, db, start, &data);
                    }
                    StoreWrite::Bit {
                        area,
                        db,
                        start,
                        bit,
                        on,
                    } => self.store.write_bit(area, db, start, bit, on),
                }
            }
        }
        n
    }

    /// One client write event: decode every mapping the write touches and
    /// write the decoded value through the unified `WriteSource::Protocol`
    /// path. A model rejection (owner/type) refuses the change; the store
    /// already accepted the bytes, so the next sync corrects it — the model
    /// stays the single truth.
    fn on_store_write(&self, info: &EventInfo) {
        if info.event != "write" || info.length == 0 {
            return;
        }
        if IN_SYNC_WRITE.with(|flag| flag.get()) {
            return;
        }
        if !self.areas.iter().any(|(area, _)| *area == info.area) {
            return;
        }
        tracing::info!(
            target: "simulator::driver",
            driver_id = self.driver_id.as_str(),
            protocol = "s7",
            event = "write",
            area = info.area,
            db = info.db_number,
            start = info.start,
            count = info.length,
            result = "accepted",
            "s7 data write"
        );
        let write_start = info.start;
        let write_end = info.start.saturating_add(info.length);
        for map in self.maps.iter() {
            if map.area.code() != info.area || map.db != info.db_number {
                continue;
            }
            let map_start = map.byte;
            let map_end = map.byte.saturating_add(map.ty.width() as u32);
            if write_start >= map_end || map_start >= write_end {
                continue;
            }
            if map.ty == S7Type::Bool {
                let Some(bit) = map.bit else { continue };
                let byte = event_bytes(info, map_start, 1)
                    .map(|b| b[0])
                    .unwrap_or_else(|| {
                        self.store
                            .read_area(info.area, info.db_number, map_start, 1)[0]
                    });
                let Ok(on) = get_bit(byte, bit) else { continue };
                // The v2 write path enforces owner/access; a Bool client point
                // carries a bool value, not the legacy f64.
                let (device, variable) = split_point(&map.point);
                self.write_back(device, variable, Value::Bool(on));
            } else {
                let ty: NumType = map.ty.num_type().expect("validated: non-bool mapping");
                let width = ty.width();
                let bytes = event_bytes(info, map_start, width)
                    .map(|b| b.to_vec())
                    .unwrap_or_else(|| {
                        self.store
                            .read_area(info.area, info.db_number, map_start, width as u32)
                    });
                let Ok(value) = decode_num(ty, &bytes) else {
                    continue;
                };
                let (device, variable) = split_point(&map.point);
                self.write_back(device, variable, Value::Float(value));
            }
        }
    }

    fn write_back(&self, device: &str, variable: &str, value: Value) {
        let result = self
            .state
            .write(device, variable, value, WriteSource::Protocol);
        match result {
            Ok(()) => tracing::info!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "s7",
                event = "write",
                device_id = device,
                variable = variable,
                result = "ok",
                "s7 writeback"
            ),
            Err(error) => tracing::warn!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "s7",
                event = "reject",
                device_id = device,
                variable = variable,
                result = "rejected",
                error = %error,
                "s7 writeback rejected"
            ),
        }
    }

    fn read_point(&self, point_ref: &str) -> Option<f64> {
        let (device, variable) = point_ref.split_once('.')?;
        self.state
            .project("s7", device, variable)
            .map(|value| match &value.value {
                Value::Bool(on) => f64::from(u8::from(*on)),
                v => v.as_f64().unwrap_or(0.0),
            })
    }

    /// Report a mapping the face is not serving right now, naming the reason
    /// (`absence_reason`) so a disabled device is not logged as a bad config.
    fn warn_unserved(&self, point_ref: &str) {
        if self
            .warned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(point_ref.to_string())
        {
            let reason = self.state.absence_reason(point_ref);
            tracing::warn!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "s7",
                event = "mapped_point_missing",
                point = point_ref,
                reason = reason,
                "s7 mapped point is not projected"
            );
        }
    }
}

/// Split a `device.variable` point reference; the v2 model always spells it
/// with a dot, so a bare name has no device and is skipped by the caller.
fn split_point(point: &str) -> (&str, &str) {
    point.split_once('.').unwrap_or((point, ""))
}

/// Exact bytes from a write event when the event covers the requested
/// range. Falling back to the store is only needed for a partial write
/// (non-standard for a whole scalar) or a read event.
fn event_bytes(info: &EventInfo, start: u32, len: usize) -> Option<&[u8]> {
    let data = info.data.as_deref()?;
    let offset = start.checked_sub(info.start)? as usize;
    let end = offset.checked_add(len)?;
    if end <= data.len() {
        Some(&data[offset..end])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snap7_server::store::area;

    fn state(mappings_yaml: &str, plant_yaml: &str) -> Arc<SimulationState> {
        let dir = std::env::temp_dir().join(format!(
            "s7-image-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        std::fs::write(&path, plant_yaml).unwrap();
        let _ = mappings_yaml;
        let model = Arc::new(sim_core::model::Model::load(&path).expect("load"));
        // The tick thread must outlive the test: a dropped handle stops the
        // loop and closes the write channel, so client writes would time out.
        // Leaking one handle per test process is the cheapest correct shape.
        let sim: &'static mut crate::simulation::SimulationHandle = Box::leak(Box::new(
            crate::simulation::SimulationHandle::new(model).expect("sim"),
        ));
        let _ = std::fs::remove_dir_all(dir);
        sim.state().clone()
    }

    fn plant(device_vars: &str) -> String {
        format!(
            r#"
version: 1
plant: {{ id: s7-image }}
simulation: {{ tick_ms: 10, clock: virtual, epoch_ms: 0 }}
rest: {{ enabled: false }}
device_types:
  bench:
    variables:
{device_vars}
devices:
  - {{ id: dev1, type: bench }}
"#
        )
    }

    const VARS: &str = r#"      - { id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: { constant: { value: 1.5 } } }
      - { id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: { constant: { value: 4660 } } }
      - { id: pump, type: bool, kind: control, access: RW, owner: client, default: false }
      - { id: sp, type: f32, kind: control, access: RW, owner: client, default: 0 }
"#;

    fn maps() -> Vec<S7Map> {
        serde_yaml::from_str(
            r#"
- { point: dev1.temp, area: db, db: 1, byte: 0, type: f32 }
- { point: dev1.word, area: mk, byte: 10, type: u16 }
- { point: dev1.pump, area: db, db: 1, byte: 6, bit: 3, type: bool }
- { point: dev1.sp, area: db, db: 1, byte: 8, type: f32 }
"#,
        )
        .expect("maps")
    }

    #[test]
    fn syncs_scalars_and_bits_big_endian() {
        let state = state("", &plant(VARS));
        assert_eq!(
            state.value("dev1", "temp").map(|v| v.value),
            Some(Value::Float(1.5)),
            "the fixture must be readable before sync"
        );
        let store = DataStore::new();
        let image = S7Image::new(store.clone(), maps(), state);
        // Only the two scalars differ from the empty store; pump's bit is
        // already off, so a faithful sync skips it (a no-op write would churn
        // the write callback).
        let writes = image.sync_once();
        assert_eq!(writes, 2, "f32 + u16 must land, the clear bit is a no-op");

        assert_eq!(
            store.read_area(area::DATA_BLOCK, 1, 0, 4),
            1.5f32.to_be_bytes()
        );
        assert_eq!(store.read_area(area::MARKERS, 0, 10, 2), [0x12, 0x34]);
        let byte = store.read_area(area::DATA_BLOCK, 1, 6, 1)[0];
        assert!(!get_bit(byte, 3).unwrap(), "default false stays false");
    }

    #[test]
    fn sync_preserves_neighbouring_bits() {
        let state = state("", &plant(VARS));
        let store = DataStore::new();
        store.write_area(area::MARKERS, 0, 0, &[0b0000_0100]);
        let image = S7Image::new(
            store.clone(),
            serde_yaml::from_str::<Vec<S7Map>>(
                "- { point: dev1.pump, area: mk, byte: 0, bit: 0, type: bool }",
            )
            .unwrap(),
            state,
        );
        image.sync_once();
        assert_eq!(
            store.read_area(area::MARKERS, 0, 0, 1),
            [0b0000_0100],
            "bit 0 clear, bit 2 untouched"
        );
    }

    #[test]
    fn client_write_updates_the_model_through_the_unified_path() {
        let state = state("", &plant(VARS));
        let store = DataStore::new();
        let image = S7Image::new(store.clone(), maps(), state.clone());
        image.install_writeback();
        image.sync_once();

        // A client write to a client-owned point goes through the unified path.
        store.write_area(area::DATA_BLOCK, 1, 8, &2.5f32.to_be_bytes());
        assert_eq!(
            state.value("dev1", "sp").map(|v| v.value),
            Some(Value::Float(2.5))
        );

        // A client write to a source-owned point is refused by the model (the
        // store keeps the bytes; the next sync corrects them — the model is
        // the single truth).
        store.write_area(area::DATA_BLOCK, 1, 0, &2.5f32.to_be_bytes());
        assert_eq!(
            state.value("dev1", "temp").map(|v| v.value),
            Some(Value::Float(1.5)),
            "a source-owned point must not move from a client write"
        );

        store.write_area(area::DATA_BLOCK, 1, 6, &[0x08]);
        assert_eq!(
            state.value("dev1", "pump").map(|v| v.value),
            Some(Value::Bool(true)),
            "pump sits at db1 byte 6 bit 3"
        );
    }

    #[test]
    fn writeback_only_touches_the_addressed_bit() {
        let state = state("", &plant(VARS));
        let store = DataStore::new();
        let image = S7Image::new(store.clone(), maps(), state.clone());
        image.install_writeback();
        image.sync_once();

        // Bit 2 of byte 6 is not mapped; writing it together with bit 3 must
        // move pump (bit 3) and leave nothing else changed.
        store.write_area(area::DATA_BLOCK, 1, 6, &[0b0000_1100]);
        assert_eq!(
            state.value("dev1", "pump").map(|v| v.value),
            Some(Value::Bool(true)),
            "bit 3 set by this write"
        );
        assert_eq!(
            store.read_area(area::DATA_BLOCK, 1, 6, 1)[0],
            0b0000_1100,
            "the unmapped bit 2 stays as the client wrote it"
        );
        store.write_area(area::DATA_BLOCK, 1, 6, &[0b0000_0100]);
        assert_eq!(
            state.value("dev1", "pump").map(|v| v.value),
            Some(Value::Bool(false)),
            "bit 3 clear, bit 2 not mapped"
        );
    }
}
