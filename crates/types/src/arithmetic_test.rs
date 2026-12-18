//! Property tests for every arithmetic path behind [`coverage_bps`], including
//! the two private helpers. Each is compared with exact big-integer maths.
//!
//! Uniform `i128` inputs almost always land on the saturated or zero results,
//! so the strategies here aim at the branches: realistic amounts, the direct
//! product, the overflow fallback, and the seam between them.

use super::*;
use num_bigint::BigInt;
use proptest::prelude::*;

/// Largest remainder whose product with the denominator still fits in `i128`.
const LAST_DIRECT: i128 = i128::MAX / BPS_DENOMINATOR;
/// Largest whole multiple of supply that does not saturate on its own.
const LAST_WHOLE: i128 = u32::MAX as i128 / BPS_DENOMINATOR;

fn big(value: i128) -> BigInt {
    BigInt::from(value)
}

/// Exact `floor(reserves * 10_000 / supply)` for positive inputs.
fn exact_bps(reserves: i128, supply: i128) -> BigInt {
    big(reserves) * big(BPS_DENOMINATOR) / big(supply)
}

/// `(remainder, supply)` with `0 <= remainder < supply`, supply in `range`.
fn fraction(range: core::ops::RangeInclusive<i128>) -> impl Strategy<Value = (i128, i128)> {
    range.prop_flat_map(|supply| (0..supply, Just(supply)))
}

proptest! {
    #[test]
    fn mul_div_ceil_matches_exact_ceiling(a in 0..=BPS_DENOMINATOR, b in 0..=i128::MAX) {
        // `a` is a basis-point candidate, the only thing callers pass.
        let exact = (big(a) * big(b) + big(BPS_DENOMINATOR - 1)) / big(BPS_DENOMINATOR);
        prop_assert_eq!(mul_div_ceil_bps(a, b).map(big), Some(exact));
    }

    #[test]
    fn mul_div_ceil_is_none_exactly_when_it_overflows(
        a in BPS_DENOMINATOR..=1_000_000_000,
        b in 0..=i128::MAX,
    ) {
        let exact = (big(a) * big(b) + big(BPS_DENOMINATOR - 1)) / big(BPS_DENOMINATOR);
        let expected = (exact <= big(i128::MAX)).then_some(exact);
        prop_assert_eq!(mul_div_ceil_bps(a, b).map(big), expected);
    }

    #[test]
    fn fraction_by_direct_product_is_exact((r, s) in fraction(1..=LAST_DIRECT)) {
        prop_assert!(r.checked_mul(BPS_DENOMINATOR).is_some());
        prop_assert_eq!(BigInt::from(fractional_bps(r, s)), exact_bps(r, s));
    }

    #[test]
    fn fraction_by_binary_search_is_exact(
        (r, s) in ((LAST_DIRECT + 2)..=i128::MAX)
            .prop_flat_map(|s| ((LAST_DIRECT + 1)..s, Just(s))),
    ) {
        prop_assert!(r.checked_mul(BPS_DENOMINATOR).is_none());
        prop_assert_eq!(BigInt::from(fractional_bps(r, s)), exact_bps(r, s));
    }

    #[test]
    fn fraction_is_exact_across_the_overflow_seam(
        offset in -1_000i128..=1_000,
        s in (LAST_DIRECT + 1_001)..=i128::MAX,
    ) {
        let r = LAST_DIRECT + offset;
        prop_assert_eq!(BigInt::from(fractional_bps(r, s)), exact_bps(r, s));
    }

    #[test]
    fn fraction_steps_exactly_at_each_basis_point(
        bps in 3u32..10_000,
        s in (i128::MAX / 2)..=i128::MAX,
    ) {
        // The smallest remainder worth `bps`. Random remainders never land on
        // it, and it is where the binary search's comparison matters.
        let r = mul_div_ceil_bps(i128::from(bps), s).unwrap();
        prop_assert!((r - 1).checked_mul(BPS_DENOMINATOR).is_none());
        prop_assert_eq!(fractional_bps(r, s), bps);
        prop_assert_eq!(fractional_bps(r - 1, s), bps - 1);
    }

    #[test]
    fn bps_is_exact_for_realistic_amounts(
        reserves in 1i128..=1_000_000_000_000_000_000_000,
        supply in 1i128..=1_000_000_000_000_000_000_000,
    ) {
        let exact = exact_bps(reserves, supply).min(BigInt::from(u32::MAX));
        prop_assert_eq!(BigInt::from(coverage_bps(reserves, supply)), exact);
    }

    #[test]
    fn bps_is_exact_around_saturation(
        whole in (LAST_WHOLE - 2)..=(LAST_WHOLE + 2),
        (r, s) in fraction(1..=1_000_000_000_000_000_000),
    ) {
        let reserves = whole * s + r;
        let exact = exact_bps(reserves, s).min(BigInt::from(u32::MAX));
        prop_assert_eq!(BigInt::from(coverage_bps(reserves, s)), exact);
    }

    #[test]
    fn bps_depends_only_on_the_ratio(
        reserves in 0i128..=1_000_000_000_000_000_000,
        supply in 1i128..=1_000_000_000_000_000_000,
        scale in 1i128..=1_000_000_000_000_000_000,
    ) {
        // The same asset quoted with more decimals reads the same.
        prop_assert_eq!(
            coverage_bps(reserves * scale, supply * scale),
            coverage_bps(reserves, supply)
        );
    }

    #[test]
    fn bps_reaches_a_minimum_exactly_when_reserves_do(
        reserves in 1i128..=i128::MAX,
        supply in 1i128..=i128::MAX,
        min_bps in 1..=MAX_PLAUSIBLE_BPS,
    ) {
        // Rounding down must never let an under-backed asset pass a minimum.
        let backed = big(reserves) * big(BPS_DENOMINATOR) >= BigInt::from(min_bps) * big(supply);
        prop_assert_eq!(coverage_bps(reserves, supply) >= min_bps, backed);
    }
}
