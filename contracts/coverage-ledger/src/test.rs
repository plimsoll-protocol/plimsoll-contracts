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

// ---- protocol version on stored reports ----------------------------------

#[test]
fn a_posted_report_carries_the_protocol_version() {
    let f = listed();
    post(&f, &f.auditor, 100 * UNIT, T0 - 10);
    let report = f.ledger.get_report(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(report.protocol_version, PROTOCOL_VERSION);
}

/// Store `report` in the encoding used before `protocol_version` existed.
fn write_unversioned(f: &Fixture, key: &DataKey, report: &ReserveReport) {
    f.env.as_contract(&f.ledger.address, || {
        let encoded: Val = report.into_val(&f.env);
        let mut fields = Map::<Symbol, Val>::try_from_val(&f.env, &encoded).unwrap();
        fields.remove(Symbol::new(&f.env, "protocol_version"));
        f.env.storage().persistent().set(key, &fields);
    });
}

#[test]
fn an_unversioned_report_reads_as_version_zero() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let mut old = legacy_report(&f, &f.auditor, Tier::AuditorSigned, 100 * UNIT, T0 - 50);
    old.protocol_version = 0;
    let key = DataKey::Report(f.sac.clone(), Tier::AuditorSigned);
    write_unversioned(&f, &key, &old);

    assert_eq!(
        f.ledger.get_report(&f.sac, &Tier::AuditorSigned),
        Some(old.clone())
    );
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &3_600, &Tier::AuditorSigned));

    // The next post at the tier migrates the old entry, and stamps its own.
    let second = Address::generate(&f.env);
    f.registry
        .set_reporter(&second, &Role::Auditor, &String::from_str(&f.env, "Second"));
    post(&f, &second, 100 * UNIT, T0 - 10);
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 2);
    assert_eq!(reports.get(0), Some(old));
    assert_eq!(reports.get(1).unwrap().protocol_version, PROTOCOL_VERSION);

    // A reporter can replace their own unversioned entry.
    post(&f, &f.auditor, 100 * UNIT, T0 - 5);
    let replaced = f.ledger.get_reports(&f.sac).get(0).unwrap();
    assert_eq!(replaced.protocol_version, PROTOCOL_VERSION);
}

// ---- reporter contribution -----------------------------------------------

#[test]
fn contribution_is_each_reporters_share_of_counting_reserves() {
    let f = listed();
    post(&f, &f.auditor, 75 * UNIT, T0 - 10);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(10_000)
    );
    post(&f, &f.transcriber, 25 * UNIT, T0 - 20);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(7_500)
    );
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.transcriber),
        Some(2_500)
    );
}

#[test]
fn contribution_rounds_down() {
    let f = listed();
    post(&f, &f.auditor, 1, T0 - 10);
    post(&f, &f.transcriber, 2, T0 - 10);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(3_333)
    );
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.transcriber),
        Some(6_666)
    );
}

// ---- delta reporting (#297) ----------------------------------------------

#[test]
fn delta_updates_the_reporters_figure() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &1_000, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(900 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.env.ledger().set_timestamp(T0 + 120);
    let tier = f.ledger.post_reserve_delta(
        &f.issuer,
        &f.sac,
        &(50 * UNIT),
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(tier, Tier::IssuerSigned);
    let report = f.ledger.get_report(&f.sac, &Tier::IssuerSigned).unwrap();
    assert_eq!(report.amount, 950 * UNIT);
    assert_eq!(report.as_of, T0 + 60);
    assert_eq!(report.doc_hash, hash(&f.env, 3));

    // A negative delta restates downwards the same way.
    f.ledger.post_reserve_delta(
        &f.issuer,
        &f.sac,
        &(-950 * UNIT),
        &(T0 + 120),
        &hash(&f.env, 4),
        &uri(&f.env),
    );
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::IssuerSigned)
            .unwrap()
            .amount,
        0
    );
}

