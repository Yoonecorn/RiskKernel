//! One ChaCha12 block for the common scalar draw on Apple Silicon.
//!
//! The seed, counter and stream use the pinned rand_chacha layout. Sampling may
//! consume beyond this block, in which case rand_chacha resumes at word 16.

use std::arch::aarch64::*;

type Row = uint32x4_t;

pub(crate) fn key_words(bytes: [u8; 32]) -> [u32; 8] {
    std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
}

#[inline]
#[target_feature(enable = "neon")]
fn quarter_rows([a, b, c, d]: [Row; 4]) -> [Row; 4] {
    // These intrinsics require the module's compile-time NEON gate.
    let a = vaddq_u32(a, b);
    let d = veorq_u32(d, a);
    let d = vsriq_n_u32::<16>(vshlq_n_u32::<16>(d), d);
    let c = vaddq_u32(c, d);
    let b = veorq_u32(b, c);
    let b = vsriq_n_u32::<20>(vshlq_n_u32::<12>(b), b);
    let a = vaddq_u32(a, b);
    let d = veorq_u32(d, a);
    let d = vsriq_n_u32::<24>(vshlq_n_u32::<8>(d), d);
    let c = vaddq_u32(c, d);
    let b = veorq_u32(b, c);
    let b = vsriq_n_u32::<25>(vshlq_n_u32::<7>(b), b);
    [a, b, c, d]
}

#[inline]
pub(crate) fn block(key: &[u32; 8], counter: u64, domain: u64) -> [u32; 16] {
    let constants: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];
    let address = [
        counter as u32,
        (counter >> 32) as u32,
        domain as u32,
        (domain >> 32) as u32,
    ];
    let mut output = [0; 16];
    // SAFETY: NEON is a compile-time prerequisite. Each load and store spans
    // exactly four initialized u32 words within the corresponding array.
    unsafe {
        let initial = [
            vld1q_u32(constants.as_ptr()),
            vld1q_u32(key.as_ptr()),
            vld1q_u32(key.as_ptr().add(4)),
            vld1q_u32(address.as_ptr()),
        ];
        let mut rows = initial;
        for _ in 0..6 {
            let [a, b, c, d] = quarter_rows(rows);
            let [a, b, c, d] = quarter_rows([
                a,
                vextq_u32::<1>(b, b),
                vextq_u32::<2>(c, c),
                vextq_u32::<3>(d, d),
            ]);
            rows = [
                a,
                vextq_u32::<3>(b, b),
                vextq_u32::<2>(c, c),
                vextq_u32::<1>(d, d),
            ];
        }
        for (i, (row, initial)) in rows.into_iter().zip(initial).enumerate() {
            vst1q_u32(output.as_mut_ptr().add(4 * i), vaddq_u32(row, initial));
        }
    }
    output
}
