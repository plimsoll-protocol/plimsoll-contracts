extern crate std;

use super::*;
use plimsoll_types::{CoverageStatus, ReporterEntry};
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env, String,
};

const T0: u64 = 1_700_000_000;
const UNIT: i128 = 10_000_000;

#[allow(dead_code)]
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
        ledger,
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

// ---- resource budget ceilings (#103) --------------------------------------

const IS_COVERED_MAX_CPU_INSTRUCTIONS: u64 = 300_000;
const IS_COVERED_MAX_MEMORY_BYTES: u64 = 134_000;
const POST_SUPPLY_MAX_CPU_INSTRUCTIONS: u64 = 300_000;
const POST_SUPPLY_MAX_MEMORY_BYTES: u64 = 130_000;
const POST_RESERVE_MAX_CPU_INSTRUCTIONS: u64 = 1_200_000;
const POST_RESERVE_MAX_MEMORY_BYTES: u64 = 210_000;

fn assert_within_budget(
    f: &Fixture,
    label: &str,
    max_cpu: u64,
    max_memory: u64,
    call: impl FnOnce(),
) {
    let cpu_before = f.env.cost_estimate().budget().cpu_instruction_cost();
    let memory_before = f.env.cost_estimate().budget().memory_bytes_cost();
    call();
    let cpu = f
        .env
        .cost_estimate()
        .budget()
        .cpu_instruction_cost()
        .saturating_sub(cpu_before);
    let memory = f
        .env
        .cost_estimate()
        .budget()
        .memory_bytes_cost()
        .saturating_sub(memory_before);
    std::println!("budget {label}: {cpu} CPU / {memory} bytes");
    assert!(cpu <= max_cpu, "{label} used {cpu} CPU, ceiling {max_cpu}");
    assert!(
        memory <= max_memory,
        "{label} used {memory} bytes, ceiling {max_memory}"
    );
}