#[test]
fn contribution_is_none_when_no_share_is_defined() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    let share = |who: &Address| f.ledger.reporter_contribution_bps(&f.sac, who);
    assert_eq!(share(&f.auditor), None);
    // A zero figure is a real statement, but a share of zero is not.
    post(&f, &f.auditor, 0, T0 - 10);
    assert_eq!(share(&f.auditor), None);
    post(&f, &f.transcriber, i128::MAX, T0 - 10);
    assert_eq!(share(&f.auditor), Some(0));
    assert_eq!(share(&f.transcriber), Some(10_000));
    assert_eq!(share(&stranger), None);
    // The total no longer fits in `i128`.
    post(&f, &f.auditor, 1, T0 - 5);
    assert_eq!(share(&f.transcriber), None);
}

#[test]
fn contribution_ignores_revoked_reporters() {
    let f = listed();
    post(&f, &f.auditor, 50 * UNIT, T0 - 10);
    post(&f, &f.transcriber, 50 * UNIT, T0 - 10);
    f.registry.revoke(&f.transcriber);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(10_000)
    );
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.transcriber),
        None
    );
}

#[test]
fn contribution_counts_an_issuer_who_is_also_an_auditor_once() {
    let f = listed();
    // The issuer always posts at `IssuerSigned`, so write the second, older
    // entry directly, as a legacy report at the auditor tier.
    f.registry.set_reporter(
        &f.issuer,
        &Role::Auditor,
        &String::from_str(&f.env, "Issuer"),
    );
    let older = legacy_report(&f, &f.issuer, Tier::AuditorSigned, 900 * UNIT, T0 - 50);
    write_legacy(&f, &older);
    post(&f, &f.issuer, 50 * UNIT, T0 - 10);
    post(&f, &f.transcriber, 50 * UNIT, T0 - 10);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.issuer),
        Some(5_000)
    );
}

#[test]
fn contribution_follows_an_alias() {
    let f = listed();
    post(&f, &f.auditor, 50 * UNIT, T0 - 10);
    let old = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&old, &None);
    f.ledger.alias_asset(&old, &f.sac);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&old, &f.auditor),
        Some(10_000)
    );
}

#[test]
fn contribution_ignores_disputed_figures() {
    let f = listed();
    let watcher = Address::generate(&f.env);
    f.registry.set_reporter(
        &watcher,
        &Role::Watcher,
        &String::from_str(&f.env, "watcher"),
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
fn report_page_returns_only_real_continuations() {
    let f = listed();
    one_report_per_tier(&f);
    let (first, cursor) = f.ledger.report_page(&None, &2);
    assert_eq!(first.len(), 2);
    assert_eq!(cursor, Some((0, 2)));
    let (last, end) = f.ledger.report_page(&cursor, &2);
    assert_eq!(last.len(), 1);
    assert_eq!(end, None);
    assert!(!first.contains(last.get(0).unwrap()));
    assert_eq!(f.ledger.report_page(&None, &0).1, None);
    let past_end = f.ledger.report_page(&Some((u32::MAX, 0)), &1);
    assert!(past_end.0.is_empty());
    assert_eq!(past_end.1, None);
}

// ---- all-zero hash rejection (#23) ----------------------------------------

#[test]
fn post_supply_rejects_all_zero_breakdown_hash() {
    let f = listed();
    let zero_hash = BytesN::from_array(&f.env, &[0u8; 32]);
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &(100 * UNIT), &1_000, &zero_hash);
    assert_eq!(res, Err(Ok(LedgerError::InvalidHash.into())));
    assert_eq!(f.ledger.get_supply(&f.sac), None);
}

#[test]
fn post_reserve_rejects_all_zero_doc_hash() {
    let f = listed();
    let zero_hash = BytesN::from_array(&f.env, &[0u8; 32]);
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &zero_hash,
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::InvalidHash.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::AuditorSigned), None);
}

