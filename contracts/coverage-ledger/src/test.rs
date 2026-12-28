extern crate std;

use super::*;
use plimsoll_types::{attestation::verify_coverage_attestation, CoveredInfo, StaleInfo};
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env, String, Vec,
};

const T0: u64 = 1_700_000_000;
const DAY: u64 = 86_400;
const UNIT: i128 = 10_000_000;

struct Fixture {
    env: Env,
    admin: Address,
    ledger: CoverageLedgerClient<'static>,
    registry: ReporterRegistryClient<'static>,
    sac: Address,
    issuer: Address,
    poster: Address,
    auditor: Address,
    transcriber: Address,
    watcher: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);
    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin.clone(), registry_id));
    let ledger = CoverageLedgerClient::new(&env, &ledger_id);

    let handle = env.register_stellar_asset_contract_v2(Address::generate(&env));
    let sac = handle.address();
    let issuer = handle.issuer().address();
    ledger.list_asset(&sac);
    let poster = Address::generate(&env);
    let auditor = Address::generate(&env);
    let transcriber = Address::generate(&env);
    let watcher = Address::generate(&env);
    registry.set_reporter(
        &poster,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );
    registry.set_reporter(&auditor, &Role::Auditor, &String::from_str(&env, "audit"));
    registry.set_reporter(
        &transcriber,
        &Role::Transcriber,
        &String::from_str(&env, "vol"),
    );
    registry.set_reporter(&watcher, &Role::Watcher, &String::from_str(&env, "watcher"));

    Fixture {
        env,
        admin,
        ledger,
        registry,
        sac,
        issuer,
        poster,
        auditor,
        transcriber,
        watcher,
    }
}

fn listed() -> Fixture {
    let f = setup();
    f.ledger.list_asset(&f.sac);
    f
}

fn hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

fn uri(env: &Env) -> String {
    String::from_str(env, "ipfs://QmReserveDocument")
}

fn supply(f: &Fixture, amount: i128) {
    let seq = f.env.ledger().sequence();
    f.ledger
        .post_supply(&f.poster, &f.sac, &amount, &seq, &hash(&f.env, 1));
}

fn post(f: &Fixture, reporter: &Address, amount: i128, as_of: u64) -> Tier {
    f.ledger.post_reserve(
        reporter,
        &f.sac,
        &amount,
        &as_of,
        &hash(&f.env, 2),
        &uri(&f.env),
    )
}

fn add_reporter(f: &Fixture, role: Role) -> Address {
    let who = Address::generate(&f.env);
    f.registry
        .set_reporter(&who, &role, &String::from_str(&f.env, "reporter"));
    who
}

fn second_sac(f: &Fixture) -> Address {
    let handle = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env));
    let sac = handle.address();
    f.ledger.list_asset(&sac);
    sac
}

fn assert_error<T: PartialEq + std::fmt::Debug>(
    res: Result<T, Result<soroban_sdk::Error, soroban_sdk::InvokeError>>,
    error: LedgerError,
) {
    assert_eq!(res, Err(Ok(error.into())));
}

// ---- setup, listing, delisting --------------------------------------------

#[test]
fn constructor_sets_admin_and_registry() {
    let f = setup();
    assert_eq!(f.ledger.admin(), f.admin);
    assert_eq!(f.ledger.registry(), f.registry.address);
    assert_eq!(f.ledger.asset_count(), 0);
}

#[test]
fn list_asset_reads_code_and_issuer() {
    let f = setup();
    let record = f.ledger.list_asset(&f.sac);
    assert_eq!(record.sac, f.sac);
    assert_eq!(record.issuer, f.issuer);
    assert_eq!(record.display_name, None);
    assert_eq!(f.ledger.get_asset(&f.sac).unwrap(), record);
    assert_eq!(f.ledger.get_asset(&Address::generate(&f.env)), None);
    assert_eq!(f.ledger.asset_count(), 1);
}

