//! Deterministic PRNGs and bit-exact hashes matching kino's JS engine.

/// Default mulberry32 seed used by kino's script runtime (`"kino"` in ASCII).
pub const KINO_DEFAULT_SEED: u32 = 0x6b69_6e6f;

/// Chris Wellons' `lowbias32` 32-bit integer hash matching JS `Math.imul` bit-for-bit.
#[inline]
pub fn lowbias32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    h
}

/// One mixing step of kino's `behavior.js` integer hash.
#[inline]
pub fn behavior_hash_step(state: u32, value: u32) -> u32 {
    let mut s = (state ^ value).wrapping_mul(0x7feb_352d);
    s ^= s >> 15;
    s = s.wrapping_mul(0x846c_a68b);
    s ^= s >> 16;
    s
}

/// 32-bit unsigned integer hash of a slice of signed 32-bit values matching `behavior.js`.
pub fn behavior_hash_u32(values: &[i32]) -> u32 {
    let mut state: u32 = 0x9e37_79b9;
    for &value in values {
        state = behavior_hash_step(state, value as u32);
    }
    state
}

/// Deterministic hash of integer values mapped to `[-1.0, 1.0]`, matching `behavior.js`.
pub fn behavior_hash(values: &[i32]) -> f64 {
    (behavior_hash_u32(values) as f64 / 0xffff_ffffu32 as f64) * 2.0 - 1.0
}

/// String key hash matching `behavior.js` `keyNumber` (UTF-16 code units, base 31, wrapping i32).
pub fn key_number(key: &str) -> i32 {
    let mut value: i32 = 0;
    for unit in key.encode_utf16() {
        value = value.wrapping_mul(31).wrapping_add(unit as i32);
    }
    value
}

/// Quintic fade `t^3 * (t * (6t - 15) + 10)` with zero first and second derivatives at endpoints.
#[inline]
pub fn quintic_fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Smooth 1D value noise in `[-1.0, 1.0]` matching `behavior.js` `noise1`.
pub fn noise1(seed: i32, channel: i32, x: f64) -> f64 {
    if !x.is_finite() {
        return 0.0;
    }
    let index_f = x.floor();
    let index = index_f as i64 as i32;
    let a = behavior_hash(&[seed, channel, index]);
    let b = behavior_hash(&[seed, channel, index.wrapping_add(1)]);
    a + (b - a) * quintic_fade(x - index_f)
}

/// Mulberry32 deterministic PRNG matching `scriptRuntime.js` bit-for-bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mulberry32 {
    state: u32,
}

impl Mulberry32 {
    /// Creates a new generator with the given 32-bit seed.
    pub const fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    /// Creates a new generator initialized with kino's default seed (`0x6b696e6f`).
    pub const fn default_kino() -> Self {
        Self::new(KINO_DEFAULT_SEED)
    }

    /// Returns the internal 32-bit state.
    pub const fn state(&self) -> u32 {
        self.state
    }

    /// Advances the generator and returns the next unsigned 32-bit integer.
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut value = (self.state ^ (self.state >> 15)).wrapping_mul(self.state | 1);
        value ^= value.wrapping_add((value ^ (value >> 7)).wrapping_mul(value | 61));
        value ^ (value >> 14)
    }

    /// Advances the generator and returns a uniform float in `[0.0, 1.0)`.
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u32() as f64) / 4_294_967_296.0
    }

    /// Fills `dest` with deterministic bytes using the same progression as `scriptRuntime.js`.
    pub fn fill_bytes(&mut self, dest: &mut [u8]) {
        for slot in dest.iter_mut() {
            *slot = (self.next_f64() * 256.0).floor() as u8;
        }
    }
}

/// Creates a `Mulberry32` PRNG from `seed`.
pub const fn mulberry32(seed: u32) -> Mulberry32 {
    Mulberry32::new(seed)
}

/// 32-bit avalanche mixer matching `expression.js` `mix32`.
#[inline]
pub fn mix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

/// Derives the initial 32-bit state for expression `hash()` and `noise()` from a numeric seed.
pub fn expr_seed_state(seed: f64) -> u32 {
    let s = if seed.is_finite() {
        (seed.floor() as i64 as i32) as u32
    } else {
        0
    };
    mix32(s.wrapping_mul(0x9e37_79b1).wrapping_add(0x632b_e5ab))
}