#[test]
fn non_zero_hashes_with_single_set_byte_are_accepted() {
    let f = listed();
    let mut bytes = [0u8; 32];
    bytes[31] = 1;
    let non_zero = BytesN::from_array(&f.env, &bytes);

    f.ledger
        .post_supply(&f.poster, &f.sac, &(100 * UNIT), &1_000, &non_zero);
    assert_eq!(
        f.ledger.get_supply(&f.sac).unwrap().breakdown_hash,
        non_zero
    );

    let tier = f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &non_zero,
        &uri(&f.env),
    );
    assert_eq!(tier, Tier::AuditorSigned);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .doc_hash,
        non_zero
    );
}

#[test]
fn delta_without_a_previous_report_fails() {
    let f = listed();
    let res = f.ledger.try_post_reserve_delta(
        &f.issuer,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NoPreviousReport.into())));
}

#[test]
fn delta_zero_and_below_zero_fail() {
    let f = listed();
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(10 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let zero = f.ledger.try_post_reserve_delta(
        &f.auditor,
        &f.sac,
        &0,
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(zero, Err(Ok(LedgerError::InvalidAmount.into())));
    let below = f.ledger.try_post_reserve_delta(
        &f.auditor,
        &f.sac,
        &(-11 * UNIT),
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(below, Err(Ok(LedgerError::InvalidAmount.into())));
    // The stored figure is untouched.
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .amount,
        10 * UNIT
    );
}

#[test]
fn delta_is_per_reporter_and_keeps_tier_rules() {
    let f = listed();
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(10 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    // Another reporter has no figure of their own to adjust.
    let res = f.ledger.try_post_reserve_delta(
        &f.transcriber,
        &f.sac,
        &UNIT,
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NoPreviousReport.into())));
    // A non-reporter is refused before any figure is touched.
    let stranger = Address::generate(&f.env);
    let res = f.ledger.try_post_reserve_delta(
        &stranger,
        &f.sac,
        &UNIT,
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn delta_still_needs_a_fresh_as_of_and_document() {
    let f = listed();
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(10 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.env.ledger().set_timestamp(T0 + 120);
    let stale = f.ledger.try_post_reserve_delta(
        &f.issuer,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(stale, Err(Ok(LedgerError::StaleReport.into())));
    let short_uri = f.ledger.try_post_reserve_delta(
        &f.issuer,
        &f.sac,
        &UNIT,
        &(T0 + 60),
        &hash(&f.env, 3),
        &String::from_str(&f.env, "x"),
    );
    assert_eq!(short_uri, Err(Ok(LedgerError::UriTooShort.into())));
}

// ---- aggregation strategies (#299) ---------------------------------------

fn strategy_fixture() -> Fixture {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second_auditor = add_reporter(&f, Role::Auditor);
    post(&f, &f.issuer, 60 * UNIT, T0);
    post(&f, &f.transcriber, 80 * UNIT, T0);
    post(&f, &f.auditor, 100 * UNIT, T0);
    post(&f, &second_auditor, 200 * UNIT, T0);
    f
}

#[test]
fn aggregation_strategy_defaults_to_freshest() {
    let f = strategy_fixture();
    assert_eq!(
        f.ledger.aggregation_strategy(&f.sac),
        AggregationStrategy::Freshest
    );
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 10_000);
    assert_eq!(c.reserves, 100 * UNIT);
}

#[test]
fn aggregation_median_mean_min_change_coverage() {
    let f = strategy_fixture();
    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Median);
    assert_eq!(
        f.ledger.aggregation_strategy(&f.sac),
        AggregationStrategy::Median
    );
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 9_000);
    assert_eq!(c.reserves, 90 * UNIT);
    assert_eq!(c.tier, Tier::Transcribed);
    assert_eq!(c.report_as_of, T0);
    assert!(f
        .ledger
        .is_covered(&f.sac, &9_000, &DAY, &Tier::Transcribed));
    assert!(!f
        .ledger
        .is_covered(&f.sac, &9_001, &DAY, &Tier::Transcribed));
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &9_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 9_000 })
    );
    assert_eq!(f.ledger.coverage_bps(&f.sac, &DAY), Some(9_000));

    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Mean);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 11_000);
    assert_eq!(c.reserves, 110 * UNIT);

    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Min);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 6_000);
    assert_eq!(c.reserves, 60 * UNIT);

    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Freshest);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 10_000);
}