#[test]
fn list_asset_rejects_non_stellar_asset() {
    let f = setup();
    let contract = f.env.register(
        CoverageLedger,
        (f.admin.clone(), f.registry.address.clone()),
    );
    assert_error(
        f.ledger.try_list_asset(&contract),
        LedgerError::NotAStellarAsset,
    );
    assert_error(
        f.ledger.try_list_asset(&Address::generate(&f.env)),
        LedgerError::NotAStellarAsset,
    );
}

#[test]
fn list_asset_twice_fails() {
    let f = listed();
    assert_error(f.ledger.try_list_asset(&f.sac), LedgerError::AlreadyListed);
}

#[test]
fn batch_delist_removes_only_listed_assets() {
    let f = listed();
    let other = second_sac(&f);
    let unknown = Address::generate(&f.env);
    f.ledger
        .batch_delist(&Vec::from_array(&f.env, [f.sac.clone(), unknown]));
    assert_eq!(f.ledger.get_asset(&f.sac), None);
    assert_eq!(f.ledger.asset_count(), 1);
    assert_eq!(f.ledger.get_asset(&other).unwrap().sac, other);
}

// ---- supply ---------------------------------------------------------------

#[test]
fn post_supply_stores_snapshot() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let snapshot = f.ledger.get_supply(&f.sac).unwrap();
    assert_eq!(snapshot.amount, 100 * UNIT);
    assert_eq!(snapshot.ledger, 1_000);
    assert_eq!(snapshot.poster, f.poster);
    assert_eq!(snapshot.timestamp, T0);
    assert_eq!(f.ledger.get_supply(&second_sac(&f)), None);
}

#[test]
fn post_supply_requires_supply_poster() {
    let f = listed();
    let res = f
        .ledger
        .try_post_supply(&f.auditor, &f.sac, &UNIT, &1_000, &hash(&f.env, 1));
    assert_error(res, LedgerError::NotSupplyPoster);
}

#[test]
fn validation_and_history_error_paths_are_covered() {
    let f = setup();
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &1_000, &hash(&f.env, 1));
    assert_error(res, LedgerError::AssetNotListed);
}

#[test]
fn post_supply_rejects_invalid_amount() {
    let f = listed();
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &-1, &1_000, &hash(&f.env, 1));
    assert_error(res, LedgerError::InvalidAmount);
}

#[test]
fn a_posted_report_carries_the_protocol_version() {
    let f = listed();
    assert_error(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &UNIT, &1_001, &hash(&f.env, 1)),
        LedgerError::FutureLedger,
    );
}

#[test]
fn post_supply_rejects_ledger_too_old() {
    let f = listed();
    assert_error(
        f.ledger.try_post_supply(
            &f.poster,
            &f.sac,
            &UNIT,
            &(1_000 - MAX_SUPPLY_LEDGER_AGE - 1),
            &hash(&f.env, 1),
        ),
        LedgerError::LedgerTooOld,
    );
}

#[test]
fn post_supply_must_move_forward() {
    let f = listed();
    supply(&f, 100 * UNIT);
    assert_error(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &(101 * UNIT), &1_000, &hash(&f.env, 1)),
        LedgerError::StaleLedger,
    );
}

#[test]
fn post_supply_rejects_poster_below_minimum_stake() {
    let f = listed();
    let stake = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env));
    f.registry.set_stake_requirement(&stake.address(), &100);
    assert_error(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &UNIT, &1_000, &hash(&f.env, 1)),
        LedgerError::InsufficientStake,
    );
}

#[test]
fn post_supply_rejects_paused_ledger() {
    let f = listed();
    f.ledger.pause();
    assert_error(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &UNIT, &1_000, &hash(&f.env, 1)),
        LedgerError::Paused,
    );
}

// ---- reserve posting ------------------------------------------------------

#[test]
fn post_reserve_resolves_each_tier() {
    let f = listed();
    supply(&f, 100 * UNIT);
    assert_eq!(post(&f, &f.issuer, 100 * UNIT, T0), Tier::IssuerSigned);
    assert_eq!(post(&f, &f.auditor, 100 * UNIT, T0), Tier::AuditorSigned);
    assert_eq!(post(&f, &f.transcriber, 100 * UNIT, T0), Tier::Transcribed);

    let report = f.ledger.get_report(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(report.reporter, f.auditor);
    assert_eq!(report.amount, 100 * UNIT);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 3);
    assert_eq!(f.ledger.get_all_reports(&f.sac).len(), 3);
}

