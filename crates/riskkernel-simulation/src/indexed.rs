use rand::SeedableRng;
use rand_chacha::ChaCha12Rng;
use rand_distr::{ChiSquared, Distribution as _, StandardNormal};
use riskkernel_core::{Error, Result};
use serde::Serialize;

#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
use crate::indexed_first_block::{block, key_words};
#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
use rand::RngCore;

const WORDS_PER_SCENARIO: u128 = 1 << 32;
const SCENARIO_LIMIT: u64 = 1 << 36;
const NORMAL_DOMAIN: u64 = 0;
const CHI2_DOMAIN: u64 = 1;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct RngMetadata {
    pub algorithm: &'static str,
    pub normal_sampler: &'static str,
    pub chi2_sampler: &'static str,
    pub mapping_version: u32,
}

impl RngMetadata {
    pub const PINNED: Self = Self {
        algorithm: "ChaCha12/rand_chacha-0.3.1",
        normal_sampler: "ZIGNOR/rand_distr-0.4.3",
        chi2_sampler: "Gamma-Marsaglia-Tsang/rand_distr-0.4.3",
        mapping_version: 1,
    };
}

pub(crate) fn validate_range(scenarios: usize, normals_per_scenario: usize) -> Result<()> {
    if scenarios as u128 > u128::from(SCENARIO_LIMIT) {
        return Err(Error::input(
            "scenario count exceeds indexed RNG counter space",
        ));
    }
    if (normals_per_scenario as u128) * 2 > WORDS_PER_SCENARIO {
        return Err(Error::input(
            "scenario needs more normal draws than its indexed substream allows",
        ));
    }
    Ok(())
}

pub(crate) struct Indexed {
    normal: ChaCha12Rng,
    chi2: ChaCha12Rng,
    #[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
    scalar_key: Option<[u32; 8]>,
}

impl Indexed {
    pub(crate) fn new(seed: u64) -> Self {
        let normal = ChaCha12Rng::seed_from_u64(seed);
        let mut chi2 = normal.clone();
        chi2.set_stream(CHI2_DOMAIN);
        Self {
            normal,
            chi2,
            #[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
            scalar_key: None,
        }
    }

    pub(crate) fn new_scalar(seed: u64) -> Self {
        let indexed = Self::new(seed);
        #[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
        let indexed = Self {
            scalar_key: Some(key_words(indexed.normal.get_seed())),
            ..indexed
        };
        indexed
    }

    pub(crate) fn normals(&mut self, scenario: usize, output: &mut [f64]) -> Result<()> {
        let start = scenario as u128 * WORDS_PER_SCENARIO;
        debug_assert_eq!(self.normal.get_stream(), NORMAL_DOMAIN);
        #[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
        if let Some(key) = &self.scalar_key {
            let mut stream = FirstBlock::new(key, NORMAL_DOMAIN, start, &mut self.normal);
            for slot in output {
                *slot = StandardNormal.sample(&mut stream);
            }
            return stream.check();
        }
        self.normal.set_word_pos(start);
        for slot in output {
            *slot = StandardNormal.sample(&mut self.normal);
        }
        check_words(&self.normal, start)
    }

    pub(crate) fn chi2(&mut self, scenario: usize, sampler: &ChiSquared<f64>) -> Result<f64> {
        let start = scenario as u128 * WORDS_PER_SCENARIO;
        #[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
        if let Some(key) = &self.scalar_key {
            let mut stream = FirstBlock::new(key, CHI2_DOMAIN, start, &mut self.chi2);
            let value = sampler.sample(&mut stream);
            stream.check()?;
            return valid_chi2(value);
        }
        self.chi2.set_word_pos(start);
        let value = sampler.sample(&mut self.chi2);
        check_words(&self.chi2, start)?;
        valid_chi2(value)
    }
}

