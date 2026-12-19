//! Non-overlapping half-open integer intervals for O(log n) address-space
//! validation and auto-allocation (T8.2).
//!
//! The protocol map builders and mapping validators used to scan a growing
//! `Vec` of ranges for every point, turning a 100k-point plant into O(n²)
//! load time (IEC 101/104 auto-allocation ~20 s; S7/MELSEC validation
//! ~11–13 s). `IntervalSet` stores `start -> end` in a `BTreeMap`; adjacent
//! intervals are merged so a sequential allocation stays a single range.

use std::collections::BTreeMap;

/// A set of non-overlapping half-open intervals `[start, end)` over `u32`.
#[derive(Debug, Clone, Default)]
pub struct IntervalSet {
    ranges: BTreeMap<u32, u32>,
}

impl IntervalSet {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `[start, start + len)` overlaps any stored interval.
    #[must_use]
    pub fn overlaps(&self, start: u32, len: u32) -> bool {
        let Some(end) = start.checked_add(len) else {
            return true;
        };
        if let Some((_, &existing_end)) = self.ranges.range(..=start).next_back() {
            if existing_end > start {
                return true;
            }
        }
        if let Some((&existing_start, _)) = self.ranges.range(start..).next() {
            if existing_start < end {
                return true;
            }
        }
        false
    }

    /// Reserve `[start, start + len)`. Returns `false` when it overlaps an
    /// existing interval; nothing is changed in that case.
    pub fn reserve(&mut self, start: u32, len: u32) -> bool {
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if len == 0 || self.overlaps(start, len) {
            return len == 0;
        }
        let previous = self
            .ranges
            .range(..=start)
            .next_back()
            .map(|(&start, &end)| (start, end));
        let next = self
            .ranges
            .range(start..)
            .next()
            .map(|(&start, &end)| (start, end));
        let merge_previous = previous.filter(|&(_, existing_end)| existing_end == start);
        let merge_next = next.filter(|&(existing_start, _)| existing_start == end);
        if let Some((existing_start, _)) = merge_previous {
            self.ranges.remove(&existing_start);
        }
        if let Some((existing_start, _)) = merge_next {
            self.ranges.remove(&existing_start);
        }
        let merged_start = merge_previous
            .map(|(existing_start, _)| existing_start)
            .unwrap_or(start);
        let merged_end = merge_next
            .map(|(_, existing_end)| existing_end)
            .unwrap_or(end);
        self.ranges.insert(merged_start, merged_end);
        true
    }

    /// First integer `>= from` not covered by any stored interval.
    #[must_use]
    pub fn first_free(&self, from: u32) -> u32 {
        let mut candidate = from;
        loop {
            match self.ranges.range(..=candidate).next_back() {
                Some((_, &existing_end)) if existing_end > candidate => candidate = existing_end,
                _ => return candidate,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_merges_and_finds_the_first_gap() {
        let mut set = IntervalSet::new();
        assert_eq!(set.first_free(0), 0);
        assert!(set.reserve(10, 1));
        assert!(set.reserve(11, 1));
        assert!(set.reserve(13, 1));
        assert!(!set.reserve(10, 1), "duplicate must be refused");
        assert!(!set.reserve(9, 2), "left overlap must be refused");
        assert!(!set.reserve(13, 1), "right overlap must be refused");
        assert_eq!(set.first_free(0), 0);
        assert_eq!(set.first_free(10), 12);
        assert_eq!(set.first_free(13), 14);
        assert!(set.reserve(12, 1));
        assert_eq!(set.first_free(10), 14, "adjacent ranges merge into 10..=14");
    }
}
