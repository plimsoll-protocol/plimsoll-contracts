//! Property tests for the arithmetic the ledger itself does on the way to a
//! coverage answer: the plausibility bounds on a posted figure, the stored
//! ratio, and the age and minimum comparisons in `coverage_status`.
//! `crates/types/src/arithmetic_test.rs` covers the ratio maths on its own.

use coverage_ledger::{CoverageLedger, CoverageLedgerClient, LedgerError};
use num_bigint::BigInt;
use plimsoll_types::{
    CoverageStatus, CoveredInfo, Role, StaleInfo, Tier, MAX_PLAUSIBLE_BPS, MIN_PLAUSIBLE_BPS,
    SECONDS_PER_LEDGER,
};
use proptest::prelude::*;
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, EnvTestConfig, Ledger as _},
    Address, BytesN, Env, String,
};

const T0: u64 = 1_700_000_000;

struct Fixture {
    env: Env,
    ledger: CoverageLedgerClient<'static>,
    sac: Address,
    issuer: Address,
}

/// One listed asset with a posted supply of `supply`, timestamped `T0`.
fn with_supply(supply: i128) -> Fixture {
    // One environment per case: skip the snapshot file each would write.
    let env = Env::new_with_config(EnvTestConfig {
        capture_snapshot_at_drop: false,
    });
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);

    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let ledger_id = env.register(CoverageLedger, (admin, registry_id.clone()));
    let ledger = CoverageLedgerClient::new(&env, &ledger_id);
    let asset = env.register_stellar_asset_contract_v2(Address::generate(&env));
    let sac = asset.address();
    ledger.list_asset(&sac);

    let poster = Address::generate(&env);
    ReporterRegistryClient::new(&env, &registry_id).set_reporter(
        &poster,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );
    let hash = BytesN::from_array(&env, &[1; 32]);
    ledger.post_supply(&poster, &sac, &supply, &1_000, &hash);

    Fixture {
        issuer: asset.issuer().address(),
        env,
        ledger,
        sac,
    }
}

/// Post an issuer-signed figure; `false` when it is refused as implausible.
fn post_reserve(f: &Fixture, amount: i128, as_of: u64) -> bool {
    let res = f.ledger.try_post_reserve(
        &f.issuer,
        &f.sac,
        &amount,
        &as_of,
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://issuer.example/reserves.pdf"),
    );
    match res {
        Ok(_) => true,
        Err(err) => {
            assert_eq!(err, Ok(LedgerError::ImplausibleAmount.into()));
            false
        }
    }
}

/// Exact ratio, with the documented reading of zero supply.
fn exact_bps(reserves: i128, supply: i128) -> u32 {
    if supply == 0 {
        return u32::MAX;
    }
    let bps = BigInt::from(reserves) * 10_000 / BigInt::from(supply);
    u32::try_from(bps).unwrap_or(u32::MAX)
}

/// Non-negative amounts of every magnitude, so ratios are not all extreme.
fn amount() -> impl Strategy<Value = i128> {
    (0u32..127).prop_flat_map(|bits| 0..=(i128::MAX >> bits))
}

/// `(supply, reserves)` whose ratio is near the plausible range.
fn plausible_pair() -> impl Strategy<Value = (i128, i128)> {
    (1i128..=1_000_000_000_000_000_000, 0i128..=1_100_000)
        .prop_map(|(supply, bps)| (supply, supply * bps / 10_000))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn a_figure_is_stored_with_its_exact_ratio_or_refused(
        (supply, reserves) in prop_oneof![(amount(), amount()), plausible_pair()],
    ) {
        let f = with_supply(supply);
        let bps = exact_bps(reserves, supply);
        let plausible = supply == 0
            || reserves == 0
            || (MIN_PLAUSIBLE_BPS..=MAX_PLAUSIBLE_BPS).contains(&bps);

        prop_assert_eq!(post_reserve(&f, reserves, T0), plausible);

        let coverage = f.ledger.coverage(&f.sac, &Tier::IssuerSigned);
        prop_assert_eq!(coverage.is_some(), plausible);
        if let Some(coverage) = coverage {
            prop_assert_eq!(coverage.bps, bps);
            prop_assert_eq!(coverage.supply, supply);
            prop_assert_eq!(coverage.reserves, reserves);
        }
    }

    #[test]
    fn status_compares_age_and_minimum_exactly(
        supply in 1i128..=1_000_000_000_000,
        bps in 1u32..=20_000,
        // How far the report predates the supply, and the time since posting.
        lag in 0u64..=1_000_000,
        elapsed in 0u64..=1_000_000,
        age_slack in -2i64..=2,
        bps_slack in -2i64..=2,
    ) {
        // Scaling supply keeps `bps` exact, so the minimum can sit right on it.
        let f = with_supply(supply * 10_000);
        prop_assert!(post_reserve(&f, supply * i128::from(bps), T0 - lag));
        f.env.ledger().set_timestamp(T0 + elapsed);

        // The report is never newer than the supply, so its age decides.
        let age = lag + elapsed;
        let max_age = age.saturating_add_signed(age_slack);
        let min_bps = u32::try_from(i64::from(bps) + bps_slack).unwrap_or(0);
        let expected = if age > max_age {
            CoverageStatus::Stale(StaleInfo {
                last_bps: bps,
                age_ledgers: (age / SECONDS_PER_LEDGER) as u32,
            })
        } else if bps < min_bps {
            CoverageStatus::Uncovered
        } else {
            CoverageStatus::Covered(CoveredInfo { bps })
        };
        prop_assert_eq!(
            f.ledger.coverage_status(&f.sac, &min_bps, &max_age, &Tier::IssuerSigned),
            expected
        );
    }
}

#[test]
fn age_saturates_instead_of_overflowing() {
    let f = with_supply(10_000);
    assert!(post_reserve(&f, 10_000, 0));
    f.env.ledger().set_timestamp(u64::MAX);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &(u64::MAX - 1), &Tier::IssuerSigned),
        CoverageStatus::Stale(StaleInfo {
            last_bps: 10_000,
            age_ledgers: u32::MAX,
        })
    );
}