fn valid_chi2(value: f64) -> Result<f64> {
    if !value.is_finite() || value <= 0.0 {
        return Err(Error::numerical("invalid chi-square draw"));
    }
    Ok(value)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
struct FirstBlock<'a> {
    upstream: &'a mut ChaCha12Rng,
    start: u128,
    words: [u32; 16],
    cursor: usize,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
impl<'a> FirstBlock<'a> {
    fn new(key: &[u32; 8], domain: u64, start: u128, upstream: &'a mut ChaCha12Rng) -> Self {
        Self {
            upstream,
            start,
            words: block(key, (start / 16) as u64, domain),
            cursor: 0,
        }
    }

    fn check(&self) -> Result<()> {
        if self.cursor > self.words.len() {
            check_words(self.upstream, self.start)?;
        }
        Ok(())
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
impl RngCore for FirstBlock<'_> {
    #[inline]
    fn next_u32(&mut self) -> u32 {
        if let Some(word) = self.words.get(self.cursor) {
            self.cursor += 1;
            *word
        } else {
            if self.cursor == self.words.len() {
                self.upstream
                    .set_word_pos(self.start + self.words.len() as u128);
                self.cursor += 1;
            }
            self.upstream.next_u32()
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let low = u64::from(self.next_u32());
        low | (u64::from(self.next_u32()) << 32)
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for chunk in dest.chunks_mut(4) {
            chunk.copy_from_slice(&self.next_u32().to_le_bytes()[..chunk.len()]);
        }
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> std::result::Result<(), rand::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

fn check_words(rng: &ChaCha12Rng, start: u128) -> Result<()> {
    let end = rng.get_word_pos();
    if end < start || end - start > WORDS_PER_SCENARIO {
        return Err(Error::numerical("indexed random substream was exhausted"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::RngCore;

    #[test]
    fn counter_round_trip_and_limit() {
        let mut rng = ChaCha12Rng::seed_from_u64(42);
        let max_start = u128::from(SCENARIO_LIMIT - 1) * WORDS_PER_SCENARIO;
        rng.set_word_pos(max_start);
        assert_eq!(rng.get_word_pos(), max_start);
        rng.set_stream(CHI2_DOMAIN);
        assert_eq!(rng.get_word_pos(), max_start);
        assert_eq!(rng.get_stream(), CHI2_DOMAIN);
        rng.next_u64();
        assert_eq!(rng.get_word_pos(), max_start + 2);
        assert!(check_words(&rng, max_start).is_ok());
        rng.set_word_pos(max_start - 1);
        assert!(check_words(&rng, max_start).is_err());
        rng.set_word_pos(WORDS_PER_SCENARIO + 1);
        assert!(check_words(&rng, 0).is_err());
        assert!(validate_range(SCENARIO_LIMIT as usize, 1).is_ok());
        assert!(validate_range(SCENARIO_LIMIT as usize + 1, 1).is_err());
    }

    #[test]
    fn indexed_draws_are_invariant_to_call_order_and_other_domain() {
        let mut one = Indexed::new(42);
        let mut two = Indexed::new(42);
        let mut a = [0.0; 5];
        let mut b = [0.0; 5];
        let distribution = ChiSquared::new(5.0).unwrap();
        one.normals(13, &mut a).unwrap();
        one.chi2(14, &distribution).unwrap();
        let x = one.chi2(13, &distribution).unwrap();
        let y = two.chi2(13, &distribution).unwrap();
        two.normals(99, &mut b).unwrap();
        two.normals(13, &mut b).unwrap();
        assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits));
        assert_eq!(x.to_bits(), y.to_bits());
        assert_ne!(a[0].to_bits(), x.to_bits());
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
#[cfg(test)]
mod first_block_tests {
    use super::*;

    #[test]
    fn raw_words_and_boundary_fallback_match_pinned_streams() {
        for seed in [0, 42, u64::MAX] {
            for domain in [NORMAL_DOMAIN, CHI2_DOMAIN] {
                for scenario in [0, 15, 16, 1 << 32, SCENARIO_LIMIT - 1] {
                    let start = u128::from(scenario) * WORDS_PER_SCENARIO;
                    let mut pinned = ChaCha12Rng::seed_from_u64(seed);
                    pinned.set_stream(domain);
                    let mut upstream = pinned.clone();
                    let mut stream = FirstBlock::new(
                        &key_words(pinned.get_seed()),
                        domain,
                        start,
                        &mut upstream,
                    );
                    pinned.set_word_pos(start);
                    for _ in 0..15 {
                        assert_eq!(stream.next_u32(), pinned.next_u32());
                    }
                    // The first u64 crosses the exact fallback boundary.
                    for _ in 0..40 {
                        assert_eq!(stream.next_u64(), pinned.next_u64());
                    }
                    let mut expected = [0; 13];
                    let mut observed = [0; 13];
                    pinned.fill_bytes(&mut expected);
                    stream.fill_bytes(&mut observed);
                    assert_eq!(expected, observed);
                    stream.check().unwrap();
                }
            }
        }
    }

    #[test]
    fn indexed_scalar_sampler_bits_match_pinned_streams() {
        let mut portable = Indexed::new(42);
        let mut scalar = Indexed::new_scalar(42);
        for df in [2.00001, 5.0, 50.0] {
            let sampler = ChiSquared::new(df).unwrap();
            for scenario in (0..12_000).chain([(SCENARIO_LIMIT - 1) as usize, 0, 3]) {
                let mut original = [0.0_f64];
                let mut accelerated = [0.0_f64];
                portable.normals(scenario, &mut original).unwrap();
                scalar.normals(scenario, &mut accelerated).unwrap();
                assert_eq!(original[0].to_bits(), accelerated[0].to_bits());
                assert_eq!(
                    portable.chi2(scenario, &sampler).unwrap().to_bits(),
                    scalar.chi2(scenario, &sampler).unwrap().to_bits(),
                );
            }
        }
    }
}