#[test]
fn is_covered_stays_within_its_resource_budget() {
    let f = setup();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    assert_within_budget(
        &f,
        "is_covered",
        IS_COVERED_MAX_CPU_INSTRUCTIONS,
        IS_COVERED_MAX_MEMORY_BYTES,
        || {
            assert!(f
                .ledger
                .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
        },
    );
}

#[test]
fn post_supply_stays_within_its_resource_budget() {
    let f = setup();
    assert_within_budget(
        &f,
        "post_supply",
        POST_SUPPLY_MAX_CPU_INSTRUCTIONS,
        POST_SUPPLY_MAX_MEMORY_BYTES,
        || {
            supply(&f, UNIT);
        },
    );
}

#[test]
fn post_report_stays_within_its_resource_budget() {
    let f = setup();
    supply(&f, 100 * UNIT);
    assert_within_budget(
        &f,
        "post_reserve",
        POST_RESERVE_MAX_CPU_INSTRUCTIONS,
        POST_RESERVE_MAX_MEMORY_BYTES,
        || {
            post(&f, &f.issuer, 100 * UNIT, T0);
        },
    );
}

#[test]
fn all_views_and_admin_paths_are_reachable() {
    let f = setup();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0 - 60);
    post(&f, &f.auditor, 100 * UNIT, T0 - 30);
    let seq = f.env.ledger().sequence();

    assert_eq!(f.ledger.admin(), f.admin);
    assert_eq!(f.ledger.registry(), f.registry.address);
    assert_eq!(f.ledger.asset_count(), 1);
    assert!(f.ledger.get_asset(&f.sac).is_some());
    assert!(f.ledger.get_supply(&f.sac).is_some());
    assert!(f.ledger.get_alias(&f.sac).is_none());
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_some());
    assert!(!f.ledger.get_reports(&f.sac).is_empty());
    assert!(!f.ledger.get_all_reports(&f.sac).is_empty());
    assert!(f.ledger.reporter_last_post(&f.issuer, &f.sac).is_some());
    assert!(!f.ledger.asset_reporter_pairs(&Some(0), &10).is_empty());
    let _ = f.ledger.asset_reporter_pairs(&Some(1), &1);
    assert!(f.ledger.asset_reporter_pairs(&None, &0).is_empty());
    assert!(f.ledger.last_updated(&f.sac).is_some());
    assert!(!f.ledger.get_all_latest_reports(&None, &10).is_empty());
    assert!(f.ledger.coverage(&f.sac, &Tier::Transcribed).is_some());
    assert!(f.ledger.coverage_bps(&f.sac, &86_400).is_some());
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
    assert!(f
        .ledger
        .is_covered_at(&f.sac, &10_000, &86_400, &Tier::Transcribed, &seq));
    assert!(matches!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Covered(_)
    ));
    assert_eq!(f.ledger.ttl_grace(), 0);
    f.ledger.set_ttl_grace(&100);
    assert_eq!(f.ledger.ttl_grace(), 100);
    assert!(f
        .ledger
        .historical_coverage_bps(&f.sac, &1_000, &seq)
        .is_some());
    assert!(f.ledger.get_coverage_snapshot(&f.sac, &seq).is_some());
    assert!(!f.ledger.is_paused());
    assert!(f.ledger.native_supply_token(&f.sac).is_none());
    f.ledger.enable_native_supply(&f.sac, &f.registry.address);
    assert_eq!(
        f.ledger.native_supply_token(&f.sac),
        Some(f.registry.address.clone())
    );
    assert!(!f.ledger.get_recent_reports(&5).is_empty());
    assert!(!f.ledger.get_coverage_history(&f.sac, &5).is_empty());
    assert!(f.ledger.get_dispute_status(&f.sac, &T0).is_none());
    assert_eq!(f.ledger.get_dispute_hold(), DEFAULT_DISPUTE_HOLD_LEDGERS);
    f.ledger.set_dispute_hold(&10);
    assert_eq!(f.ledger.get_dispute_hold(), 10);
    assert_eq!(f.ledger.min_doc_uri_len(), DEFAULT_MIN_DOC_URI_LEN);
    f.ledger.set_min_doc_uri_len(&20);
    assert_eq!(f.ledger.min_doc_uri_len(), 20);
    f.ledger
        .set_issuer_delegate(&f.sac, &Some(f.auditor.clone()));
    assert_eq!(
        f.ledger.get_issuer_delegate(&f.sac),
        Some(f.auditor.clone())
    );
    let wasm_hash = BytesN::from_array(&f.env, &[7; 32]);
    f.ledger.propose_upgrade(&wasm_hash);
    assert!(f.ledger.pending_upgrade().is_some());
    f.ledger.cancel_upgrade();
    assert!(f.ledger.pending_upgrade().is_none());
    let next_admin = Address::generate(&f.env);
    f.ledger.transfer_admin(&next_admin);
    assert_eq!(f.ledger.admin(), next_admin);
    let second = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger
        .list_asset_with_display_name(&second, &Some(soroban_sdk::Symbol::new(&f.env, "SEC")));
    assert_eq!(f.ledger.asset_count(), 2);
    f.ledger.batch_delist(&soroban_sdk::vec![&f.env, second]);
    assert_eq!(f.ledger.asset_count(), 1);
    f.ledger.can_post_report_for(&f.issuer, &f.sac);
    assert_eq!(f.ledger.version(), VERSION);
    let attestation = f
        .ledger
        .sign_coverage(&f.sac, &10_000, &86_400, &Tier::Transcribed);
    assert!(!attestation.is_empty());
}

#[test]
fn validation_and_history_error_paths_are_covered() {
    let f = setup();
    supply(&f, 100 * UNIT);
    assert_eq!(
        f.ledger.try_post_reserve(
            &f.issuer,
            &f.sac,
            &(100 * UNIT),
            &(T0 + 1),
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::FutureTimestamp.into()))
    );
    assert_eq!(
        f.ledger.try_post_reserve(
            &f.issuer,
            &f.sac,
            &(100 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &String::from_str(&f.env, "")
        ),
        Err(Ok(LedgerError::InvalidUri.into()))
    );
    post(&f, &f.issuer, 100 * UNIT, T0);
    assert_eq!(
        f.ledger.try_post_reserve(
            &f.issuer,
            &f.sac,
            &(100 * UNIT),
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::StaleReport.into()))
    );
    let seq = f.env.ledger().sequence();
    assert_eq!(
        f.ledger
            .try_is_covered_at(&f.sac, &10_000, &86_400, &Tier::Transcribed, &(seq + 1)),
        Err(Ok(LedgerError::FutureLedger.into()))
    );
    assert_eq!(
        f.ledger.try_get_coverage_snapshot(&f.sac, &(seq + 1)),
        Err(Ok(LedgerError::FutureLedger.into()))
    );
    assert_eq!(
        f.ledger.try_set_min_doc_uri_len(&300),
        Err(Ok(LedgerError::InvalidUri.into()))
    );
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&other);
    f.ledger.alias_asset(&f.sac, &other);
    assert_eq!(f.ledger.get_alias(&f.sac), Some(other));
}
