extern crate std;

use super::*;
use plimsoll_types::{CoverageStatus, ReporterEntry};
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env, String, Vec,
};

const T0: u64 = 1_700_000_000;
const UNIT: i128 = 10_000_000;

#[allow(dead_code)]
struct Fixture {
    env: Env,
    admin: Address,
    ledger_id: Address,
    ledger: CoverageLedgerClient<'static>,
    registry_id: Address,
    registry: ReporterRegistryClient<'static>,
    sac: Address,
    issuer: Address,
    poster: Address,
    auditor: Address,
    transcriber: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);
    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin.clone(), registry_id.clone()));
    let ledger = CoverageLedgerClient::new(&env, &ledger_id);
    let sac_admin = Address::generate(&env);
    let handle = env.register_stellar_asset_contract_v2(sac_admin);
    let sac = handle.address();
    let issuer = handle.issuer().address();
    ledger.list_asset(&sac);
    let poster = Address::generate(&env);
    let auditor = Address::generate(&env);
    let transcriber = Address::generate(&env);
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
    Fixture {
        env,
        admin,
        ledger_id,
        ledger,
        registry_id,
        registry,
        sac,
        issuer,
        poster,
        auditor,
        transcriber,
    }
}

fn hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

fn uri(env: &Env) -> String {
    String::from_str(env, "https://example.org/attestation-2026-09.pdf")
}

fn supply(f: &Fixture, amount: i128) {
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &amount,
        &f.env.ledger().sequence(),
        &hash(&f.env, 1),
    );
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

#[test]
fn list_supply_and_coverage_flow() {
    let f = setup();
    assert_eq!(f.ledger.asset_count(), 1);
    let record = f.ledger.get_asset(&f.sac).unwrap();
    assert_eq!(record.issuer, f.issuer);
    supply(&f, 100 * UNIT);
    assert_eq!(post(&f, &f.issuer, 100 * UNIT, T0), Tier::IssuerSigned);
    let coverage = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(coverage.bps, 10_000);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
    assert!(matches!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Covered(_)
    ));
    // Stale answer within the grace window.
    f.ledger.set_ttl_grace(&100);
    f.env.ledger().set_timestamp(T0 + 86_600);
    assert!(matches!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Stale(_)
    ));
}

#[test]
fn aliasing_and_delegate_and_retract() {
    let f = setup();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&other);
    f.ledger.alias_asset(&f.sac, &other);
    assert_eq!(f.ledger.get_alias(&f.sac), Some(other.clone()));
    f.ledger
        .set_issuer_delegate(&f.sac, &Some(f.auditor.clone()));
    assert_eq!(
        f.ledger.get_issuer_delegate(&f.sac),
        Some(f.auditor.clone())
    );
    f.ledger.retract_reserve(&f.issuer, &f.sac);
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_none());
}

#[test]
fn pause_and_dispute_paths() {
    let f = setup();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    let watcher = Address::generate(&f.env);
    f.registry
        .set_reporter(&watcher, &Role::Watcher, &String::from_str(&f.env, "watch"));
    f.ledger.dispute_report(&watcher, &f.sac, &T0);
    assert!(f.ledger.get_dispute_status(&f.sac, &T0).is_some());
    assert!(f.ledger.coverage(&f.sac, &Tier::Transcribed).is_none());
    f.ledger.resolve_dispute(&f.sac, &T0);
    assert!(f.ledger.get_dispute_status(&f.sac, &T0).is_none());
    f.ledger.pause();
    assert!(f.ledger.is_paused());
    assert_eq!(
        f.ledger
            .try_is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        Err(Ok(LedgerError::Paused.into()))
    );
    f.ledger.unpause();
    assert!(!f.ledger.is_paused());
}

