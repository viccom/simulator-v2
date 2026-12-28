// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Bridge between `SharedPoints`, the Logix tag registry and Class 1
//! assemblies.
//!
//! Tags are polled because `ethernetip-logix` 0.1.1 has no write
//! callback: a tag whose bytes differ from the last synced snapshot is
//! treated as a client write and decoded into `SharedPoints`. Input
//! assemblies are target-produced (SharedPoints -> assembly); output
//! assemblies are originator-produced (assembly -> SharedPoints).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ethernetip_connections::AssemblyRegistry;
use ethernetip_logix::TagRegistry;

use crate::plc_common::{get_bit, set_bit};
use crate::simulation::SimulationState;
use sim_core::write::WriteSource;

use super::codec;
use super::config::{EipAssemblyCfg, EipAssemblyKind, EipAssemblyPointMap, EipTagMap};

#[derive(Clone)]
pub struct EipImage {
    inner: Arc<Mutex<ImageState>>,
    state: Arc<SimulationState>,
    driver_id: String,
    tags: Arc<Vec<EipTagMap>>,
    tag_registry: TagRegistry,
    assemblies: Arc<Vec<EipAssemblyCfg>>,
    assembly_points: Arc<Vec<EipAssemblyPointMap>>,
    assembly_registry: AssemblyRegistry,
}

struct ImageState {
    image_snapshot: Option<Arc<sim_core::snapshot::Snapshot>>,
    warned: HashSet<String>,
    /// Last tag bytes we wrote or observed. A differing registry value
    /// is a client write.
    last_tags: HashMap<String, Vec<u8>>,
    /// Last output-assembly bytes observed per `(assembly, offset)`.
    last_output: HashMap<(u16, usize, Option<u8>), Vec<u8>>,
    logged_initial: bool,
}

impl EipImage {
    pub fn new(
        state: Arc<SimulationState>,
        tags: Vec<EipTagMap>,
        tag_registry: TagRegistry,
        assemblies: Vec<EipAssemblyCfg>,
        assembly_points: Vec<EipAssemblyPointMap>,
        assembly_registry: AssemblyRegistry,
    ) -> Self {
        Self::new_with_driver_id(
            state,
            tags,
            tag_registry,
            assemblies,
            assembly_points,
            assembly_registry,
            "eip",
        )
    }

    pub fn new_with_driver_id(
        state: Arc<SimulationState>,
        tags: Vec<EipTagMap>,
        tag_registry: TagRegistry,
        assemblies: Vec<EipAssemblyCfg>,
        assembly_points: Vec<EipAssemblyPointMap>,
        assembly_registry: AssemblyRegistry,
        driver_id: impl Into<String>,
    ) -> Self {
        Self {
            state,
            driver_id: driver_id.into(),
            inner: Arc::new(Mutex::new(ImageState {
                image_snapshot: None,
                warned: HashSet::new(),
                last_tags: HashMap::new(),
                last_output: HashMap::new(),
                logged_initial: false,
            })),
            tags: Arc::new(tags),
            tag_registry,
            assemblies: Arc::new(assemblies),
            assembly_points: Arc::new(assembly_points),
            assembly_registry,
        }
    }

    /// One sync pass. Returns the number of registry/assembly writes
    /// performed (tests use it to prove swap handling).
    pub fn sync_once(&self) -> usize {
        let snap = self.state.snapshot();
        let mut writes = 0usize;
        let mut first = false;

        {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = !st
                .image_snapshot
                .as_ref()
                .is_some_and(|cached| Arc::ptr_eq(cached, &snap));
            let rebuilt = changed && st.image_snapshot.is_some();
            st.image_snapshot = Some(snap.clone());
            if rebuilt {
                // Keep the last tag/assembly bytes across the swap: a
                // client write landing between the REST swap and this
                // tick must still be detected instead of being
                // overwritten by the old snapshot's value.
                st.warned.clear();
                self.clear_input_assemblies();
            }
            if !st.logged_initial {
                st.logged_initial = true;
                first = true;
            }

            writes += self.sync_tags(&snap, &mut st);
            writes += self.sync_assemblies(&snap, &mut st);
        }

        let _ = first;
        writes
    }