#[test]
fn aggregation_applies_to_historical_views() {
    let f = strategy_fixture();
    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Median);
    assert!(f
        .ledger
        .is_covered_at(&f.sac, &9_000, &DAY, &Tier::Transcribed, &1_000));
    assert_eq!(
        f.ledger.historical_coverage_bps(&f.sac, &10, &1_000),
        Some(9_000)
    );
    let snapshot = f.ledger.get_coverage_snapshot(&f.sac, &1_000).unwrap();
    assert_eq!(snapshot.bps, 9_000);
    assert_eq!(snapshot.reserves, 90 * UNIT);
}

#[test]
fn set_aggregation_strategy_emits_event_and_requires_listing() {
    let f = listed();
    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Mean);
    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "aggregation_strategy_set")
    );
    assert_eq!(
        u32::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "strategy")).unwrap()).unwrap(),
        2
    );
    let unlisted = Address::generate(&f.env);
    assert_eq!(
        f.ledger
            .try_set_aggregation_strategy(&unlisted, &AggregationStrategy::Min),
        Err(Ok(LedgerError::AssetNotListed.into()))
    );
}

// ---- supply feed anchor and report rate limit (#281, #308) ----------------

#[test]
fn set_supply_feed_links_an_asset_and_emits_event() {
    let f = listed();
    let feed_key = String::from_str(&f.env, "horizon:USD:GABC");
    f.ledger.set_supply_feed(&f.sac, &feed_key);

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "supply_feed_set")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        f.sac
    );
    assert_eq!(
        String::try_from_val(
            &f.env,
            &data
                .get(Symbol::new(&f.env, "feed_key"))
                .expect("feed_key field")
        )
        .unwrap(),
        feed_key.clone()
    );
    assert_eq!(f.ledger.get_supply_feed(&f.sac), Some(feed_key));
}

#[test]
fn set_supply_feed_replaces_the_previous_key() {
    let f = listed();
    let first = String::from_str(&f.env, "feed-v1");
    let second = String::from_str(&f.env, "feed-v2");
    f.ledger.set_supply_feed(&f.sac, &first);
    f.ledger.set_supply_feed(&f.sac, &second);
    assert_eq!(f.ledger.get_supply_feed(&f.sac), Some(second));
}

#[test]
fn set_supply_feed_rejects_an_unlisted_asset() {
    let f = setup();
    let res = f
        .ledger
        .try_set_supply_feed(&f.sac, &String::from_str(&f.env, "feed-key"));
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));
    assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
}

#[test]
fn set_supply_feed_rejects_invalid_keys() {
    let f = listed();
    let long = String::from_bytes(&f.env, &[b'x'; 257]);
    let control = String::from_bytes(&f.env, b"a\nb");
    for key in [
        String::from_str(&f.env, ""),
        long,
        String::from_str(&f.env, "bad key"),
        control,
    ] {
        assert_eq!(
            f.ledger.try_set_supply_feed(&f.sac, &key),
            Err(Ok(LedgerError::InvalidFeedKey.into()))
        );
        assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
    }
}

#[test]
fn set_supply_feed_requires_admin_auth() {
    let f = listed();
    f.env.mock_auths(&[]);
    let res = f
        .ledger
        .try_set_supply_feed(&f.sac, &String::from_str(&f.env, "feed-key"));
    assert!(res.is_err());
    assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
}

#[test]
fn clear_supply_feed_removes_the_anchor_and_emits_event() {
    let f = listed();
    f.ledger
        .set_supply_feed(&f.sac, &String::from_str(&f.env, "feed-key"));
    f.ledger.clear_supply_feed(&f.sac);

    let (topics, _) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "supply_feed_cleared")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        f.sac
    );
    assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
}

#[test]
fn report_rate_limit_defaults_to_disabled() {
    let f = listed();
    assert_eq!(f.ledger.report_rate_limit(), 0);
    post(&f, &f.auditor, UNIT, T0 - 100);
    post(&f, &f.auditor, UNIT, T0 - 10);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
}