#[test]
fn invalid_inputs_return_expected_errors() {
    let f = setup();
    let not_a_sac = Address::generate(&f.env);
    assert_eq!(
        f.ledger.try_list_asset(&not_a_sac),
        Err(Ok(LedgerError::NotAStellarAsset.into()))
    );
    assert_eq!(
        f.ledger.try_list_asset(&f.sac),
        Err(Ok(LedgerError::AlreadyListed.into()))
    );
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    assert_eq!(
        f.ledger
            .try_post_supply(&f.issuer, &other, &1, &1_000, &hash(&f.env, 1)),
        Err(Ok(LedgerError::NotSupplyPoster.into()))
    );
    assert_eq!(
        f.ledger
            .try_post_supply(&f.poster, &other, &1, &1_000, &hash(&f.env, 1)),
        Err(Ok(LedgerError::AssetNotListed.into()))
    );
    assert_eq!(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &-1, &1_000, &hash(&f.env, 1)),
        Err(Ok(LedgerError::InvalidAmount.into()))
    );
    assert_eq!(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &1, &2_000, &hash(&f.env, 1)),
        Err(Ok(LedgerError::FutureLedger.into()))
    );
    assert_eq!(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &1, &1, &hash(&f.env, 1)),
        Err(Ok(LedgerError::LedgerTooOld.into()))
    );
    supply(&f, 100 * UNIT);
    assert_eq!(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &1, &1_000, &hash(&f.env, 1)),
        Err(Ok(LedgerError::StaleLedger.into()))
    );
    assert_eq!(
        f.ledger.try_post_reserve(
            &f.issuer,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &String::from_str(&f.env, "x")
        ),
        Err(Ok(LedgerError::UriTooShort.into()))
    );
    assert_eq!(
        f.ledger
            .try_post_reserve(&f.issuer, &f.sac, &1, &T0, &hash(&f.env, 2), &uri(&f.env)),
        Err(Ok(LedgerError::ImplausibleAmount.into()))
    );
    assert_eq!(
        f.ledger.try_retract_reserve(&f.issuer, &f.sac),
        Err(Ok(LedgerError::NoReportToRetract.into()))
    );
    assert_eq!(
        f.ledger.try_alias_asset(&f.sac, &f.sac),
        Err(Ok(LedgerError::SelfAlias.into()))
    );
    assert_eq!(
        f.ledger.try_resolve_dispute(&f.sac, &T0),
        Err(Ok(LedgerError::DisputeNotFound.into()))
    );
    assert_eq!(
        f.ledger.try_execute_upgrade(),
        Err(Ok(LedgerError::UpgradeNotProposed.into()))
    );
    let unknown = Address::generate(&f.env);
    assert_eq!(
        f.ledger
            .try_post_reserve(&unknown, &f.sac, &UNIT, &T0, &hash(&f.env, 2), &uri(&f.env)),
        Err(Ok(LedgerError::NotReporter.into()))
    );
    assert_eq!(
        f.ledger.try_dispute_report(&unknown, &f.sac, &T0),
        Err(Ok(LedgerError::NotAWatcher.into()))
    );
    assert_eq!(
        f.ledger
            .try_is_covered_at(&f.sac, &10_000, &86_400, &Tier::Transcribed, &2_000),
        Err(Ok(LedgerError::FutureLedger.into()))
    );
    assert_eq!(
        f.ledger.try_set_min_doc_uri_len(&300),
        Err(Ok(LedgerError::InvalidUri.into()))
    );
    // Keep enum references for coverage tooling.
    let _ = [
        LedgerError::FutureTimestamp,
        LedgerError::StaleReport,
        LedgerError::TooManyReporters,
        LedgerError::UpgradeDelayNotElapsed,
        LedgerError::InsufficientStake,
        LedgerError::TooManyReportersPerAsset,
        LedgerError::AlreadyDisputed,
    ];
}

#[test]
fn batch_register_flow() {
    let f = setup();
    let entries = soroban_sdk::Vec::from_array(
        &f.env,
        [ReporterEntry {
            reporter: Address::generate(&f.env),
            role: Role::Auditor,
            name: String::from_str(&f.env, "A"),
        }],
    );
    f.registry.batch_register(&entries);
    assert_eq!(f.registry.reporter_count(), 4);
}

fn new_listed_asset(f: &Fixture) -> Address {
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&other);
    other
}