    fn sync_tags(&self, _snap: &Arc<sim_core::snapshot::Snapshot>, st: &mut ImageState) -> usize {
        let mut writes = 0;
        for map in self.tags.iter() {
            let Some(value) = self.read_point(&map.point) else {
                warn_missing(st, &map.point, &self.state, &self.driver_id);
                // A tag whose point disappeared must not keep serving
                // stale bytes after a table swap.
                let zero = vec![0u8; map.ty.width()];
                if self.tag_registry.set_by_name(&map.tag, &zero).is_ok() {
                    st.last_tags.insert(map.tag.clone(), zero);
                    writes += 1;
                }
                continue;
            };
            let expected = codec::encode(map.ty, value);
            let current = match self.tag_registry.get_by_name(&map.tag) {
                Some(entry) => entry.data,
                None => {
                    tracing::warn!(
                        target: "simulator::driver",
                        driver_id = self.driver_id.as_str(),
                        protocol = "eip",
                        event = "tag_missing",
                        tag = map.tag.as_str(),
                        "eip tag disappeared from registry"
                    );
                    continue;
                }
            };
            let last = st.last_tags.get(&map.tag);
            if let Some(last) = last {
                if current != *last {
                    // Client write: decode the registry, then leave the
                    // registry at the client's value for this cycle.
                    if let Some(value) = codec::decode(map.ty, &current) {
                        self.write_back(&map.point, map.ty, value);
                    }
                    st.last_tags.insert(map.tag.clone(), current);
                    continue;
                }
            }
            if current != expected {
                if let Err(e) = self.tag_registry.set_by_name(&map.tag, &expected) {
                    tracing::warn!(
                        target: "simulator::driver",
                        driver_id = self.driver_id.as_str(),
                        protocol = "eip",
                        event = "sync_error",
                        tag = map.tag.as_str(),
                        error = %e,
                        "eip tag sync failed"
                    );
                } else {
                    writes += 1;
                }
            }
            st.last_tags.insert(map.tag.clone(), expected);
        }
        writes
    }

    fn sync_assemblies(
        &self,
        _snap: &Arc<sim_core::snapshot::Snapshot>,
        st: &mut ImageState,
    ) -> usize {
        let mut writes = 0;
        for map in self.assembly_points.iter() {
            let Some(asm) = self.assemblies.iter().find(|a| a.instance == map.assembly) else {
                continue;
            };
            let Some(buffer) = self.assembly_registry.shared_buffer(map.assembly) else {
                continue;
            };
            let Some(value) = self.read_point(&map.point) else {
                warn_missing(st, &map.point, &self.state, &self.driver_id);
                continue;
            };
            match asm.kind {
                EipAssemblyKind::Input => {
                    let mut guard = buffer.write().unwrap_or_else(|e| e.into_inner());
                    if map.ty.is_bool() {
                        let bit = map.bit.expect("validated: bool mappings carry a bit");
                        let old = guard[map.offset];
                        let new = set_bit(old, bit, value != 0.0).expect("validated: bit is 0..=7");
                        if new != old {
                            guard[map.offset] = new;
                            writes += 1;
                        }
                    } else {
                        let encoded = codec::encode(map.ty, value);
                        if guard[map.offset..map.offset + encoded.len()] != encoded[..] {
                            guard[map.offset..map.offset + encoded.len()].copy_from_slice(&encoded);
                            writes += 1;
                        }
                    }
                }
                EipAssemblyKind::Output => {
                    let guard = buffer.read().unwrap_or_else(|e| e.into_inner());
                    if map.ty.is_bool() {
                        let bit = map.bit.expect("validated: bool mappings carry a bit");
                        // Bools sharing a byte must not share the last
                        // snapshot key, or the second bit's change would
                        // be masked by the first bit's update.
                        let key = (map.assembly, map.offset, Some(bit));
                        let byte = guard[map.offset];
                        let on = get_bit(byte, bit).expect("validated: bit is 0..=7");
                        match st.last_output.get(&key) {
                            Some(last) => {
                                if last[0] != byte {
                                    self.write_back(&map.point, map.ty, if on { 1.0 } else { 0.0 });
                                    tracing::info!(
                                        target: "simulator::driver",
                                        driver_id = self.driver_id.as_str(),
                                        protocol = "eip",
                                        event = "write",
                                        point = map.point.as_str(),
                                        assembly = map.assembly,
                                        offset = map.offset,
                                        result = "ok",
                                        "eip assembly writeback"
                                    );
                                    st.last_output.insert(key, vec![byte]);
                                }
                            }
                            None => {
                                st.last_output.insert(key, vec![byte]);
                            }
                        }
                    } else {
                        let width = map.ty.width();
                        let key = (map.assembly, map.offset, None);
                        let bytes = guard[map.offset..map.offset + width].to_vec();
                        match st.last_output.get(&key) {
                            Some(last) => {
                                if *last != bytes {
                                    if let Some(value) = codec::decode(map.ty, &bytes) {
                                        self.write_back(&map.point, map.ty, value);
                                        tracing::info!(
                                            target: "simulator::driver",
                                            driver_id = self.driver_id.as_str(),
                                            protocol = "eip",
                                            event = "write",
                                            point = map.point.as_str(),
                                            assembly = map.assembly,
                                            offset = map.offset,
                                            result = "ok",
                                            "eip assembly writeback"
                                        );
                                    }
                                    st.last_output.insert(key, bytes);
                                }
                            }
                            None => {
                                st.last_output.insert(key, bytes);
                            }
                        }
                    }
                }
                EipAssemblyKind::Config => {}
            }
        }
        writes
    }

