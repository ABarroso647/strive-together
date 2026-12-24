/// Small deterministic PRNG (Mulberry32) shared by demo seeds and wrapped visuals.
pub struct Mulberry32(pub u32);

impl Mulberry32 {
    pub fn new(seed: u32) -> Self {
        Self(seed)
    }

    /// Seeds from a full 64-bit value by folding both halves together.
    pub fn from_u64(seed: u64) -> Self {
        Self(((seed >> 32) as u32) ^ (seed as u32))
    }

    /// Next value in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6D2B_79F5);
        let mut x = self.0;
        x = (x ^ (x >> 15)).wrapping_mul(x | 1);
        x ^= x.wrapping_add((x ^ (x >> 7)).wrapping_mul(x | 61));
        ((x ^ (x >> 14)) as f64) / 4_294_967_296.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_u64_uses_high_bits() {
        let mut low = Mulberry32::from_u64(1);
        let mut high = Mulberry32::from_u64((1u64 << 32) | 1);
        assert_ne!(low.next_f64(), high.next_f64());
    }
}