#[test]
fn batch_delist_removes_all_associated_data() {
    let f = setup();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    post(&f, &f.auditor, 95 * UNIT, T0);
    let other = new_listed_asset(&f);
    f.ledger.alias_asset(&f.sac, &other);
    f.ledger.enable_native_supply(&f.sac, &f.registry_id);
    f.ledger
        .set_issuer_delegate(&f.sac, &Some(f.auditor.clone()));
    let watcher = Address::generate(&f.env);
    f.registry
        .set_reporter(&watcher, &Role::Watcher, &String::from_str(&f.env, "watch"));
    f.ledger.dispute_report(&watcher, &f.sac, &T0);
    assert!(!f.ledger.get_coverage_history(&f.sac, &10).is_empty());
    assert!(!f.ledger.get_recent_reports(&10).is_empty());

    f.ledger
        .batch_delist(&soroban_sdk::vec![&f.env, f.sac.clone()]);

    assert!(f.ledger.get_asset(&f.sac).is_none());
    assert!(f.ledger.get_supply(&f.sac).is_none());
    assert!(f.ledger.native_supply_token(&f.sac).is_none());
    assert!(f.ledger.get_alias(&f.sac).is_none());
    assert!(f.ledger.get_issuer_delegate(&f.sac).is_none());
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_none());
    assert!(f.ledger.get_report(&f.sac, &Tier::AuditorSigned).is_none());
    assert!(f.ledger.get_reports(&f.sac).is_empty());
    assert!(f.ledger.get_dispute_status(&f.sac, &T0).is_none());
    assert!(f.ledger.get_coverage_history(&f.sac, &10).is_empty());
    assert!(f.ledger.get_recent_reports(&10).is_empty());
    assert_eq!(f.ledger.asset_count(), 1);

    f.env.as_contract(&f.ledger_id, || {
        let storage = &f.env.storage();
        assert!(!storage.persistent().has(&DataKey::Asset(f.sac.clone())));
        assert!(!storage.persistent().has(&DataKey::Supply(f.sac.clone())));
        assert!(!storage
            .persistent()
            .has(&DataKey::SupplyPostedLedger(f.sac.clone())));
        assert!(!storage
            .persistent()
            .has(&DataKey::NativeSupply(f.sac.clone())));
        assert!(!storage.persistent().has(&DataKey::Alias(f.sac.clone())));
        assert!(!storage
            .persistent()
            .has(&DataKey::IssuerDelegate(f.sac.clone())));
        assert!(!storage
            .persistent()
            .has(&DataKey::HistoryHead(f.sac.clone())));
        assert!(!storage
            .persistent()
            .has(&DataKey::HistoryCount(f.sac.clone())));
        for slot in 0..HISTORY_CAPACITY {
            assert!(!storage
                .persistent()
                .has(&DataKey::HistorySlot(f.sac.clone(), slot)));
        }
        assert!(!storage
            .persistent()
            .has(&DataKey::AssetDisputes(f.sac.clone())));
        assert!(!storage
            .persistent()
            .has(&DataKey::Dispute(f.sac.clone(), T0)));
        for tier in Tier::ALL_DESC {
            assert!(!storage
                .persistent()
                .has(&DataKey::Report(f.sac.clone(), tier)));
            assert!(!storage
                .persistent()
                .has(&DataKey::Reporters(f.sac.clone(), tier)));
            for reporter in [&f.issuer, &f.auditor] {
                assert!(!storage.persistent().has(&DataKey::ReportBy(
                    f.sac.clone(),
                    tier,
                    reporter.clone()
                )));
                assert!(!storage.persistent().has(&DataKey::ReportPostedLedger(
                    f.sac.clone(),
                    tier,
                    reporter.clone()
                )));
            }
        }
    });
}

#[test]
fn amend_report_updates_within_window_and_preserves_identity() {
    let f = setup();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::IssuerSigned)
            .unwrap()
            .posted_at,
        T0
    );

    f.env.ledger().set_timestamp(T0 + 100);
    let corrected_uri = String::from_str(&f.env, "https://example.org/corrected.pdf");
    let tier = f.ledger.amend_report(
        &f.issuer,
        &f.sac,
        &(90 * UNIT),
        &hash(&f.env, 9),
        &corrected_uri,
    );
    assert_eq!(tier, Tier::IssuerSigned);
    let report = f.ledger.get_report(&f.sac, &Tier::IssuerSigned).unwrap();
    assert_eq!(report.amount, 90 * UNIT);
    assert_eq!(report.as_of, T0);
    assert_eq!(report.posted_at, T0);
    assert_eq!(report.doc_hash, hash(&f.env, 9));
    assert_eq!(report.doc_uri, corrected_uri);
    assert_eq!(
        f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap().bps,
        9_000
    );
    assert_eq!(
        f.ledger
            .get_recent_reports(&1)
            .get(0)
            .unwrap()
            .report
            .amount,
        90 * UNIT
    );

    // The window is measured from the original posted_at and is inclusive.
    f.env
        .ledger()
        .set_timestamp(T0 + REPORT_AMENDMENT_WINDOW_SECS);
    f.ledger.amend_report(
        &f.issuer,
        &f.sac,
        &(95 * UNIT),
        &hash(&f.env, 8),
        &corrected_uri,
    );
    f.env
        .ledger()
        .set_timestamp(T0 + REPORT_AMENDMENT_WINDOW_SECS + 1);
    assert_eq!(
        f.ledger.try_amend_report(
            &f.issuer,
            &f.sac,
            &(96 * UNIT),
            &hash(&f.env, 7),
            &corrected_uri
        ),
        Err(Ok(LedgerError::AmendmentWindowExpired.into()))
    );
}