    fn clear_input_assemblies(&self) {
        for asm in self.assemblies.iter() {
            if asm.kind != EipAssemblyKind::Input {
                continue;
            }
            if let Some(buffer) = self.assembly_registry.shared_buffer(asm.instance) {
                let mut guard = buffer.write().unwrap_or_else(|e| e.into_inner());
                guard.fill(0);
            }
        }
    }
}

impl EipImage {
    /// Read one mapped point as the f64 the CIP codecs expect.
    fn read_point(&self, point: &str) -> Option<f64> {
        let (device, variable) = point.split_once('.')?;
        self.state
            .project("eip", device, variable)
            .map(|value| match &value.value {
                sim_core::value::Value::Bool(on) => f64::from(u8::from(*on)),
                v => v.as_f64().unwrap_or(0.0),
            })
    }

    /// Write one decoded client value through the unified
    /// `WriteSource::Protocol` path. The v2 write rules (owner/access)
    /// refuse what the model does not allow; the store bytes stay and the
    /// next sync corrects them — the model is the single truth.
    fn write_back(&self, point: &str, ty: super::config::EipTagType, value: f64) {
        let Some((device, variable)) = point.split_once('.') else {
            return;
        };
        // The mapping type decides the model value: a bool mapping writes a
        // bool, everything numeric writes a float.
        let model_value = if ty.is_bool() {
            sim_core::value::Value::Bool(value != 0.0)
        } else {
            sim_core::value::Value::Float(value)
        };
        let result = self
            .state
            .write(device, variable, model_value, WriteSource::Protocol);
        match result {
            Ok(()) => tracing::info!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "eip",
                event = "write",
                device_id = device,
                variable = variable,
                point = point,
                result = "ok",
                "eip writeback"
            ),
            Err(error) => tracing::warn!(
                target: "simulator::driver",
                driver_id = self.driver_id.as_str(),
                protocol = "eip",
                event = "reject",
                device_id = device,
                variable = variable,
                point = point,
                result = "rejected",
                error = %error,
                "eip writeback rejected"
            ),
        }
    }
}