#[test]
fn set_report_rate_limit_stores_the_interval_and_emits_event() {
    let f = listed();
    f.ledger.set_report_rate_limit(&3_600);

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "report_rate_limit_set")
    );
    assert_eq!(
        u64::try_from_val(
            &f.env,
            &data
                .get(Symbol::new(&f.env, "rate_limit_seconds"))
                .expect("rate_limit_seconds field")
        )
        .unwrap(),
        3_600
    );
    assert_eq!(f.ledger.report_rate_limit(), 3_600);
}

#[test]
fn set_report_rate_limit_requires_admin_auth() {
    let f = listed();
    f.env.mock_auths(&[]);
    let res = f.ledger.try_set_report_rate_limit(&600);
    assert!(res.is_err());
    assert_eq!(f.ledger.report_rate_limit(), 0);
}

#[test]
fn post_reserve_enforces_the_rate_limit_per_reporter_and_asset() {
    let f = listed();
    f.ledger.set_report_rate_limit(&600);
    post(&f, &f.auditor, UNIT, T0 - 10);

    // Same reporter and asset before the window closes is refused.
    f.env.ledger().set_timestamp(T0 + 1);
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 4),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::RateLimited.into())));
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .as_of,
        T0 - 10
    );

    // Another reporter on the same asset is not limited.
    f.ledger.post_reserve(
        &f.transcriber,
        &f.sac,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 7),
        &uri(&f.env),
    );

    // The same reporter on another asset is not limited.
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&other, &None);
    f.ledger.post_reserve(
        &f.auditor,
        &other,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 8),
        &uri(&f.env),
    );

    // Exactly `rate_limit_seconds` after the last post for this asset is allowed.
    f.env.ledger().set_timestamp(T0 + 600);
    post(&f, &f.auditor, UNIT, T0 + 600);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .as_of,
        T0 + 600
    );
}

#[test]
fn preflights_report_the_rate_limit() {
    let f = listed();
    f.ledger.set_report_rate_limit(&600);
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.env.ledger().set_timestamp(T0 + 1);

    assert_eq!(can_post(&f, &f.auditor), Err(LedgerError::RateLimited));
    assert_eq!(
        preflight_report(&f, &f.auditor, &f.sac, UNIT, T0 + 1, &uri(&f.env)),
        Err(LedgerError::RateLimited)
    );
}

#[test]
fn zero_report_rate_limit_disables_the_limit() {
    let f = listed();
    f.ledger.set_report_rate_limit(&3_600);
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.ledger.set_report_rate_limit(&0);
    f.env.ledger().set_timestamp(T0 + 1);
    post(&f, &f.auditor, UNIT, T0 + 1);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .as_of,
        T0 + 1
    );
}

// ---- batch reserve reports (#244) ------------------------------------------

#[test]
fn post_reserves_stores_each_entry_and_returns_tiers() {
    let f = listed();
    let seq = f.env.ledger().sequence();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &seq, &hash(&f.env, 1));
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0 - 10,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 900 * UNIT,
                as_of: T0 - 5,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let tiers = f.ledger.post_reserves(&f.issuer, &entries);
    assert_eq!(
        tiers,
        Vec::from_array(&f.env, [Tier::IssuerSigned, Tier::IssuerSigned])
    );
    let issuer_report = f
        .ledger
        .get_report(&f.sac, &Tier::IssuerSigned)
        .expect("issuer report stored");
    assert_eq!(issuer_report.amount, 900 * UNIT);
    assert_eq!(issuer_report.as_of, T0 - 5);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
}

#[test]
fn post_reserves_emits_one_event_per_entry() {
    let f = listed();
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0 - 10,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 900 * UNIT,
                as_of: T0 - 5,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    f.ledger.post_reserves(&f.issuer, &entries);
    let emitted = f
        .env
        .events()
        .all()
        .filter_by_contract(&f.ledger.address)
        .events()
        .len();
    assert_eq!(emitted, 2);
    let (_, data) = last_ledger_event(&f);
    assert_eq!(
        i128::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "amount")).unwrap()).unwrap(),
        900 * UNIT
    );
}