#[test]
fn amend_report_error_paths() {
    let f = setup();
    supply(&f, 100 * UNIT);
    let uri = uri(&f.env);
    assert_eq!(
        f.ledger
            .try_amend_report(&f.auditor, &f.sac, &(90 * UNIT), &hash(&f.env, 2), &uri),
        Err(Ok(LedgerError::NoReportToAmend.into()))
    );
    post(&f, &f.auditor, 95 * UNIT, T0);
    assert_eq!(
        f.ledger
            .try_amend_report(&f.auditor, &f.sac, &(-1), &hash(&f.env, 2), &uri),
        Err(Ok(LedgerError::InvalidAmount.into()))
    );
    f.env
        .ledger()
        .set_timestamp(T0 + REPORT_AMENDMENT_WINDOW_SECS + 1);
    assert_eq!(
        f.ledger
            .try_amend_report(&f.auditor, &f.sac, &(90 * UNIT), &hash(&f.env, 2), &uri),
        Err(Ok(LedgerError::AmendmentWindowExpired.into()))
    );
}

#[test]
fn batch_post_report_posts_for_multiple_assets() {
    let f = setup();
    supply(&f, 100 * UNIT);
    let second = new_listed_asset(&f);
    f.ledger.post_supply(
        &f.poster,
        &second,
        &(200 * UNIT),
        &f.env.ledger().sequence(),
        &hash(&f.env, 1),
    );
    let posts = Vec::from_array(
        &f.env,
        [
            ReportPost {
                sac: f.sac.clone(),
                amount: 90 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReportPost {
                sac: second.clone(),
                amount: 180 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let tiers = f.ledger.batch_post_report(&f.auditor, &posts);
    assert_eq!(tiers.len(), 2);
    assert_eq!(tiers.get(0).unwrap(), Tier::AuditorSigned);
    assert_eq!(tiers.get(1).unwrap(), Tier::AuditorSigned);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .amount,
        90 * UNIT
    );
    assert_eq!(
        f.ledger
            .get_report(&second, &Tier::AuditorSigned)
            .unwrap()
            .amount,
        180 * UNIT
    );
}

#[test]
fn batch_post_report_errors_revert_whole_batch() {
    let f = setup();
    supply(&f, 100 * UNIT);
    let second = new_listed_asset(&f);
    assert_eq!(
        f.ledger
            .try_batch_post_report(&f.auditor, &Vec::new(&f.env)),
        Err(Ok(LedgerError::EmptyBatch.into()))
    );
    let posts = Vec::from_array(
        &f.env,
        [
            ReportPost {
                sac: f.sac.clone(),
                amount: 90 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReportPost {
                sac: second.clone(),
                amount: -1,
                as_of: T0,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    assert_eq!(
        f.ledger.try_batch_post_report(&f.auditor, &posts),
        Err(Ok(LedgerError::InvalidAmount.into()))
    );
    assert!(f.ledger.get_report(&f.sac, &Tier::AuditorSigned).is_none());
}

#[test]
fn probationary_reporter_cannot_post_reserve_until_period_ends() {
    let f = setup();
    f.registry.set_probation_period(&3_600);
    supply(&f, 100 * UNIT);
    // Supply posters keep posting during probation; issuers are not registry reporters.
    post(&f, &f.issuer, 100 * UNIT, T0);
    assert_eq!(
        f.ledger.try_post_reserve(
            &f.auditor,
            &f.sac,
            &(90 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::ReporterOnProbation.into()))
    );
    assert_eq!(
        f.ledger.try_can_post_report(
            &f.auditor,
            &f.sac,
            &(90 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::ReporterOnProbation))
    );
    f.env.ledger().set_timestamp(T0 + 3_600);
    assert_eq!(
        post(&f, &f.auditor, 90 * UNIT, T0 + 3_600),
        Tier::AuditorSigned
    );
}