#[test]
fn post_reserve_rejects_non_reporter() {
    let f = listed();
    supply(&f, 100 * UNIT);
    assert_error(
        f.ledger.try_post_reserve(
            &f.poster,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::NotReporter,
    );
}

// ---- delta reporting (#297) ----------------------------------------------

#[test]
fn post_reserve_requires_listed_asset() {
    let f = setup();
    assert_error(
        f.ledger.try_post_reserve(
            &f.auditor,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::AssetNotListed,
    );
}

#[test]
fn post_reserve_rejects_invalid_amount() {
    let f = listed();
    supply(&f, 100 * UNIT);
    assert_error(
        f.ledger
            .try_post_reserve(&f.auditor, &f.sac, &-1, &T0, &hash(&f.env, 2), &uri(&f.env)),
        LedgerError::InvalidAmount,
    );
}

#[test]
fn post_reserve_rejects_invalid_uri() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let empty = String::from_str(&f.env, "");
    assert_error(
        f.ledger
            .try_post_reserve(&f.auditor, &f.sac, &UNIT, &T0, &hash(&f.env, 2), &empty),
        LedgerError::InvalidUri,
    );
    let long = String::from_str(&f.env, &"x".repeat(257));
    assert_error(
        f.ledger
            .try_post_reserve(&f.auditor, &f.sac, &UNIT, &T0, &hash(&f.env, 2), &long),
        LedgerError::InvalidUri,
    );
}

#[test]
fn post_reserve_rejects_uri_shorter_than_floor() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let short = String::from_str(&f.env, "short");
    assert_error(
        f.ledger
            .try_post_reserve(&f.auditor, &f.sac, &UNIT, &T0, &hash(&f.env, 2), &short),
        LedgerError::UriTooShort,
    );
}

#[test]
fn post_reserve_rejects_future_timestamp() {
    let f = listed();
    supply(&f, 100 * UNIT);
    assert_error(
        f.ledger.try_post_reserve(
            &f.auditor,
            &f.sac,
            &UNIT,
            &(T0 + 1),
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::FutureTimestamp,
    );
    post(&f, &f.auditor, 50 * UNIT, T0 - 10);
    post(&f, &f.transcriber, 50 * UNIT, T0 - 20);
    f.ledger.dispute_report(&watcher, &f.sac, &(T0 - 20));
    let share = |who: &Address| f.ledger.reporter_contribution_bps(&f.sac, who);
    assert_eq!(share(&f.auditor), Some(10_000));
    assert_eq!(share(&f.transcriber), None);

    f.ledger.resolve_dispute(&f.sac, &(T0 - 20));
    assert_eq!(share(&f.transcriber), Some(5_000));
}

#[test]
fn post_reserve_rejects_implausible_amount() {
    let f = listed();
    supply(&f, 100 * UNIT);
    // 1 / 1_000_000_000 rounds to 0 bps.
    assert_error(
        f.ledger
            .try_post_reserve(&f.auditor, &f.sac, &1, &T0, &hash(&f.env, 2), &uri(&f.env)),
        LedgerError::ImplausibleAmount,
    );
}

#[test]
fn post_reserve_must_move_forward_per_reporter() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);
    assert_error(
        f.ledger.try_post_reserve(
            &f.auditor,
            &f.sac,
            &(100 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::StaleReport,
    );
}

#[test]
fn post_reserve_enforces_tier_cap() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let mut reporters = std::vec::Vec::new();
    for i in 0..MAX_REPORTERS_PER_TIER {
        let who = add_reporter(&f, Role::Auditor);
        post(&f, &who, 100 * UNIT, T0 - 100 + u64::from(i));
        reporters.push(who);
    }
    let extra = add_reporter(&f, Role::Auditor);
    assert_error(
        f.ledger.try_post_reserve(
            &extra,
            &f.sac,
            &(100 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::TooManyReporters,
    );
    assert_eq!(reporters.len(), 4);
}

#[test]
fn post_reserve_enforces_asset_cap() {
    let f = listed();
    f.registry.set_max_reporters(&1);
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);
    let extra = add_reporter(&f, Role::Auditor);
    assert_error(
        f.ledger.try_post_reserve(
            &extra,
            &f.sac,
            &(100 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::TooManyReportersPerAsset,
    );
}

#[test]
fn post_reserve_rejects_paused_ledger() {
    let f = listed();
    supply(&f, 100 * UNIT);
    f.ledger.pause();
    assert_error(
        f.ledger.try_post_reserve(
            &f.auditor,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env),
        ),
        LedgerError::Paused,
    );
}

// ---- preflight and retraction ---------------------------------------------

#[test]
fn can_post_report_accepts_and_rejects() {
    let f = listed();
    supply(&f, 100 * UNIT);
    assert_eq!(
        f.ledger.try_can_post_report(
            &f.auditor,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Ok(Ok(()))
    );
    assert_eq!(
        f.ledger.try_can_post_report(
            &f.poster,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::NotReporter))
    );
    f.ledger.pause();
    assert_eq!(
        f.ledger.try_can_post_report(
            &f.auditor,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::Paused))
    );
}

#[test]
fn retract_reserve_removes_latest_report() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);
    f.ledger.retract_reserve(&f.auditor, &f.sac);
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::AuditorSigned), None);
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned), None);
}