#[test]
fn post_reserves_rejects_empty_batch() {
    let f = listed();
    let entries: Vec<ReserveEntry> = Vec::new(&f.env);
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::EmptyBatch.into())));
}

#[test]
fn post_reserves_reverts_when_an_entry_fails() {
    let f = listed();
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: -1,
                as_of: T0,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::InvalidAmount.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned), None);
}

#[test]
fn post_reserves_rejects_repeated_as_of_for_the_same_reporter_and_tier() {
    let f = listed();
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::StaleReport.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned), None);
}

#[test]
fn post_reserves_requires_listed_asset_and_reporter_role() {
    let f = listed();
    let unknown_sac = Address::generate(&f.env);
    let entries = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: unknown_sac,
            amount: 1_000 * UNIT,
            as_of: T0,
            doc_hash: hash(&f.env, 2),
            doc_uri: uri(&f.env),
        }],
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));

    let stranger = Address::generate(&f.env);
    let entries = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: f.sac.clone(),
            amount: 1_000 * UNIT,
            as_of: T0,
            doc_hash: hash(&f.env, 2),
            doc_uri: uri(&f.env),
        }],
    );
    let res = f.ledger.try_post_reserves(&stranger, &entries);
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn post_reserves_rejects_future_timestamp_and_bad_uri() {
    let f = listed();
    let future = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: f.sac.clone(),
            amount: 1_000 * UNIT,
            as_of: T0 + 1,
            doc_hash: hash(&f.env, 2),
            doc_uri: uri(&f.env),
        }],
    );
    assert_eq!(
        f.ledger.try_post_reserves(&f.issuer, &future),
        Err(Ok(LedgerError::FutureTimestamp.into()))
    );
    let bad_uri = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: f.sac.clone(),
            amount: 1_000 * UNIT,
            as_of: T0,
            doc_hash: hash(&f.env, 2),
            doc_uri: String::from_str(&f.env, ""),
        }],
    );
    assert_eq!(
        f.ledger.try_post_reserves(&f.issuer, &bad_uri),
        Err(Ok(LedgerError::InvalidUri.into()))
    );
}

// ---- asset tags (#251) ----------------------------------------------------

#[test]
fn get_asset_tag_is_none_before_the_first_tag() {
    let f = listed();
    assert_eq!(f.ledger.get_asset_tag(&f.sac), None);
}

#[test]
fn set_asset_tag_stores_and_replaces_the_label() {
    let f = listed();
    f.ledger.set_asset_tag(&f.sac, &AssetTag::Stablecoin);
    assert_eq!(f.ledger.get_asset_tag(&f.sac), Some(AssetTag::Stablecoin));

    f.ledger.set_asset_tag(&f.sac, &AssetTag::Commodity);
    assert_eq!(f.ledger.get_asset_tag(&f.sac), Some(AssetTag::Commodity));
}

#[test]
fn set_asset_tag_requires_a_listed_asset() {
    let f = setup();
    assert_eq!(
        f.ledger.try_set_asset_tag(&f.sac, &AssetTag::Stablecoin),
        Err(Ok(LedgerError::AssetNotListed.into()))
    );
}

#[test]
fn set_asset_tag_requires_the_admin() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(
            &stranger,
            "set_asset_tag",
            (f.sac.clone(), AssetTag::Stablecoin).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger.try_set_asset_tag(&f.sac, &AssetTag::Stablecoin),
        Err(Ok(auth_failure()))
    );
}

#[test]
fn set_asset_tag_emits_the_sac_and_tag() {
    let f = listed();
    f.ledger.set_asset_tag(&f.sac, &AssetTag::Stablecoin);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "asset_tagged"), f.sac.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    assert_eq!(
        AssetTag::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "tag")).unwrap()).unwrap(),
        AssetTag::Stablecoin
    );
}

// ---- coverage hook (#252) -------------------------------------------------

#[contract]
pub struct TestCoverageHook;

