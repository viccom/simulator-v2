// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! FINS memory image (word-addressed areas; bits live inside words).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use sim_core::value::Value;
use sim_core::write::WriteSource;

use crate::simulation::SimulationState;

use super::config::{FinsArea, FinsMap, FinsType, FinsWordOrder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// No mapping exists for the requested area.
    NotConfigured,
    /// Bit access on DM, or a bit position above 15.
    InvalidBitAccess,
    /// `address + count` overflowed the 16-bit FINS address field.
    AddressOverflow,
    /// The operation asks for zero elements; the server maps this to a
    /// normal completion instead of calling the image.
    EmptyRange,
    /// The first element lies outside the mapped extent (FINS 11:03).
    StartOutOfRange,
    /// The first element is valid but the range end exceeds the extent
    /// (FINS 11:04).
    EndOutOfRange,
}

#[derive(Debug, Default)]
struct AreaStore {
    extent: u16,
    words: HashMap<u16, u16>,
}

#[derive(Clone)]
pub struct FinsImage {
    inner: Arc<Mutex<ImageState>>,
    state: Arc<SimulationState>,
    maps: Arc<Vec<FinsMap>>,
    order: FinsWordOrder,
}

struct ImageState {
    image_snapshot: Option<Arc<sim_core::snapshot::Snapshot>>,
    warned: HashSet<String>,
    areas: HashMap<FinsArea, AreaStore>,
    last_words: HashMap<(FinsArea, u16), Vec<u16>>,
    last_bits: HashMap<(FinsArea, u16, u8), bool>,
    logged_initial: bool,
}

impl FinsImage {
    pub fn new(state: Arc<SimulationState>, maps: Vec<FinsMap>, order: FinsWordOrder) -> Self {
        let mut areas: HashMap<FinsArea, AreaStore> = HashMap::new();
        for map in &maps {
            let store = areas.entry(map.area).or_default();
            let end = map
                .address
                .saturating_add(map.ty.width_words().max(1) as u16);
            store.extent = store.extent.max(end);
        }
        Self {
            state,
            inner: Arc::new(Mutex::new(ImageState {
                image_snapshot: None,
                warned: HashSet::new(),
                areas,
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
                    if map.ty.is_bool() {
                        let bit = map.bit.expect("validated");
                        st.last_bits.insert((map.area, map.address, bit), false);
                        writes +=
                            usize::from(set_bit(&mut st.areas, map.area, map.address, bit, false));
                    } else {
                        let zero = vec![0u16; map.ty.width_words() as usize];
                        writes +=
                            usize::from(set_words(&mut st.areas, map.area, map.address, &zero));
                        st.last_words.insert((map.area, map.address), zero);
                    }
                    continue;
                };
                if map.ty.is_bool() {
                    let bit = map.bit.expect("validated");
                    let current = get_bit(&st.areas, map.area, map.address, bit);
                    let last = st.last_bits.get(&(map.area, map.address, bit)).copied();
                    if let Some(last) = last {
                        if current != last {
                            // Client write: the image moved, so the model
                            // follows through the unified path.
                            self.write_back_bool(map, current);
                            st.last_bits.insert((map.area, map.address, bit), current);
                            continue;
                        }
                    }
                    let expected = value != 0.0;
                    if current != expected
                        && set_bit(&mut st.areas, map.area, map.address, bit, expected)
                    {
                        writes += 1;
                    }
                    st.last_bits.insert((map.area, map.address, bit), expected);
                } else {
                    let expected = encode_value(map.ty, value, self.order);
                    let current = get_words(
                        &st.areas,
                        map.area,
                        map.address,
                        map.ty.width_words() as usize,
                    );
                    let last = st.last_words.get(&(map.area, map.address));
                    if let Some(last) = last {
                        if current != *last {
                            if let Some(value) = decode_value(map.ty, &current, self.order) {
                                self.write_back_value(map, value);
                            }
                            st.last_words.insert((map.area, map.address), current);
                            continue;
                        }
                    }
                    if current != expected
                        && set_words(&mut st.areas, map.area, map.address, &expected)
                    {
                        writes += 1;
                    }
                    st.last_words.insert((map.area, map.address), expected);
                }
            }
        }
        let _ = first;
        writes
    }

    pub fn read_words(
        &self,
        area: FinsArea,
        address: u16,
        count: u16,
    ) -> Result<Vec<u16>, ImageError> {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.areas.get(&area) else {
            return Err(ImageError::NotConfigured);
        };
        let end = address
            .checked_add(count)
            .ok_or(ImageError::AddressOverflow)?;
        if count == 0 {
            return Err(ImageError::EmptyRange);
        }
        if address >= store.extent {
            return Err(ImageError::StartOutOfRange);
        }
        if end > store.extent {
            return Err(ImageError::EndOutOfRange);
        }
        Ok((address..end)
            .map(|a| *store.words.get(&a).unwrap_or(&0))
            .collect())
    }

    pub fn write_words(
        &self,
        area: FinsArea,
        address: u16,
        values: &[u16],
    ) -> Result<(), ImageError> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.areas.get_mut(&area) else {
            return Err(ImageError::NotConfigured);
        };
        let end = address
            .checked_add(values.len() as u16)
            .ok_or(ImageError::AddressOverflow)?;
        if values.is_empty() {
            return Err(ImageError::EmptyRange);
        }
        if address >= store.extent {
            return Err(ImageError::StartOutOfRange);
        }
        if end > store.extent {
            return Err(ImageError::EndOutOfRange);
        }
        for (i, value) in values.iter().enumerate() {
            store.words.insert(address + i as u16, *value);
        }
        Ok(())
    }