/// Report a mapping the face is not serving right now, naming the reason
/// ([`SimulationState::absence_reason`]) so a disabled device is never logged as
/// a bad config (D93 makes it a legal, lazy reference).
fn warn_missing(
    st: &mut ImageState,
    point: &str,
    state: &crate::simulation::SimulationState,
    driver_id: &str,
) {
    if st.warned.insert(point.to_string()) {
        let reason = state.absence_reason(point);
        tracing::warn!(
            target: "simulator::driver",
            driver_id,
            protocol = "eip",
            event = "mapped_point_missing",
            point,
            reason = reason,
            "eip mapped point is not projected"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eip::config::{validate_mappings, EipTagType};
    use crate::simulation::SimulationHandle;
    use ethernetip_connections::{Assembly, AssemblyKind};
    use ethernetip_logix::CipType;
    use sim_core::value::Value;

    fn plant() -> String {
        r#"
version: 1
plant: { id: eip-image }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: temp, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: { constant: { value: 1.5 } } }
      - { id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: { constant: { value: 4660 } } }
      - { id: word_cmd, type: u16, kind: control, access: RW, owner: client, default: 0 }
      - { id: pump, type: bool, kind: control, access: RW, owner: client, default: true }
      - { id: setpoint, type: f32, kind: control, access: RW, owner: client, default: 0 }
devices:
  - { id: dev1, type: bench }
"#
        .to_string()
    }

    fn tag(point: &str, name: &str, ty: EipTagType) -> EipTagMap {
        EipTagMap {
            point: point.into(),
            tag: name.into(),
            ty,
        }
    }

    fn add_tag(reg: &TagRegistry, m: &EipTagMap) {
        let ty = match m.ty {
            EipTagType::Bool => CipType::Bool,
            EipTagType::Sint => CipType::Sint,
            EipTagType::Int => CipType::Int,
            EipTagType::Dint => CipType::Dint,
            EipTagType::Lint => CipType::Lint,
            EipTagType::Usint => CipType::Usint,
            EipTagType::Uint => CipType::Uint,
            EipTagType::Udint => CipType::Udint,
            EipTagType::Ulint => CipType::Ulint,
            EipTagType::Real => CipType::Real,
            EipTagType::Lreal => CipType::Lreal,
        };
        reg.add_atomic(&m.tag, ty).unwrap();
    }

    fn state() -> Arc<SimulationState> {
        let dir = std::env::temp_dir().join(format!(
            "eip-image-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plant.yaml");
        std::fs::write(&path, plant()).unwrap();
        let model = Arc::new(sim_core::model::Model::load(&path).expect("load"));
        // Leak the handle so the tick thread keeps serving write requests.
        let sim: &'static mut SimulationHandle =
            Box::leak(Box::new(SimulationHandle::new(model).expect("sim")));
        let _ = std::fs::remove_dir_all(dir);
        sim.state().clone()
    }

    #[test]
    fn tags_sync_and_write_back() {
        let state = state();
        let tags = vec![
            tag("dev1.temp", "Temp", EipTagType::Real),
            tag("dev1.setpoint", "Setpoint", EipTagType::Real),
        ];
        let reg = TagRegistry::new();
        for m in &tags {
            add_tag(&reg, m);
        }
        let assemblies = Vec::new();
        let points = Vec::new();
        let areg = AssemblyRegistry::new();
        let image = EipImage::new(state.clone(), tags, reg.clone(), assemblies, points, areg);
        image.sync_once();
        assert_eq!(reg.get_by_name("Temp").unwrap().data, 1.5f32.to_le_bytes());

        // Client write detected by polling.
        reg.set_by_name("Setpoint", &12.5f32.to_le_bytes()).unwrap();
        image.sync_once();
        assert_eq!(
            state.value("dev1", "setpoint").map(|v| v.value),
            Some(Value::Float(12.5))
        );
    }

    #[test]
    fn input_output_assemblies_project_both_directions() {
        let state = state();
        let tags = Vec::new();
        let assemblies = vec![EipAssemblyCfg {
            instance: 100,
            kind: EipAssemblyKind::Output,
            size: 8,
        }];
        let points = vec![EipAssemblyPointMap {
            point: "dev1.word_cmd".into(),
            assembly: 100,
            offset: 0,
            bit: None,
            ty: EipTagType::Uint,
        }];
        let areg = AssemblyRegistry::new();
        areg.insert(Assembly::new(100, AssemblyKind::Output, 8))
            .unwrap();
        let image = EipImage::new(
            state.clone(),
            tags,
            TagRegistry::new(),
            assemblies,
            points,
            areg.clone(),
        );
        image.sync_once();
        // Output assemblies are originator-produced: the image does NOT push
        // model values into them. The buffer starts zeroed.
        let guard = areg.shared_buffer(100).unwrap();
        assert_eq!(&guard.read().unwrap()[..2], &[0, 0]);
        drop(guard);
        image.sync_once();

        // Output direction: a client-produced value changes the model.
        areg.update(100, &[0x39, 0x05, 0, 0, 0, 0, 0, 0]).unwrap();
        image.sync_once();
        assert_eq!(
            state.value("dev1", "word_cmd").map(|v| v.value),
            Some(Value::UInt(1337))
        );
    }

    #[test]
    fn mappings_validator_catches_overlap_and_bad_assembly() {
        let error = validate_mappings(
            &[
                tag("dev1.a", "A", EipTagType::Real),
                tag("dev1.b", "A", EipTagType::Real),
            ],
            &[],
            &[],
        )
        .expect_err("duplicate tag");
        assert!(error.contains("more than once"), "{error}");

        let error = validate_mappings(
            &[tag("dev1.a", "A", EipTagType::Real)],
            &[EipAssemblyCfg {
                instance: 7,
                kind: EipAssemblyKind::Input,
                size: 4,
            }],
            &[EipAssemblyPointMap {
                point: "dev1.a".into(),
                assembly: 8,
                offset: 0,
                bit: None,
                ty: EipTagType::Uint,
            }],
        )
        .expect_err("undeclared assembly");
        assert!(error.contains("not declared"), "{error}");
    }
}