#[contractimpl]
impl TestCoverageHook {
    pub fn coverage_changed(env: Env, asset: Address) {
        let count: u32 = env.storage().instance().get(&0u32).unwrap_or(0);
        env.storage().instance().set(&0u32, &(count + 1));
        env.storage().instance().set(&1u32, &asset);
    }

    pub fn calls(env: Env) -> u32 {
        env.storage().instance().get(&0u32).unwrap_or(0)
    }

    pub fn last_asset(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&1u32)
            .expect("the hook was never notified")
    }
}

#[contract]
pub struct FailingCoverageHook;

#[contractimpl]
impl FailingCoverageHook {
    pub fn coverage_changed(_env: Env, _asset: Address) {
        panic!("hook failure");
    }
}

fn hook(f: &Fixture) -> (Address, TestCoverageHookClient<'static>) {
    let id = f.env.register(TestCoverageHook, ());
    let client = TestCoverageHookClient::new(&f.env, &id);
    (id, client)
}

#[test]
fn coverage_hook_is_none_until_set() {
    let f = listed();
    assert_eq!(f.ledger.coverage_hook(), None);
}

#[test]
fn set_coverage_hook_stores_replaces_and_clears() {
    let f = listed();
    let first = Address::generate(&f.env);
    let second = Address::generate(&f.env);

    f.ledger.set_coverage_hook(&Some(first.clone()));
    assert_eq!(f.ledger.coverage_hook(), Some(first));

    f.ledger.set_coverage_hook(&Some(second.clone()));
    assert_eq!(f.ledger.coverage_hook(), Some(second));

    f.ledger.set_coverage_hook(&None);
    assert_eq!(f.ledger.coverage_hook(), None);
}

#[test]
fn set_coverage_hook_emits_the_new_value() {
    let f = listed();
    let hook_id = Address::generate(&f.env);
    f.ledger.set_coverage_hook(&Some(hook_id.clone()));

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "coverage_hook_set")
    );
    assert_eq!(
        Option::<Address>::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "hook")).unwrap())
            .unwrap(),
        Some(hook_id)
    );

    // Clearing the hook publishes no `hook` key at all: `None` encodes as
    // void, which the data map omits.
    f.ledger.set_coverage_hook(&None);
    let (_, data) = last_ledger_event(&f);
    assert!(data.get(Symbol::new(&f.env, "hook")).is_none());
}

#[test]
fn set_coverage_hook_requires_the_admin() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    let hook_id = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(
            &stranger,
            "set_coverage_hook",
            (Some(hook_id),).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger
            .try_set_coverage_hook(&Some(Address::generate(&f.env))),
        Err(Ok(auth_failure()))
    );
}

#[test]
fn post_supply_notifies_the_hook() {
    let f = listed();
    let (id, hook) = hook(&f);
    f.ledger.set_coverage_hook(&Some(id));
    assert_eq!(hook.calls(), 0);

    supply(&f, 100 * UNIT);

    assert_eq!(hook.calls(), 1);
    assert_eq!(hook.last_asset(), f.sac);
}

#[test]
fn post_reserve_notifies_the_hook() {
    let f = listed();
    let (id, hook) = hook(&f);
    f.ledger.set_coverage_hook(&Some(id));

    post(&f, &f.auditor, UNIT, T0 - 10);

    assert_eq!(hook.calls(), 1);
    assert_eq!(hook.last_asset(), f.sac);
}

#[test]
fn retract_reserve_notifies_the_hook() {
    let f = listed();
    let (id, hook) = hook(&f);
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.ledger.set_coverage_hook(&Some(id));

    f.ledger.retract_reserve(&f.auditor, &f.sac);

    assert_eq!(hook.calls(), 1);
    assert_eq!(hook.last_asset(), f.sac);
}

#[test]
fn a_failing_hook_does_not_block_a_post() {
    let f = listed();
    let failing = f.env.register(FailingCoverageHook, ());
    f.ledger.set_coverage_hook(&Some(failing));

    supply(&f, 100 * UNIT);

    assert_eq!(f.ledger.get_supply(&f.sac).unwrap().amount, 100 * UNIT);
}