    /// Read `count` consecutive bit elements starting at `(address, bit)`.
    /// FINS defines each bit as one element, so the sequence advances the
    /// bit position and carries into the next word at bit 15. The whole
    /// range is validated before any value is produced.
    pub fn read_bits(
        &self,
        area: FinsArea,
        address: u16,
        bit: u8,
        count: u16,
    ) -> Result<Vec<bool>, ImageError> {
        if area == FinsArea::DM || bit > 15 {
            return Err(ImageError::InvalidBitAccess);
        }
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.areas.get(&area) else {
            return Err(ImageError::NotConfigured);
        };
        let start = u32::from(address) * 16 + u32::from(bit);
        let end = start
            .checked_add(u32::from(count))
            .ok_or(ImageError::AddressOverflow)?;
        let limit = u32::from(store.extent) * 16;
        if count == 0 {
            return Err(ImageError::EmptyRange);
        }
        if start >= limit {
            return Err(ImageError::StartOutOfRange);
        }
        if end > limit {
            return Err(ImageError::EndOutOfRange);
        }
        Ok((start..end)
            .map(|i| get_bit(&st.areas, area, (i / 16) as u16, (i % 16) as u8))
            .collect())
    }

    /// Write consecutive bit elements starting at `(address, bit)`. The
    /// range is validated under the image lock before the first bit is
    /// touched, so a rejected write cannot leave a partial update behind.
    pub fn write_bits(
        &self,
        area: FinsArea,
        address: u16,
        bit: u8,
        values: &[bool],
    ) -> Result<(), ImageError> {
        if area == FinsArea::DM || bit > 15 {
            return Err(ImageError::InvalidBitAccess);
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.areas.get(&area) else {
            return Err(ImageError::NotConfigured);
        };
        let start = u32::from(address) * 16 + u32::from(bit);
        let end = start
            .checked_add(values.len() as u32)
            .ok_or(ImageError::AddressOverflow)?;
        let limit = u32::from(store.extent) * 16;
        if values.is_empty() {
            return Err(ImageError::EmptyRange);
        }
        if start >= limit {
            return Err(ImageError::StartOutOfRange);
        }
        if end > limit {
            return Err(ImageError::EndOutOfRange);
        }
        for (offset, value) in values.iter().enumerate() {
            let i = start + offset as u32; // validated: i < end <= limit
            set_bit(&mut st.areas, area, (i / 16) as u16, (i % 16) as u8, *value);
        }
        Ok(())
    }

    pub fn read_bit(&self, area: FinsArea, address: u16, bit: u8) -> Result<bool, ImageError> {
        if area == FinsArea::DM || bit > 15 {
            return Err(ImageError::InvalidBitAccess);
        }
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.areas.get(&area) else {
            return Err(ImageError::NotConfigured);
        };
        if address >= store.extent {
            return Err(ImageError::StartOutOfRange);
        }
        Ok(get_bit(&st.areas, area, address, bit))
    }

    pub fn write_bit(
        &self,
        area: FinsArea,
        address: u16,
        bit: u8,
        value: bool,
    ) -> Result<(), ImageError> {
        if area == FinsArea::DM || bit > 15 {
            return Err(ImageError::InvalidBitAccess);
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.areas.get(&area) else {
            return Err(ImageError::NotConfigured);
        };
        if address >= store.extent {
            return Err(ImageError::StartOutOfRange);
        }
        set_bit(&mut st.areas, area, address, bit, value);
        Ok(())
    }
}

impl FinsImage {
    fn read_point(&self, point: &str) -> Option<f64> {
        let (device, variable) = point.split_once('.')?;
        self.state
            .project("fins", device, variable)
            .map(|value| match &value.value {
                Value::Bool(on) => f64::from(u8::from(*on)),
                v => v.as_f64().unwrap_or(0.0),
            })
    }

    fn write_back_bool(&self, map: &FinsMap, on: bool) {
        let (device, variable) = map
            .point
            .split_once('.')
            .unwrap_or((map.point.as_str(), ""));
        let _ = self
            .state
            .write(device, variable, Value::Bool(on), WriteSource::Protocol);
    }

    fn write_back_value(&self, map: &FinsMap, value: f64) {
        let (device, variable) = map
            .point
            .split_once('.')
            .unwrap_or((map.point.as_str(), ""));
        let _ = self
            .state
            .write(device, variable, Value::Float(value), WriteSource::Protocol);
    }
}

fn encode_value(ty: FinsType, value: f64, order: FinsWordOrder) -> Vec<u16> {
    match ty {
        FinsType::Bool => Vec::new(),
        FinsType::U16 => vec![value.round().clamp(0.0, u16::MAX as f64) as u16],
        FinsType::I16 => {
            vec![value.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16 as u16]
        }
        FinsType::U32 => split_u32(value.round().clamp(0.0, u32::MAX as f64) as u32, order),
        FinsType::I32 => split_u32(
            value.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32 as u32,
            order,
        ),
        FinsType::F32 => split_u32((value as f32).to_bits(), order),
    }
}

fn decode_value(ty: FinsType, words: &[u16], order: FinsWordOrder) -> Option<f64> {
    if words.len() != ty.width_words() as usize {
        return None;
    }
    Some(match ty {
        FinsType::Bool => return None,
        FinsType::U16 => words[0] as f64,
        FinsType::I16 => words[0] as i16 as f64,
        FinsType::U32 => join_u32(words, order) as f64,
        FinsType::I32 => join_u32(words, order) as i32 as f64,
        FinsType::F32 => f32::from_bits(join_u32(words, order)) as f64,
    })
}

fn split_u32(value: u32, order: FinsWordOrder) -> Vec<u16> {
    let low = (value & 0xFFFF) as u16;
    let high = (value >> 16) as u16;
    match order {
        FinsWordOrder::LowHigh => vec![low, high],
        FinsWordOrder::HighLow => vec![high, low],
    }
}

fn join_u32(words: &[u16], order: FinsWordOrder) -> u32 {
    let (low, high) = match order {
        FinsWordOrder::LowHigh => (words[0], words[1]),
        FinsWordOrder::HighLow => (words[1], words[0]),
    };
    u32::from(low) | (u32::from(high) << 16)
}

fn get_words(
    areas: &HashMap<FinsArea, AreaStore>,
    area: FinsArea,
    address: u16,
    width: usize,
) -> Vec<u16> {
    let Some(store) = areas.get(&area) else {
        return vec![0; width];
    };
    (0..width as u16)
        .map(|i| *store.words.get(&(address + i)).unwrap_or(&0))
        .collect()
}

fn set_words(
    areas: &mut HashMap<FinsArea, AreaStore>,
    area: FinsArea,
    address: u16,
    values: &[u16],
) -> bool {
    let Some(store) = areas.get_mut(&area) else {
        return false;
    };
    let mut changed = false;
    for (i, value) in values.iter().enumerate() {
        let current = store.words.get(&(address + i as u16)).copied().unwrap_or(0);
        if current != *value {
            store.words.insert(address + i as u16, *value);
            changed = true;
        }
    }
    changed
}

fn get_bit(areas: &HashMap<FinsArea, AreaStore>, area: FinsArea, address: u16, bit: u8) -> bool {
    areas
        .get(&area)
        .map(|s| s.words.get(&address).copied().unwrap_or(0))
        .map(|word| (word & (1u16 << bit)) != 0)
        .unwrap_or(false)
}

fn set_bit(
    areas: &mut HashMap<FinsArea, AreaStore>,
    area: FinsArea,
    address: u16,
    bit: u8,
    value: bool,
) -> bool {
    let Some(store) = areas.get_mut(&area) else {
        return false;
    };
    let current = store.words.get(&address).copied().unwrap_or(0);
    let mask = 1u16 << bit;
    let next = if value {
        current | mask
    } else {
        current & !mask
    };
    if next == current {
        return false;
    }
    store.words.insert(address, next);
    true
}

/// Report a mapping the face is not serving right now, naming the reason
/// (`SimulationState::absence_reason`) so a disabled device is never logged as a
/// bad config - D93 makes that mapping a legal, lazy reference.
fn warn_missing(st: &mut ImageState, point: &str, state: &crate::simulation::SimulationState) {
    if st.warned.insert(point.to_string()) {
        let reason = state.absence_reason(point);
        eprintln!("[fins] mapped point {point} is not projected ({reason}); reads 0 until it is");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T5.12: the FINS `word_order` knob is the same idea as MELSEC's — 32-bit
    /// values occupy two words and `high_low` puts the high word at the lower
    /// address. The HighLow branch previously had no assertions at all.
    #[test]
    fn high_low_word_order_is_the_inverse_of_low_high() {
        for (ty, value) in [
            (FinsType::U32, 0xABCD_1234u32 as f64),
            (FinsType::I32, -123_456i32 as u32 as f64),
            (FinsType::F32, 1.5f32 as f64),
        ] {
            let low_high = encode_value(ty, value, FinsWordOrder::LowHigh);
            let high_low = encode_value(ty, value, FinsWordOrder::HighLow);
            assert_eq!(low_high.len(), 2, "{ty:?} must occupy two words");
            assert_eq!(high_low.len(), 2, "{ty:?} must occupy two words");
            assert_eq!(
                high_low,
                [low_high[1], low_high[0]],
                "{ty:?}: high_low must swap the low_high pair"
            );
        }
    }

    #[test]
    fn high_low_round_trips_every_32_bit_type() {
        let bits = 0xABCD_1234u32;
        for (ty, value) in [
            (FinsType::U32, bits as f64),
            (FinsType::I32, bits as i32 as f64),
            (FinsType::F32, f32::from_bits(bits) as f64),
        ] {
            let words = encode_value(ty, value, FinsWordOrder::HighLow);
            let back = decode_value(ty, &words, FinsWordOrder::HighLow).expect("decode");
            assert!(
                (back - value).abs() <= (value.abs() * 1e-6).max(1.0),
                "{ty:?}: {value} round-tripped to {back}"
            );
        }
        let words = encode_value(FinsType::F32, 1.5, FinsWordOrder::HighLow);
        assert_eq!(
            decode_value(FinsType::F32, &words, FinsWordOrder::HighLow),
            Some(1.5)
        );
    }

    #[test]
    fn decoding_with_the_wrong_order_yields_a_different_value() {
        let words = encode_value(FinsType::U32, 0xABCD_1234u32 as f64, FinsWordOrder::HighLow);
        let as_high_low = decode_value(FinsType::U32, &words, FinsWordOrder::HighLow).unwrap();
        let as_low_high = decode_value(FinsType::U32, &words, FinsWordOrder::LowHigh).unwrap();
        assert_eq!(as_high_low, 0xABCD_1234u32 as f64);
        assert_ne!(as_low_high, as_high_low, "a wrong word_order must show up");
        assert_eq!(as_low_high, 0x1234_ABCDu32 as f64);
    }

    #[test]
    fn sixteen_bit_types_ignore_word_order() {
        for ty in [FinsType::U16, FinsType::I16] {
            let value = 4660_f64;
            assert_eq!(
                encode_value(ty, value, FinsWordOrder::LowHigh),
                encode_value(ty, value, FinsWordOrder::HighLow),
                "{ty:?} is a single word, so the order must not matter"
            );
        }
    }
}
