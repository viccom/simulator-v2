pub fn fnv1a64(parts: &[&str]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    hash
}

pub fn device_seed(root: u64, device: &str) -> u64 {
    let root = root.to_string();
    fnv1a64(&[&root, device])
}

pub fn variable_seed(root: u64, device: &str, variable: &str) -> u64 {
    let root = root.to_string();
    fnv1a64(&[&root, device, variable])
}

#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }

    pub fn range(&mut self, min: f64, max: f64) -> f64 {
        if max <= min {
            return min;
        }
        min + (max - min) * self.next_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_is_stable() {
        assert_eq!(device_seed(1, "tank1"), device_seed(1, "tank1"));
        assert_ne!(device_seed(1, "tank1"), device_seed(1, "tank2"));
        let mut a = Rng::new(device_seed(1, "tank1"));
        let mut b = Rng::new(device_seed(1, "tank1"));
        assert_eq!(a.next_u64(), b.next_u64());
    }
}