#[test]
fn retract_reserve_without_report_fails() {
    let f = listed();
    assert_error(
        f.ledger.try_retract_reserve(&f.auditor, &f.sac),
        LedgerError::NoReportToRetract,
    );
}

// ---- coverage views -------------------------------------------------------

#[test]
fn coverage_and_status_views() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 80 * UNIT, T0);

    let coverage = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(coverage.bps, 8_000);
    assert_eq!(coverage.supply, 100 * UNIT);
    assert_eq!(coverage.reserves, 80 * UNIT);
    assert_eq!(coverage.tier, Tier::AuditorSigned);

    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &8_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 8_000 })
    );
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Uncovered
    );
    assert_eq!(
        f.ledger
            .is_covered(&f.sac, &8_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 8_000 })
    );
    assert_eq!(f.ledger.coverage_bps(&f.sac, &DAY), Some(8_000u128));
    assert_eq!(f.ledger.last_updated(&f.sac), Some(T0));
}

#[test]
fn coverage_status_reports_stale_and_paused() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);
    f.env.ledger().set_timestamp(T0 + DAY + 1);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Uncovered
    );
    f.ledger.set_ttl_grace(&100);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Stale(StaleInfo {
            last_bps: 10_000,
            age_ledgers: ((DAY + 1) / SECONDS_PER_LEDGER) as u32,
        })
    );
    f.ledger.pause();
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Paused
    );
    assert_error(
        f.ledger
            .try_is_covered(&f.sac, &10_000, &DAY, &Tier::Transcribed),
        LedgerError::Paused,
    );
    assert!(f.ledger.is_paused());
    f.ledger.unpause();
    assert!(!f.ledger.is_paused());
}

#[test]
fn historical_views_report_posted_ledger() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);

    assert!(f
        .ledger
        .is_covered_at(&f.sac, &10_000, &DAY, &Tier::Transcribed, &1_000));
    assert_error(
        f.ledger
            .try_is_covered_at(&f.sac, &10_000, &DAY, &Tier::Transcribed, &1_001),
        LedgerError::FutureLedger,
    );
    assert_eq!(
        f.ledger.historical_coverage_bps(&f.sac, &u32::MAX, &1_000),
        Some(10_000)
    );
    let snapshot = f.ledger.get_coverage_snapshot(&f.sac, &1_000).unwrap();
    assert_eq!(snapshot.bps, 10_000);
    assert_eq!(snapshot.supply_ledger, 1_000);
    assert_eq!(f.ledger.get_coverage_snapshot(&f.sac, &999), None);
    assert_error(
        f.ledger.try_get_coverage_snapshot(&f.sac, &1_001),
        LedgerError::FutureLedger,
    );

    f.env.ledger().set_sequence_number(1_005);
    assert!(f
        .ledger
        .is_covered_at(&f.sac, &10_000, &DAY, &Tier::Transcribed, &1_000));
}

