#![no_main]

use libfuzzer_sys::fuzz_target;
use num_bigint::BigInt;
use plimsoll_types::coverage_bps;

const EDGE_VALUES: [i128; 13] = [
    i128::MIN,
    i128::MIN + 1,
    -1,
    0,
    1,
    9_999,
    10_000,
    10_001,
    i128::MAX / 10_000 - 1,
    i128::MAX / 10_000,
    i128::MAX / 10_000 + 1,
    i128::MAX / 2,
    i128::MAX,
];

fn input_i128(input: &[u8], start: usize) -> i128 {
    let mut bytes = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        if let Some(value) = input.get(start + index) {
            *byte = *value;
        }
    }
    i128::from_le_bytes(bytes)
}

fn biased_i128(input: &[u8], selector: usize, raw: usize) -> i128 {
    let choice = input.get(selector).copied().unwrap_or_default();
    if choice & 1 == 0 {
        input_i128(input, raw)
    } else {
        let edge = input.get(selector + 1).copied().unwrap_or_default() as usize;
        EDGE_VALUES[edge % EDGE_VALUES.len()]
    }
}

fn reference_bps(reserves: i128, supply: i128) -> u32 {
    if supply <= 0 {
        return u32::MAX;
    }

    let bps = BigInt::from(reserves) * 10_000 / BigInt::from(supply);
    if bps > BigInt::from(u32::MAX) {
        u32::MAX
    } else if bps < BigInt::from(0) {
        0
    } else {
        u32::try_from(bps).unwrap()
    }
}

fuzz_target!(|input: &[u8]| {
    let reserves = biased_i128(input, 0, 1);
    let supply = biased_i128(input, 18, 19);
    assert_eq!(
        coverage_bps(reserves, supply),
        reference_bps(reserves, supply),
        "reserves={reserves}, supply={supply}"
    );
});