/// Bit-level IEEE-754 `f64` hash matching `expression.js` `hashFloat`.
///
/// Normalizes `-0.0` to `+0.0` so both zero signs produce identical hashes.
#[inline]
pub fn hash_f64(mut h: u32, x: f64) -> u32 {
    let normalized = if x == 0.0 { 0.0_f64 } else { x };
    let bits = normalized.to_bits();
    let lo = bits as u32;
    let hi = (bits >> 32) as u32;
    h = mix32(h ^ lo);
    mix32(h.wrapping_add(hi).wrapping_add(0x27d4_eb2f))
}

/// Deterministic hash matching `linkedComponents.js` `stableHash(value, salt)` character-for-character.
///
/// Mirrors JS `second ^= second >>> 13` producing a signed 32-bit integer before `toString(16).padStart(8, "0")`.
pub fn stable_hash_with_salt(value: &str, salt: u32) -> String {
    let mut first = 0x811c_9dc5u32 ^ salt;
    let mut second_u = 0x9e37_79b9u32.wrapping_add(salt);
    let mut has_looped = false;
    for (index, unit) in value.encode_utf16().enumerate() {
        let code = unit as u32;
        first = (first ^ code).wrapping_mul(0x0100_0193);
        second_u = (second_u ^ code.wrapping_add(index as u32)).wrapping_mul(0x85eb_ca6b);
        second_u ^= second_u >> 13;
        has_looped = true;
    }
    let second_str = if has_looped && (second_u as i32) < 0 {
        let abs_val = (second_u as i32 as i64).unsigned_abs();
        let raw = format!("-{abs_val:x}");
        if raw.len() < 8 {
            format!("{}{raw}", "0".repeat(8 - raw.len()))
        } else {
            raw
        }
    } else {
        format!("{second_u:08x}")
    };
    format!("{first:08x}{second_str}")
}

/// Deterministic 16-hex-character hash with `salt = 0`, matching `linkedComponents.js` `stableHash`.
pub fn stable_hash(value: &str) -> String {
    stable_hash_with_salt(value, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowbias32_matches_js_imul() {
        // Verified against Node.js Math.imul implementation.
        assert_eq!(lowbias32(0), 0);
        assert_eq!(lowbias32(1), 0x6889_90c0);
        assert_eq!(lowbias32(42), 0x1727_33c2);
        assert_eq!(lowbias32(0xffff_ffff), 0x6768_824a);
    }

    #[test]
    fn behavior_hash_and_noise1_match_js() {
        let h1 = behavior_hash(&[0, 1, 2]);
        let h2 = behavior_hash(&[0, 1, 2]);
        assert_eq!(h1, h2);
        assert!((-1.0..=1.0).contains(&h1));
        assert_ne!(behavior_hash(&[0, 1, 2]), behavior_hash(&[0, 1, 3]));
        assert!((noise1(42, 7, 1.35) - (-0.546376275818391)).abs() < 1e-12);
        assert!((noise1(42, 7, -2.7) - 0.8715374210831751).abs() < 1e-12);
    }

    #[test]
    fn mulberry32_matches_kino_default_seed() {
        let mut rng = Mulberry32::default_kino();
        assert_eq!(rng.next_u32(), 0xae55_1793);
        assert_eq!(rng.next_u32(), 0x11b0_2a3a);
        assert_eq!(rng.next_u32(), 0xfe9d_eb0b);
        let mut rng2 = mulberry32(KINO_DEFAULT_SEED);
        assert_eq!(rng2.next_u32(), 0xae55_1793);
        let f = rng.next_f64();
        assert!((0.0..1.0).contains(&f));
    }

    #[test]
    fn hash_f64_normalizes_negative_zero() {
        let seed = expr_seed_state(0.0);
        assert_eq!(hash_f64(seed, 0.0), hash_f64(seed, -0.0));
        assert_ne!(hash_f64(seed, 0.0), hash_f64(seed, 1.0));
    }

    #[test]
    fn stable_hash_matches_js_linked_components() {
        let h0 = stable_hash("layer-1\0animation\0anim-1");
        let h1 = stable_hash_with_salt("layer-1\0animation\0anim-1", 1);
        assert_eq!(h0, "507e27811a3ba86b");
        assert_eq!(h1, "3788f2b0-4cc6e98d");
    }
}