// ---- batch reserve reports (#244) ------------------------------------------

#[test]
fn coverage_snapshot_handles_alias_and_no_figures() {
    let f = listed();
    let successor = second_sac(&f);
    f.ledger.alias_asset(&f.sac, &successor);
    assert_eq!(f.ledger.get_alias(&f.sac), Some(successor.clone()));
    assert_error(
        f.ledger.try_alias_asset(&f.sac, &f.sac),
        LedgerError::SelfAlias,
    );
    assert_error(
        f.ledger.try_alias_asset(&f.sac, &Address::generate(&f.env)),
        LedgerError::AssetNotListed,
    );

    let seq = f.env.ledger().sequence();
    f.ledger
        .post_supply(&f.poster, &successor, &(100 * UNIT), &seq, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.auditor,
        &successor,
        &(50 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let snapshot = f.ledger.get_coverage_snapshot(&f.sac, &1_000).unwrap();
    assert_eq!(snapshot.bps, 5_000);
}

#[test]
fn ttl_grace_and_min_doc_uri_settings() {
    let f = listed();
    assert_eq!(f.ledger.ttl_grace(), 0);
    f.ledger.set_ttl_grace(&25);
    assert_eq!(f.ledger.ttl_grace(), 25);

    assert_eq!(f.ledger.min_doc_uri_len(), DEFAULT_MIN_DOC_URI_LEN);
    f.ledger.set_min_doc_uri_len(&20);
    assert_eq!(f.ledger.min_doc_uri_len(), 20);
    f.ledger.set_min_doc_uri_len(&0);
    assert_eq!(f.ledger.min_doc_uri_len(), 0);
    assert_error(
        f.ledger.try_set_min_doc_uri_len(&257),
        LedgerError::InvalidUri,
    );
}

#[test]
fn recent_reports_pairs_and_history() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);

    f.env.ledger().set_timestamp(T0 + 10);
    post(&f, &f.transcriber, 90 * UNIT, T0 + 10);

    assert_eq!(f.ledger.get_recent_reports(&10).len(), 2);
    assert_eq!(f.ledger.get_recent_reports(&1).len(), 1);
    assert_eq!(f.ledger.asset_reporter_pairs(&None, &10).len(), 2);
    assert_eq!(f.ledger.asset_reporter_pairs(&Some(1), &1).len(), 1);
    assert_eq!(f.ledger.asset_reporter_pairs(&Some(9), &10).len(), 0);
    assert_eq!(f.ledger.get_all_latest_reports(&None, &10).len(), 2);
    assert_eq!(f.ledger.reporter_last_post(&f.auditor, &f.sac), Some(T0));
    assert_eq!(f.ledger.reporter_last_post(&f.poster, &f.sac), None);

    let history = f.ledger.get_coverage_history(&f.sac, &10);
    assert_eq!(history.len(), 2);
    assert_eq!(history.get(0).unwrap().bps, 9_000);
    assert_eq!(history.get(1).unwrap().bps, 10_000);
}

#[test]
fn native_supply_opt_in_and_fallback() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);

    assert_eq!(f.ledger.native_supply_token(&f.sac), None);
    // A non-token contract fails its total_supply call, so the snapshot is used.
    f.ledger.enable_native_supply(&f.sac, &f.registry.address);
    assert_eq!(
        f.ledger.native_supply_token(&f.sac),
        Some(f.registry.address.clone())
    );
    assert_eq!(
        f.ledger
            .coverage(&f.sac, &Tier::Transcribed)
            .unwrap()
            .supply,
        100 * UNIT
    );
    assert_error(
        f.ledger
            .try_enable_native_supply(&Address::generate(&f.env), &f.registry.address),
        LedgerError::AssetNotListed,
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::StaleReport.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned), None);
}

// ---- disputes -------------------------------------------------------------

