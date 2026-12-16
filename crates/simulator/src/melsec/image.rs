// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! MELSEC device image and SharedPoints bridge.
//!
//! Word devices are addressed by word, bit devices by bit. The image is
//! sparse but bounded by the configured mapping extent; requests outside
//! that extent are rejected. Client writes are detected by comparing the
//! device image with the last synced snapshot (the MC protocol has no
//! write callback in our server loop).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use sim_core::value::Value;
use sim_core::write::WriteSource;

use crate::simulation::SimulationState;

use super::config::{MelsecDevice, MelsecMap, MelsecType, MelsecWordOrder};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageError(pub &'static str);

#[derive(Debug, Default)]
struct DeviceStore {
    /// Highest address + element width (word or bit) accepted.
    extent: u32,
    words: HashMap<u32, u16>,
    bits: HashMap<u32, bool>,
}

#[derive(Clone)]
pub struct MelsecImage {
    inner: Arc<Mutex<ImageState>>,
    state: Arc<SimulationState>,
    maps: Arc<Vec<MelsecMap>>,
    order: MelsecWordOrder,
}

struct ImageState {
    image_snapshot: Option<Arc<sim_core::snapshot::Snapshot>>,
    warned: HashSet<String>,
    devices: HashMap<MelsecDevice, DeviceStore>,
    last_words: HashMap<(MelsecDevice, u32), Vec<u16>>,
    last_bits: HashMap<(MelsecDevice, u32), bool>,
    logged_initial: bool,
}

impl MelsecImage {
    pub fn new(state: Arc<SimulationState>, maps: Vec<MelsecMap>, order: MelsecWordOrder) -> Self {
        let mut devices: HashMap<MelsecDevice, DeviceStore> = HashMap::new();
        for map in &maps {
            let store = devices.entry(map.device).or_default();
            let end = map
                .address
                .saturating_add(map.ty.width_words().max(1) as u32);
            store.extent = store.extent.max(end);
        }
        Self {
            state,
            inner: Arc::new(Mutex::new(ImageState {
                image_snapshot: None,
                warned: HashSet::new(),
                devices,
                last_words: HashMap::new(),
                last_bits: HashMap::new(),
                logged_initial: false,
            })),
            maps: Arc::new(maps),
            order,
        }
    }

    pub fn sync_once(&self) -> usize {
        let snap = Arc::new(self.state.snapshot());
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
                st.warned.clear();
            }
            if !st.logged_initial {
                st.logged_initial = true;
                first = true;
            }

            for map in self.maps.iter() {
                let Some(value) = self.read_point(&map.point) else {
                    warn_missing(&mut st, &map.point, &self.state);
                    continue;
                };
                if map.ty.is_bool() {
                    let current = get_bit(&st.devices, map.device, map.address);
                    let last = st.last_bits.get(&(map.device, map.address)).copied();
                    if let Some(last) = last {
                        if current != last {
                            // Client write: the image moved, so the model
                            // follows through the unified path.
                            self.write_back_bool(map, current);
                            st.last_bits.insert((map.device, map.address), current);
                            continue;
                        }
                    }
                    let expected = value != 0.0;
                    if current != expected
                        && set_bit(&mut st.devices, map.device, map.address, expected)
                    {
                        writes += 1;
                    }
                    st.last_bits.insert((map.device, map.address), expected);
                } else {
                    let expected = encode_value(map.ty, value, self.order);
                    let current =
                        get_words(&st.devices, map.device, map.address, map.ty.width_words());
                    let last = st.last_words.get(&(map.device, map.address));
                    if let Some(last) = last {
                        if current != *last {
                            if let Some(value) = decode_value(map.ty, &current, self.order) {
                                self.write_back_value(map, value);
                            }
                            st.last_words.insert((map.device, map.address), current);
                            continue;
                        }
                    }
                    if current != expected
                        && set_words(&mut st.devices, map.device, map.address, &expected)
                    {
                        writes += 1;
                    }
                    st.last_words.insert((map.device, map.address), expected);
                }
            }
        }
        let _ = first;
        writes
    }

    pub fn read_words(
        &self,
        device: MelsecDevice,
        address: u32,
        count: u16,
    ) -> Result<Vec<u16>, ImageError> {
        if device.is_bit() {
            return Err(ImageError("word read on a bit device"));
        }
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.devices.get(&device) else {
            return Err(ImageError("device is not configured"));
        };
        let end = address
            .checked_add(count as u32)
            .ok_or(ImageError("address overflow"))?;
        if end > store.extent {
            return Err(ImageError("word read outside device extent"));
        }
        Ok((address..end)
            .map(|a| *store.words.get(&a).unwrap_or(&0))
            .collect())
    }

    pub fn write_words(
        &self,
        device: MelsecDevice,
        address: u32,
        values: &[u16],
    ) -> Result<(), ImageError> {
        if device.is_bit() {
            return Err(ImageError("word write on a bit device"));
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.devices.get_mut(&device) else {
            return Err(ImageError("device is not configured"));
        };
        let end = address
            .checked_add(values.len() as u32)
            .ok_or(ImageError("address overflow"))?;
        if end > store.extent {
            return Err(ImageError("word write outside device extent"));
        }
        for (i, value) in values.iter().enumerate() {
            store.words.insert(address + i as u32, *value);
        }
        Ok(())
    }

    pub fn read_bits(
        &self,
        device: MelsecDevice,
        address: u32,
        count: u16,
    ) -> Result<Vec<bool>, ImageError> {
        if !device.is_bit() {
            return Err(ImageError("bit read on a word device"));
        }
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.devices.get(&device) else {
            return Err(ImageError("device is not configured"));
        };
        let end = address
            .checked_add(count as u32)
            .ok_or(ImageError("address overflow"))?;
        if end > store.extent {
            return Err(ImageError("bit read outside device extent"));
        }
        Ok((address..end)
            .map(|a| *store.bits.get(&a).unwrap_or(&false))
            .collect())
    }

    pub fn write_bits(
        &self,
        device: MelsecDevice,
        address: u32,
        values: &[bool],
    ) -> Result<(), ImageError> {
        if !device.is_bit() {
            return Err(ImageError("bit write on a word device"));
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.devices.get_mut(&device) else {
            return Err(ImageError("device is not configured"));
        };
        let end = address
            .checked_add(values.len() as u32)
            .ok_or(ImageError("address overflow"))?;
        if end > store.extent {
            return Err(ImageError("bit write outside device extent"));
        }
        for (i, value) in values.iter().enumerate() {
            store.bits.insert(address + i as u32, *value);
        }
        Ok(())
    }
}

fn encode_value(ty: MelsecType, value: f64, order: MelsecWordOrder) -> Vec<u16> {
    match ty {
        MelsecType::Bool => Vec::new(),
        MelsecType::U16 => vec![value.round().clamp(0.0, u16::MAX as f64) as u16],
        MelsecType::I16 => {
            vec![value.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16 as u16]
        }
        MelsecType::U32 => split_u32(value.round().clamp(0.0, u32::MAX as f64) as u32, order),
        MelsecType::I32 => split_u32(
            value.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32 as u32,
            order,
        ),
        MelsecType::F32 => split_u32((value as f32).to_bits(), order),
    }
}

fn decode_value(ty: MelsecType, words: &[u16], order: MelsecWordOrder) -> Option<f64> {
    if words.len() != ty.width_words() {
        return None;
    }
    Some(match ty {
        MelsecType::Bool => return None,
        MelsecType::U16 => words[0] as f64,
        MelsecType::I16 => words[0] as i16 as f64,
        MelsecType::U32 => join_u32(words, order) as f64,
        MelsecType::I32 => join_u32(words, order) as i32 as f64,
        MelsecType::F32 => f32::from_bits(join_u32(words, order)) as f64,
    })
}

fn split_u32(value: u32, order: MelsecWordOrder) -> Vec<u16> {
    let low = (value & 0xFFFF) as u16;
    let high = (value >> 16) as u16;
    match order {
        MelsecWordOrder::LowHigh => vec![low, high],
        MelsecWordOrder::HighLow => vec![high, low],
    }
}

fn join_u32(words: &[u16], order: MelsecWordOrder) -> u32 {
    let (low, high) = match order {
        MelsecWordOrder::LowHigh => (words[0], words[1]),
        MelsecWordOrder::HighLow => (words[1], words[0]),
    };
    u32::from(low) | (u32::from(high) << 16)
}

fn get_words(
    devices: &HashMap<MelsecDevice, DeviceStore>,
    device: MelsecDevice,
    address: u32,
    width: usize,
) -> Vec<u16> {
    let Some(store) = devices.get(&device) else {
        return vec![0; width];
    };
    (0..width as u32)
        .map(|i| *store.words.get(&(address + i)).unwrap_or(&0))
        .collect()
}

fn set_words(
    devices: &mut HashMap<MelsecDevice, DeviceStore>,
    device: MelsecDevice,
    address: u32,
    values: &[u16],
) -> bool {
    let Some(store) = devices.get_mut(&device) else {
        return false;
    };
    let mut changed = false;
    for (i, value) in values.iter().enumerate() {
        let current = store.words.get(&(address + i as u32)).copied().unwrap_or(0);
        if current != *value {
            store.words.insert(address + i as u32, *value);
            changed = true;
        }
    }
    changed
}

fn get_bit(
    devices: &HashMap<MelsecDevice, DeviceStore>,
    device: MelsecDevice,
    address: u32,
) -> bool {
    devices
        .get(&device)
        .and_then(|s| s.bits.get(&address).copied())
        .unwrap_or(false)
}

fn set_bit(
    devices: &mut HashMap<MelsecDevice, DeviceStore>,
    device: MelsecDevice,
    address: u32,
    value: bool,
) -> bool {
    let Some(store) = devices.get_mut(&device) else {
        return false;
    };
    if store.bits.get(&address).copied().unwrap_or(false) == value {
        return false;
    }
    store.bits.insert(address, value);
    true
}

impl MelsecImage {
    fn read_point(&self, point: &str) -> Option<f64> {
        let (device, variable) = point.split_once('.')?;
        self.state
            .project("melsec", device, variable)
            .map(|value| match &value.value {
                Value::Bool(on) => f64::from(u8::from(*on)),
                v => v.as_f64().unwrap_or(0.0),
            })
    }

    /// The mapping type decides the model value: bool devices write a bool,
    /// word devices write a float.
    fn write_back_bool(&self, map: &MelsecMap, on: bool) {
        let (device, variable) = map
            .point
            .split_once('.')
            .unwrap_or((map.point.as_str(), ""));
        let _ = self
            .state
            .write(device, variable, Value::Bool(on), WriteSource::Protocol);
    }

    fn write_back_value(&self, map: &MelsecMap, value: f64) {
        let (device, variable) = map
            .point
            .split_once('.')
            .unwrap_or((map.point.as_str(), ""));
        let _ = self
            .state
            .write(device, variable, Value::Float(value), WriteSource::Protocol);
    }
}

/// Report a mapping the face is not serving right now, naming the reason
/// (`SimulationState::absence_reason`) so a disabled device is never logged as a
/// bad config - D93 makes that mapping a legal, lazy reference.
fn warn_missing(st: &mut ImageState, point: &str, state: &crate::simulation::SimulationState) {
    if st.warned.insert(point.to_string()) {
        let reason = state.absence_reason(point);
        eprintln!("[melsec] mapped point {point} is not projected ({reason}); reads 0 until it is");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T5.12: `word_order: high_low` must place the high word first for every
    /// 32-bit type, and it must be the exact inverse of the `low_high` default.
    /// Before this case the HighLow branch had zero assertions anywhere.
    #[test]
    fn high_low_word_order_is_the_inverse_of_low_high() {
        for (ty, value) in [
            (MelsecType::U32, 0xABCD_1234u32 as f64),
            (MelsecType::I32, -123_456i32 as u32 as f64),
            (MelsecType::F32, 1.5f32 as f64),
        ] {
            let low_high = encode_value(ty, value, MelsecWordOrder::LowHigh);
            let high_low = encode_value(ty, value, MelsecWordOrder::HighLow);
            assert_eq!(low_high.len(), 2, "{ty:?} must occupy two words");
            assert_eq!(high_low.len(), 2, "{ty:?} must occupy two words");
            assert_eq!(
                high_low,
                [low_high[1], low_high[0]],
                "{ty:?}: high_low must swap the low_high pair"
            );
            assert_ne!(low_high, high_low, "{ty:?}: a palindromic word pair?");
        }
    }

    #[test]
    fn high_low_round_trips_every_32_bit_type() {
        let bits = 0xABCD_1234u32;
        for (ty, value) in [
            (MelsecType::U32, bits as f64),
            (MelsecType::I32, bits as i32 as f64),
            (MelsecType::F32, f32::from_bits(bits) as f64),
        ] {
            let words = encode_value(ty, value, MelsecWordOrder::HighLow);
            let back = decode_value(ty, &words, MelsecWordOrder::HighLow).expect("decode");
            assert!(
                (back - value).abs() <= (value.abs() * 1e-6).max(1.0),
                "{ty:?}: {value} round-tripped to {back}"
            );
        }
        // f32 must round-trip bit-exactly, not just approximately.
        let words = encode_value(MelsecType::F32, 1.5, MelsecWordOrder::HighLow);
        assert_eq!(
            decode_value(MelsecType::F32, &words, MelsecWordOrder::HighLow),
            Some(1.5)
        );
    }

    #[test]
    fn decoding_with_the_wrong_order_yields_a_different_value() {
        // Guards against the two branches silently collapsing into one: the
        // same wire words must NOT decode identically under both orders.
        let words = encode_value(
            MelsecType::U32,
            0xABCD_1234u32 as f64,
            MelsecWordOrder::HighLow,
        );
        let as_high_low = decode_value(MelsecType::U32, &words, MelsecWordOrder::HighLow).unwrap();
        let as_low_high = decode_value(MelsecType::U32, &words, MelsecWordOrder::LowHigh).unwrap();
        assert_eq!(as_high_low, 0xABCD_1234u32 as f64);
        assert_ne!(
            as_low_high, as_high_low,
            "a misconfigured word_order must be observable"
        );
        assert_eq!(as_low_high, 0x1234_ABCDu32 as f64);
    }

    #[test]
    fn sixteen_bit_types_ignore_word_order() {
        for ty in [MelsecType::U16, MelsecType::I16] {
            let value = 4660_f64;
            assert_eq!(
                encode_value(ty, value, MelsecWordOrder::LowHigh),
                encode_value(ty, value, MelsecWordOrder::HighLow),
                "{ty:?} is a single word, so the order must not matter"
            );
        }
    }
}