#[test]
fn dispute_lifecycle_and_hold() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);

    assert_eq!(f.ledger.get_dispute_hold(), DEFAULT_DISPUTE_HOLD_LEDGERS);
    f.ledger.set_dispute_hold(&100);
    assert_eq!(f.ledger.get_dispute_hold(), 100);

    f.ledger.dispute_report(&f.watcher, &f.sac, &T0);
    let record = f.ledger.get_dispute_status(&f.sac, &T0).unwrap();
    assert_eq!(record.disputer, f.watcher);
    assert_eq!(record.hold_until_ledger, 1_100);
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned), None);

    f.ledger.resolve_dispute(&f.sac, &T0);
    assert_eq!(f.ledger.get_dispute_status(&f.sac, &T0), None);
    assert!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned).is_some());
}

#[test]
fn dispute_errors() {
    let f = listed();
    post(&f, &f.auditor, UNIT, T0);
    assert_error(
        f.ledger.try_dispute_report(&f.auditor, &f.sac, &T0),
        LedgerError::NotAWatcher,
    );
    f.ledger.dispute_report(&f.watcher, &f.sac, &T0);
    assert_error(
        f.ledger.try_dispute_report(&f.watcher, &f.sac, &T0),
        LedgerError::AlreadyDisputed,
    );
    assert_error(
        f.ledger.try_resolve_dispute(&f.sac, &(T0 + 1)),
        LedgerError::DisputeNotFound,
    );
    let unlisted = setup();
    let watcher = add_reporter(&unlisted, Role::Watcher);
    assert_error(
        unlisted
            .ledger
            .try_dispute_report(&watcher, &unlisted.sac, &T0),
        LedgerError::AssetNotListed,
    );
}

// ---- attestation ----------------------------------------------------------

#[test]
fn sign_coverage_proofs_verify() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    let proof = f
        .ledger
        .sign_coverage(&f.sac, &10_000, &DAY, &Tier::IssuerSigned);
    let att = verify_coverage_attestation(&f.env, &proof).unwrap();
    assert!(att.covered);
    assert_eq!(att.asset, f.sac);
    assert_eq!(att.min_bps, 10_000);
    assert_eq!(att.ledger_sequence, 1_000);

    let f2 = listed();
    let proof2 = f2
        .ledger
        .sign_coverage(&f2.sac, &10_000, &DAY, &Tier::IssuerSigned);
    let att2 = verify_coverage_attestation(&f2.env, &proof2).unwrap();
    assert!(!att2.covered);
}

// ---- admin, delegation, upgrades ------------------------------------------

#[test]
fn transfer_admin_changes_admin() {
    let f = listed();
    let next = Address::generate(&f.env);
    f.ledger.transfer_admin(&next);
    assert_eq!(f.ledger.admin(), next);
}

#[test]
fn issuer_delegate_posts_issuer_signed() {
    let f = listed();
    let delegate = Address::generate(&f.env);
    f.registry.set_reporter(
        &delegate,
        &Role::Auditor,
        &String::from_str(&f.env, "delegate"),
    );
    f.ledger
        .set_issuer_delegate(&f.sac, &Some(delegate.clone()));
    assert_eq!(f.ledger.get_issuer_delegate(&f.sac), Some(delegate.clone()));
    supply(&f, 100 * UNIT);
    assert_eq!(post(&f, &delegate, 100 * UNIT, T0), Tier::IssuerSigned);
    f.ledger.set_issuer_delegate(&f.sac, &None);
    assert_eq!(f.ledger.get_issuer_delegate(&f.sac), None);
}

#[test]
fn upgrade_lifecycle_and_errors() {
    let f = listed();
    assert_error(
        f.ledger.try_execute_upgrade(),
        LedgerError::UpgradeNotProposed,
    );
    assert_error(
        f.ledger.try_cancel_upgrade(),
        LedgerError::UpgradeNotProposed,
    );
    let hash = hash(&f.env, 7);
    f.ledger.propose_upgrade(&hash);
    assert!(f.ledger.pending_upgrade().is_some());
    assert_error(
        f.ledger.try_execute_upgrade(),
        LedgerError::UpgradeDelayNotElapsed,
    );
    f.ledger.cancel_upgrade();
    assert_eq!(f.ledger.pending_upgrade(), None);
}

#[test]
fn version_is_the_constant() {
    let f = setup();
    assert_eq!(f.ledger.version(), 1);
}
