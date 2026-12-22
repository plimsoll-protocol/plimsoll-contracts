//! Coverage ledger: records circulating-supply snapshots and reserve reports
//! for Stellar-issued assets, and answers "is this asset covered?" for any
//! contract that asks.
#![no_std]

use plimsoll_types::{
    attestation::encode_coverage_attestation, coverage_bps, AssetRecord, Coverage,
    CoverageSnapshot, CoverageStatus, CoveredInfo, PendingUpgrade, RegistryClient, ReserveReport,
    Role, StaleInfo, SupplySnapshot, SupplyTokenClient, Tier, DAY_IN_LEDGERS, INSTANCE_EXTEND_TO,
    INSTANCE_THRESHOLD, MAX_PLAUSIBLE_BPS, MIN_PLAUSIBLE_BPS, PERSISTENT_EXTEND_TO,
    PERSISTENT_THRESHOLD, SECONDS_PER_LEDGER, UPGRADE_DELAY_LEDGERS,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token, Address, Bytes, BytesN, ContractExecutable, Env, Executable, String,
    Symbol, Vec,
};

const MAX_URI_LEN: u32 = 256;
/// Longest SAC name: 12-char code + ':' + 56-char G-address.
const MAX_SAC_NAME_LEN: usize = 69;
const STRKEY_LEN: usize = 56;
const MAX_CODE_LEN: usize = 12;

/// Most reporters whose figures one asset keeps at one tier.
pub const MAX_REPORTERS_PER_TIER: u32 = 4;
/// At Stellar's usual five-second ledger cadence, bounds supply snapshots to
/// approximately one hour of age.
pub const MAX_SUPPLY_LEDGER_AGE: u32 = 720;

/// Most asset-reporter pairs one `asset_reporter_pairs` call returns.
pub const MAX_PAIRS_PER_CALL: u32 = 50;

/// Maximum number of live reports returned by [`CoverageLedger::get_all_reports`].
pub const MAX_ALL_REPORTS: u32 = 20;

/// Maximum report age in seconds for `get_all_reports`.
pub const MAX_REPORT_AGE_SECS: u64 = 90 * 86_400;

/// Maximum coverage snapshots kept per asset in the history ring buffer.
pub const HISTORY_CAPACITY: u32 = 10;

/// Largest N accepted by `get_recent_reports`.
pub const MAX_RECENT_REPORTS: u32 = 50;

/// Default number of ledgers a disputed report is frozen before it is
/// considered delisted. One day at 5-second close time.
pub const DEFAULT_DISPUTE_HOLD_LEDGERS: u32 = DAY_IN_LEDGERS;

/// Shortest `doc_uri` `post_reserve` accepts until an admin sets it.
pub const DEFAULT_MIN_DOC_URI_LEN: u32 = 10;

/// Contract version. Increment on every behavioural change.
const VERSION: u32 = 2;

// Contract metadata for `stellar contract info meta`
contractmeta!(key = "description", val = "Plimsoll Coverage Ledger");
contractmeta!(
    key = "repository",
    val = "https://github.com/plimsoll-protocol/plimsoll-contracts"
);

/// A single entry in the cross-asset recent-reports index.
#[contracttype]
#[derive(Clone, Debug)]
pub struct RecentReport {
    pub sac: Address,
    pub report: ReserveReport,
}

/// An active dispute on a reserve report identified by `(sac, as_of)`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeRecord {
    pub disputer: Address,
    pub hold_until_ledger: u32,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    Registry,
    PendingUpgrade,
    TtlGrace,
    Asset(Address),
    Supply(Address),
    /// v0.1 layout, one report per tier. Read until migrated, never written.
    Report(Address, Tier),
    /// The latest report from one reporter at one tier: (sac, tier, reporter).
    ReportBy(Address, Tier, Address),
    /// Reporters with a `ReportBy` entry at (sac, tier), in first-post order.
    Reporters(Address, Tier),
    /// The account the asset's issuer appointed to post `IssuerSigned` for it.
    IssuerDelegate(Address),
    /// The N most recently posted reports across all assets.
    RecentReports,
    /// An active dispute on a report: keyed by (sac, as_of).
    Dispute(Address, u64),
    /// Configurable freeze period (in ledgers) for disputed reports.
    DisputeHold,
    /// One slot in the coverage-history ring buffer for `sac`.
    HistorySlot(Address, u32),
    /// Next write index for `sac`'s history ring buffer (wraps on overflow).
    HistoryHead(Address),
    /// Number of entries in `sac`'s ring buffer, capped at `HISTORY_CAPACITY`.
    HistoryCount(Address),
    /// Incident switch. Absent means not paused.
    Paused,
    /// The SEP-41 token whose `total_supply()` replaces the posted snapshot.
    NativeSupply(Address),
    /// Maps a deprecated asset SAC to its successor SAC (at most one hop).
    Alias(Address),
    /// Index of all listed asset SACs, in listing order.
    Assets,
    SupplyPostedLedger(Address),
    ReportPostedLedger(Address, Tier, Address),
    /// Shortest `doc_uri` `post_reserve` accepts.
    MinDocUriLen,
    /// Whether new reports for this asset are halted.
    Frozen(Address),
    /// Per-asset override of the global `max_age` in seconds.
    CoverageWindow(Address),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum LedgerError {
    NotAStellarAsset = 1,
    AlreadyListed = 2,
    AssetNotListed = 3,
    NotSupplyPoster = 4,
    NotReporter = 5,
    InvalidAmount = 6,
    FutureLedger = 7,
    StaleLedger = 8,
    FutureTimestamp = 9,
    StaleReport = 10,
    InvalidUri = 11,
    ImplausibleAmount = 12,
    TooManyReporters = 13,
    UpgradeNotProposed = 14,
    UpgradeDelayNotElapsed = 15,
    SelfAlias = 16,
    Paused = 17,
    LedgerTooOld = 18,
    NoReportToRetract = 19,
    InsufficientStake = 20,
    TooManyReportersPerAsset = 21,
    UriTooShort = 22,
    NotAWatcher = 23,
    AlreadyDisputed = 24,
    DisputeNotFound = 25,
    AssetFrozen = 26,
    InvalidCoverageWindow = 27,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetListed {
    #[topic]
    pub sac: Address,
    pub code: String,
    pub issuer: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetDelisted {
    #[topic]
    pub sac: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SupplyPosted {
    #[topic]
    pub sac: Address,
    pub amount: i128,
    pub ledger: u32,
    pub breakdown_hash: BytesN<32>,
    pub poster: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReservePosted {
    #[topic]
    pub sac: Address,
    #[topic]
    pub tier: Tier,
    pub amount: i128,
    pub as_of: u64,
    pub reporter: Address,
    pub doc_hash: BytesN<32>,
    pub doc_uri: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveRetracted {
    #[topic]
    pub sac: Address,
    #[topic]
    pub tier: Tier,
    pub reporter: Address,
    pub as_of: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminTransferred {
    #[topic]
    pub new_admin: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssuerDelegateSet {
    #[topic]
    pub sac: Address,
    pub delegate: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssuerDelegateCleared {
    #[topic]
    pub sac: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeSupplyEnabled {
    #[topic]
    pub sac: Address,
    pub token: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Paused {
    pub by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unpaused {
    pub by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeProposed {
    #[topic]
    pub wasm_hash: BytesN<32>,
    pub executable_at_ledger: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeExecuted {
    #[topic]
    pub wasm_hash: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeCancelled {
    #[topic]
    pub wasm_hash: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReportDisputed {
    #[topic]
    pub sac: Address,
    #[topic]
    pub as_of: u64,
    pub disputer: Address,
    pub hold_until_ledger: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeResolved {
    #[topic]
    pub sac: Address,
    #[topic]
    pub as_of: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TtlGraceUpdated {
    pub grace_ledgers: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetAliased {
    #[topic]
    pub old: Address,
    #[topic]
    pub new: Address,
}

/// Published when an admin halts new reports for an asset.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetFrozen {
    #[topic]
    pub sac: Address,
}

/// Published when an admin lifts an asset freeze.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetUnfrozen {
    #[topic]
    pub sac: Address,
}

/// Published when an admin sets a per-asset coverage window.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetCoverageWindowSet {
    #[topic]
    pub sac: Address,
    pub max_age_secs: u64,
}

/// Published when an admin clears a per-asset coverage window.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetCoverageWindowCleared {
    #[topic]
    pub sac: Address,
}

#[contract]
pub struct CoverageLedger;

fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| unreachable!("admin is set in the constructor"))
}

fn registry(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Registry)
        .unwrap_or_else(|| unreachable!("registry is set in the constructor"))
}

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn pending(env: &Env) -> Option<PendingUpgrade> {
    env.storage().instance().get(&DataKey::PendingUpgrade)
}

fn dispute_hold_ledgers(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::DisputeHold)
        .unwrap_or(DEFAULT_DISPUTE_HOLD_LEDGERS)
}

/// Returns `true` if `report` is under an active dispute or its hold has
/// expired (making it effectively delisted).
fn is_disputed(env: &Env, sac: &Address, report: &ReserveReport) -> bool {
    let key = DataKey::Dispute(sac.clone(), report.as_of);
    read_persistent::<DisputeRecord>(env, &key).is_some()
}

fn paused_flag(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

fn require_not_paused(env: &Env) {
    if paused_flag(env) {
        panic_with_error!(env, LedgerError::Paused);
    }
}

fn read_persistent<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(
    env: &Env,
    key: &DataKey,
) -> Option<V> {
    let value = env.storage().persistent().get::<_, V>(key);
    if value.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    value
}

fn write_persistent<V: soroban_sdk::IntoVal<Env, soroban_sdk::Val>>(
    env: &Env,
    key: &DataKey,
    value: &V,
) {
    env.storage().persistent().set(key, value);
    env.storage()
        .persistent()
        .extend_ttl(key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}

fn peek<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(env: &Env, key: &DataKey) -> Option<V> {
    env.storage().persistent().get::<_, V>(key)
}

fn read_or_peek<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(
    env: &Env,
    key: &DataKey,
    peek_only: bool,
) -> Option<V> {
    if peek_only {
        peek(env, key)
    } else {
        read_persistent(env, key)
    }
}

fn require_listed(env: &Env, sac: &Address) -> AssetRecord {
    match read_persistent::<AssetRecord>(env, &DataKey::Asset(sac.clone())) {
        Some(asset) => asset,
        None => panic_with_error!(env, LedgerError::AssetNotListed),
    }
}

fn ensure_listed(env: &Env, sac: &Address) {
    let key = DataKey::Asset(sac.clone());
    if !env.storage().persistent().has(&key) {
        panic_with_error!(env, LedgerError::AssetNotListed);
    }
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}

/// Split a Stellar Asset Contract name (`CODE:GISSUER...`) into code and issuer.
fn parse_sac_name(env: &Env, name: &String) -> Option<(String, Address)> {
    let len = name.len() as usize;
    if !(STRKEY_LEN + 2..=MAX_SAC_NAME_LEN).contains(&len) {
        return None;
    }
    let mut buf = [0u8; MAX_SAC_NAME_LEN];
    name.copy_into_slice(&mut buf[..len]);
    let colon = buf[..len].iter().position(|b| *b == b':')?;
    if colon == 0 || colon > MAX_CODE_LEN || len - colon - 1 != STRKEY_LEN {
        return None;
    }
    let code = String::from_bytes(env, &buf[..colon]);
    let issuer = String::from_bytes(env, &buf[colon + 1..len]);
    Some((code, Address::from_string(&issuer)))
}

fn reporters(env: &Env, sac: &Address, tier: Tier) -> Vec<Address> {
    read_persistent(env, &DataKey::Reporters(sac.clone(), tier)).unwrap_or_else(|| Vec::new(env))
}

fn assets(env: &Env) -> Vec<Address> {
    read_persistent(env, &DataKey::Assets).unwrap_or_else(|| Vec::new(env))
}

fn reports_at(env: &Env, sac: &Address, tier: Tier) -> Vec<ReserveReport> {
    gather_reports_at(env, sac, tier, false)
}

fn gather_reports_at(env: &Env, sac: &Address, tier: Tier, peek_only: bool) -> Vec<ReserveReport> {
    let mut out = Vec::new(env);
    let legacy_key = DataKey::Report(sac.clone(), tier);
    if let Some(legacy) = read_or_peek::<ReserveReport>(env, &legacy_key, peek_only) {
        out.push_back(legacy);
    }
    let index_key = DataKey::Reporters(sac.clone(), tier);
    let stored: Option<Vec<Address>> = read_or_peek(env, &index_key, peek_only);
    let index = stored.unwrap_or_else(|| Vec::new(env));
    for reporter in index.iter() {
        let report_key = DataKey::ReportBy(sac.clone(), tier, reporter);
        if let Some(report) = read_or_peek::<ReserveReport>(env, &report_key, peek_only) {
            out.push_back(report);
        }
    }
    out
}

fn gather_reports_at_ledger(
    env: &Env,
    sac: &Address,
    tier: Tier,
    as_of_ledger: u32,
    peek_only: bool,
) -> Vec<ReserveReport> {
    let mut out = Vec::new(env);
    for report in gather_reports_at(env, sac, tier, peek_only).iter() {
        let key = DataKey::ReportPostedLedger(sac.clone(), tier, report.reporter.clone());
        let posted_ledger = match read_or_peek::<u32>(env, &key, peek_only) {
            Some(ledger) => ledger,
            None => env.ledger().sequence(),
        };
        if posted_ledger <= as_of_ledger {
            out.push_back(report);
        }
    }
    out
}

fn migrate_legacy(env: &Env, sac: &Address, tier: Tier) {
    let legacy_key = DataKey::Report(sac.clone(), tier);
    if let Some(legacy) = env
        .storage()
        .persistent()
        .get::<_, ReserveReport>(&legacy_key)
    {
        let reporter = legacy.reporter.clone();
        write_persistent(
            env,
            &DataKey::ReportBy(sac.clone(), tier, reporter.clone()),
            &legacy,
        );
        write_persistent(
            env,
            &DataKey::Reporters(sac.clone(), tier),
            &Vec::from_array(env, [reporter]),
        );
        env.storage().persistent().remove(&legacy_key);
    }
}

/// Whether `reporter` may sign at `IssuerSigned` for `sac`.
fn speaks_for_issuer(env: &Env, sac: &Address, issuer: &Address, reporter: &Address) -> bool {
    reporter == issuer
        || read_persistent::<Address>(env, &DataKey::IssuerDelegate(sac.clone()))
            .is_some_and(|delegate| delegate == *reporter)
}

struct SupplyFigure {
    amount: i128,
    ledger: u32,
    timestamp: u64,
}

fn native_token(env: &Env, sac: &Address) -> Option<Address> {
    read_persistent(env, &DataKey::NativeSupply(sac.clone()))
}

fn native_supply(env: &Env, sac: &Address) -> Option<SupplyFigure> {
    let token = native_token(env, sac)?;
    match SupplyTokenClient::new(env, &token).try_total_supply() {
        Ok(Ok(amount)) if amount >= 0 => Some(SupplyFigure {
            amount,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        }),
        _ => None,
    }
}

fn effective_supply(env: &Env, sac: &Address) -> Option<SupplyFigure> {
    if let Some(native) = native_supply(env, sac) {
        return Some(native);
    }
    read_persistent::<SupplySnapshot>(env, &DataKey::Supply(sac.clone())).map(|snapshot| {
        SupplyFigure {
            amount: snapshot.amount,
            ledger: snapshot.ledger,
            timestamp: snapshot.timestamp,
        }
    })
}

fn posted_supply_at_ledger(
    env: &Env,
    sac: &Address,
    as_of_ledger: u32,
    peek_only: bool,
) -> Option<SupplyFigure> {
    let snapshot = read_or_peek::<SupplySnapshot>(env, &DataKey::Supply(sac.clone()), peek_only)?;
    let posted_key = DataKey::SupplyPostedLedger(sac.clone());
    let posted_ledger = match read_or_peek::<u32>(env, &posted_key, peek_only) {
        Some(ledger) => ledger,
        None => env.ledger().sequence(),
    };
    if posted_ledger > as_of_ledger {
        return None;
    }
    Some(SupplyFigure {
        amount: snapshot.amount,
        ledger: snapshot.ledger,
        timestamp: snapshot.timestamp,
    })
}

/// Whether `reporter` is still entitled to report at `tier` for `sac`.
fn counts_for_tier(
    env: &Env,
    registry: &RegistryClient,
    sac: &Address,
    tier: Tier,
    reporter: &Address,
) -> bool {
    match tier {
        Tier::IssuerSigned => read_persistent::<AssetRecord>(env, &DataKey::Asset(sac.clone()))
            .is_some_and(|asset| speaks_for_issuer(env, sac, &asset.issuer, reporter)),
        Tier::AuditorSigned => registry.role_of(reporter) == Some(Role::Auditor),
        Tier::Transcribed => registry.role_of(reporter) == Some(Role::Transcriber),
    }
}

fn counts(env: &Env, registry: &RegistryClient, sac: &Address, report: &ReserveReport) -> bool {
    counts_for_tier(env, registry, sac, report.tier, &report.reporter)
}

/// The freshest report in `candidates` that still counts and is not disputed.
fn pick_counting(
    env: &Env,
    sac: &Address,
    candidates: Vec<ReserveReport>,
) -> Option<ReserveReport> {
    let registry = RegistryClient::new(env, &registry(env));
    let n = candidates.len();
    let mut skip: u32 = 0;
    loop {
        let mut best_i: Option<u32> = None;
        for i in 0..n {
            if skip & (1u32 << i) != 0 {
                continue;
            }
            let r = candidates.get(i).unwrap_or_else(|| unreachable!());
            best_i = Some(match best_i {
                None => i,
                Some(bi) => {
                    let b = candidates.get(bi).unwrap_or_else(|| unreachable!());
                    if r.as_of > b.as_of || (r.as_of == b.as_of && r.tier > b.tier) {
                        i
                    } else {
                        bi
                    }
                }
            });
        }
        let i = best_i?;
        let report = candidates.get(i).unwrap_or_else(|| unreachable!());
        if counts(env, &registry, sac, &report) && !is_disputed(env, sac, &report) {
            return Some(report);
        }
        skip |= 1u32 << i;
    }
}

fn freshest_at(env: &Env, sac: &Address, tier: Tier) -> Option<ReserveReport> {
    pick_counting(env, sac, reports_at(env, sac, tier))
}

fn best_report(env: &Env, sac: &Address, min_tier: Tier) -> Option<ReserveReport> {
    let mut candidates = Vec::new(env);
    for tier in Tier::ALL_DESC {
        if tier >= min_tier {
            candidates.append(&reports_at(env, sac, tier));
        }
    }
    pick_counting(env, sac, candidates)
}

fn asset_reporters(env: &Env, sac: &Address) -> Vec<Address> {
    let mut out = Vec::new(env);
    for tier in Tier::ALL_DESC {
        for reporter in reporters(env, sac, tier).iter() {
            if !out.contains(&reporter) {
                out.push_back(reporter);
            }
        }
        let legacy_key = DataKey::Report(sac.clone(), tier);
        if let Some(legacy) = read_persistent::<ReserveReport>(env, &legacy_key) {
            if !out.contains(&legacy.reporter) {
                out.push_back(legacy.reporter);
            }
        }
    }
    out
}

fn reclaim_asset(env: &Env, registry: &RegistryClient, sac: &Address) {
    for tier in Tier::ALL_DESC {
        let index = reporters(env, sac, tier);
        let kept = reclaim_slots(env, registry, sac, tier, &index);
        if kept.len() != index.len() {
            write_persistent(env, &DataKey::Reporters(sac.clone(), tier), &kept);
        }
    }
}

fn reclaim_slots(
    env: &Env,
    registry: &RegistryClient,
    sac: &Address,
    tier: Tier,
    index: &Vec<Address>,
) -> Vec<Address> {
    let mut kept = Vec::new(env);
    for reporter in index.iter() {
        let key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
        let keep = match env.storage().persistent().get::<_, ReserveReport>(&key) {
            Some(report) => counts(env, registry, sac, &report),
            None => false,
        };
        if keep {
            kept.push_back(reporter);
        } else {
            env.storage().persistent().remove(&key);
            env.storage()
                .persistent()
                .remove(&DataKey::ReportPostedLedger(sac.clone(), tier, reporter));
        }
    }
    kept
}

fn push_recent_report(env: &Env, entry: RecentReport) {
    let key = DataKey::RecentReports;
    let existing: Vec<RecentReport> = read_persistent(env, &key).unwrap_or_else(|| Vec::new(env));
    let mut updated = Vec::new(env);
    updated.push_back(entry);
    for item in existing.iter() {
        if updated.len() < MAX_RECENT_REPORTS {
            updated.push_back(item);
        }
    }
    write_persistent(env, &key, &updated);
}

fn history_push(env: &Env, sac: &Address, snapshot: CoverageSnapshot) {
    let head_key = DataKey::HistoryHead(sac.clone());
    let count_key = DataKey::HistoryCount(sac.clone());
    let head: u32 = read_persistent::<u32>(env, &head_key).unwrap_or(0);
    let count: u32 = read_persistent::<u32>(env, &count_key).unwrap_or(0);
    let slot = head % HISTORY_CAPACITY;
    write_persistent(env, &DataKey::HistorySlot(sac.clone(), slot), &snapshot);
    write_persistent(env, &head_key, &head.wrapping_add(1));
    if count < HISTORY_CAPACITY {
        write_persistent(env, &count_key, &(count + 1));
    }
}

fn configured_min_doc_uri_len(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::MinDocUriLen)
        .unwrap_or(DEFAULT_MIN_DOC_URI_LEN)
}

fn configured_coverage_window(env: &Env, sac: &Address) -> Option<u64> {
    read_persistent(env, &DataKey::CoverageWindow(sac.clone()))
}

fn effective_max_age(env: &Env, sac: &Address, global_max_age: u64) -> u64 {
    configured_coverage_window(env, sac).unwrap_or(global_max_age)
}

fn validate_post_reserve(
    env: &Env,
    reporter: &Address,
    sac: &Address,
    amount: i128,
    as_of: u64,
    doc_uri: &String,
) -> Result<Tier, LedgerError> {
    if paused_flag(env) {
        return Err(LedgerError::Paused);
    }
    if env
        .storage()
        .persistent()
        .get::<_, bool>(&DataKey::Frozen(sac.clone()))
        .unwrap_or(false)
    {
        return Err(LedgerError::AssetFrozen);
    }
    let asset = match read_persistent::<AssetRecord>(env, &DataKey::Asset(sac.clone())) {
        Some(asset) => asset,
        None => return Err(LedgerError::AssetNotListed),
    };
    let registry_client = RegistryClient::new(env, &registry(env));
    let tier = if speaks_for_issuer(env, sac, &asset.issuer, reporter) {
        Tier::IssuerSigned
    } else {
        match registry_client.role_of(reporter) {
            Some(Role::Auditor) => Tier::AuditorSigned,
            Some(Role::Transcriber) => Tier::Transcribed,
            _ => return Err(LedgerError::NotReporter),
        }
    };
    if amount < 0 {
        return Err(LedgerError::InvalidAmount);
    }
    if doc_uri.is_empty() || doc_uri.len() > MAX_URI_LEN {
        return Err(LedgerError::InvalidUri);
    }
    if doc_uri.len() < configured_min_doc_uri_len(env) {
        return Err(LedgerError::UriTooShort);
    }
    if as_of > env.ledger().timestamp() {
        return Err(LedgerError::FutureTimestamp);
    }
    if amount != 0 {
        if let Some(supply) = read_persistent::<SupplySnapshot>(env, &DataKey::Supply(sac.clone()))
        {
            if supply.amount > 0 {
                let bps = coverage_bps(amount, supply.amount);
                if !(MIN_PLAUSIBLE_BPS..=MAX_PLAUSIBLE_BPS).contains(&bps) {
                    return Err(LedgerError::ImplausibleAmount);
                }
            }
        }
    }

    let legacy = read_persistent::<ReserveReport>(env, &DataKey::Report(sac.clone(), tier));
    let report_key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
    if let Some(previous) = read_persistent::<ReserveReport>(env, &report_key) {
        if as_of <= previous.as_of {
            return Err(LedgerError::StaleReport);
        }
    } else if let Some(previous) = legacy.as_ref() {
        if &previous.reporter == reporter && as_of <= previous.as_of {
            return Err(LedgerError::StaleReport);
        }
    }

    let mut index = reporters(env, sac, tier);
    if let Some(previous) = legacy.as_ref() {
        index = Vec::from_array(env, [previous.reporter.clone()]);
    }
    if !index.contains(reporter) && index.len() >= MAX_REPORTERS_PER_TIER {
        let mut active_reporters = 0u32;
        for indexed_reporter in index.iter() {
            let report = match legacy.as_ref() {
                Some(previous) if previous.reporter == indexed_reporter => Some(previous.clone()),
                _ => read_persistent::<ReserveReport>(
                    env,
                    &DataKey::ReportBy(sac.clone(), tier, indexed_reporter.clone()),
                ),
            };
            if report
                .as_ref()
                .is_some_and(|report| counts(env, &registry_client, sac, report))
            {
                active_reporters = match active_reporters.checked_add(1) {
                    Some(count) => count,
                    None => return Err(LedgerError::TooManyReporters),
                };
            }
        }
        if active_reporters >= MAX_REPORTERS_PER_TIER {
            return Err(LedgerError::TooManyReporters);
        }
    }
    Ok(tier)
}

fn pair_page(env: &Env, start: u32, page: u32) -> Vec<(Address, Address)> {
    let mut out = Vec::new(env);
    if page == 0 {
        return out;
    }
    let mut index = 0u32;
    for asset in assets(env).iter() {
        let mut reported = Vec::new(env);
        for tier in Tier::ALL_DESC {
            for reporter in reporters(env, &asset, tier).iter() {
                if reported.contains(&reporter) {
                    continue;
                }
                reported.push_back(reporter.clone());
                if index < start {
                    index += 1;
                    continue;
                }
                out.push_back((asset.clone(), reporter));
                if out.len() == page {
                    return out;
                }
            }
        }
    }
    out
}

fn latest_for(env: &Env, sac: &Address, reporter: &Address) -> Option<ReserveReport> {
    let mut best: Option<ReserveReport> = None;
    for tier in Tier::ALL_DESC {
        for report in reports_at(env, sac, tier).iter() {
            if &report.reporter != reporter {
                continue;
            }
            best = Some(match best {
                None => report,
                Some(current) => {
                    if report.as_of > current.as_of
                        || (report.as_of == current.as_of && report.tier > current.tier)
                    {
                        report
                    } else {
                        current
                    }
                }
            });
        }
    }
    best
}

fn coverage_of(supply: &SupplyFigure, report: &ReserveReport) -> Coverage {
    Coverage {
        bps: coverage_bps(report.amount, supply.amount),
        supply: supply.amount,
        reserves: report.amount,
        tier: report.tier,
        supply_ledger: supply.ledger,
        supply_timestamp: supply.timestamp,
        report_as_of: report.as_of,
    }
}

fn best_report_as_of(
    env: &Env,
    sac: &Address,
    min_tier: Tier,
    as_of_ledger: u32,
    peek_only: bool,
) -> Option<ReserveReport> {
    let mut candidates = Vec::new(env);
    for tier in Tier::ALL_DESC {
        if tier >= min_tier {
            let at_tier = gather_reports_at_ledger(env, sac, tier, as_of_ledger, peek_only);
            candidates.append(&at_tier);
        }
    }
    if peek_only {
        // For historical reads we still need to check counting, but the
        // candidate filter above already removed figures posted later.
        pick_counting(env, sac, candidates)
    } else {
        pick_counting(env, sac, candidates)
    }
}

fn best_report_at_ledger(
    env: &Env,
    sac: &Address,
    min_tier: Tier,
    as_of_ledger: u32,
) -> Option<ReserveReport> {
    best_report_as_of(env, sac, min_tier, as_of_ledger, false)
}

#[contractimpl]
impl CoverageLedger {
    /// Initialises the ledger with `admin` and the reporter-registry address.
    pub fn __constructor(env: Env, admin: Address, registry: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Registry, &registry);
        bump_instance(&env);
    }

    pub fn admin(env: Env) -> Address {
        admin(&env)
    }

    pub fn registry(env: Env) -> Address {
        registry(&env)
    }

    /// The total number of listed assets.
    pub fn asset_count(env: Env) -> u32 {
        assets(&env).len()
    }

    /// List a Stellar-issued asset by its SAC address.
    pub fn list_asset(env: Env, sac: Address, display_name: Option<Symbol>) -> AssetRecord {
        if sac.executable() != Some(Executable::StellarAsset) {
            panic_with_error!(&env, LedgerError::NotAStellarAsset);
        }
        let key = DataKey::Asset(sac.clone());
        if env.storage().persistent().has(&key) {
            panic_with_error!(&env, LedgerError::AlreadyListed);
        }
        let name = token::TokenClient::new(&env, &sac).name();
        let (code, issuer) = match parse_sac_name(&env, &name) {
            Some(parts) => parts,
            None => panic_with_error!(&env, LedgerError::NotAStellarAsset),
        };
        let record = AssetRecord {
            sac: sac.clone(),
            code: code.clone(),
            issuer: issuer.clone(),
            listed_at: env.ledger().timestamp(),
            display_name,
        };
        write_persistent(&env, &key, &record);
        let mut index = assets(&env);
        index.push_back(sac.clone());
        write_persistent(&env, &DataKey::Assets, &index);
        bump_instance(&env);
        AssetListed { sac, code, issuer }.publish(&env);
        record
    }

    /// Remove multiple listed assets in one transaction.
    pub fn batch_delist(env: Env, assets_to_remove: Vec<Address>) {
        admin(&env).require_auth();
        let mut removed_any = false;
        for sac in assets_to_remove.iter() {
            let asset_key = DataKey::Asset(sac.clone());
            if !env.storage().persistent().has(&asset_key) {
                continue;
            }
            removed_any = true;
            env.storage().persistent().remove(&asset_key);
            env.storage()
                .persistent()
                .remove(&DataKey::Supply(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::NativeSupply(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::Alias(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::Frozen(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::CoverageWindow(sac.clone()));
            for tier in Tier::ALL_DESC {
                env.storage()
                    .persistent()
                    .remove(&DataKey::Report(sac.clone(), tier));
                let reporters_key = DataKey::Reporters(sac.clone(), tier);
                if let Some(reporters) = env
                    .storage()
                    .persistent()
                    .get::<_, Vec<Address>>(&reporters_key)
                {
                    for reporter in reporters.iter() {
                        env.storage().persistent().remove(&DataKey::ReportBy(
                            sac.clone(),
                            tier,
                            reporter,
                        ));
                    }
                    env.storage().persistent().remove(&reporters_key);
                }
            }
            AssetDelisted { sac }.publish(&env);
        }
        if removed_any {
            let current = assets(&env);
            let mut remaining = Vec::new(&env);
            for sac in current.iter() {
                if env.storage().persistent().has(&DataKey::Asset(sac.clone())) {
                    remaining.push_back(sac);
                }
            }
            write_persistent(&env, &DataKey::Assets, &remaining);
            bump_instance(&env);
        }
    }

    /// Record the circulating supply of `sac` as computed at `ledger`.
    pub fn post_supply(
        env: Env,
        poster: Address,
        sac: Address,
        amount: i128,
        ledger: u32,
        breakdown_hash: BytesN<32>,
    ) {
        poster.require_auth();
        require_not_paused(&env);
        if Self::is_asset_frozen(env.clone(), sac.clone()) {
            panic_with_error!(&env, LedgerError::AssetFrozen);
        }
        let role = RegistryClient::new(&env, &registry(&env)).role_of(&poster);
        if role != Some(Role::SupplyPoster) {
            panic_with_error!(&env, LedgerError::NotSupplyPoster);
        }
        require_listed(&env, &sac);
        if !RegistryClient::new(&env, &registry(&env)).has_minimum_stake(&poster) {
            panic_with_error!(&env, LedgerError::InsufficientStake);
        }
        if amount < 0 {
            panic_with_error!(&env, LedgerError::InvalidAmount);
        }
        let current_ledger = env.ledger().sequence();
        if ledger > current_ledger {
            panic_with_error!(&env, LedgerError::FutureLedger);
        }
        if current_ledger - ledger > MAX_SUPPLY_LEDGER_AGE {
            panic_with_error!(&env, LedgerError::LedgerTooOld);
        }
        let key = DataKey::Supply(sac.clone());
        if let Some(previous) = read_persistent::<SupplySnapshot>(&env, &key) {
            if ledger <= previous.ledger {
                panic_with_error!(&env, LedgerError::StaleLedger);
            }
        }
        let snapshot = SupplySnapshot {
            amount,
            ledger,
            timestamp: env.ledger().timestamp(),
            breakdown_hash: breakdown_hash.clone(),
            poster: poster.clone(),
        };
        write_persistent(&env, &key, &snapshot);
        write_persistent(
            &env,
            &DataKey::SupplyPostedLedger(sac.clone()),
            &current_ledger,
        );
        bump_instance(&env);
        SupplyPosted {
            sac: sac.clone(),
            amount,
            ledger,
            breakdown_hash,
            poster,
        }
        .publish(&env);
        if let Some(bst) = best_report(&env, &sac, Tier::Transcribed) {
            history_push(
                &env,
                &sac,
                CoverageSnapshot {
                    bps: coverage_bps(bst.amount, snapshot.amount),
                    supply: snapshot.amount,
                    reserves: bst.amount,
                    tier: bst.tier,
                    ledger: env.ledger().sequence(),
                    timestamp: env.ledger().timestamp(),
                },
            );
        }
    }

    /// Pre-flight for `post_reserve`: the error it would raise for this pair.
    pub fn can_post_report(env: Env, reporter: Address, asset: Address) -> Result<(), LedgerError> {
        if paused_flag(&env) {
            return Err(LedgerError::Paused);
        }
        if env
            .storage()
            .persistent()
            .get::<_, bool>(&DataKey::Frozen(asset.clone()))
            .unwrap_or(false)
        {
            return Err(LedgerError::AssetFrozen);
        }
        let record = env
            .storage()
            .persistent()
            .get::<_, AssetRecord>(&DataKey::Asset(asset.clone()))
            .ok_or(LedgerError::AssetNotListed)?;
        let registry_client = RegistryClient::new(&env, &registry(&env));
        let tier = if speaks_for_issuer(&env, &asset, &record.issuer, &reporter) {
            Tier::IssuerSigned
        } else {
            match registry_client.role_of(&reporter) {
                Some(Role::Auditor) => Tier::AuditorSigned,
                Some(Role::Transcriber) => Tier::Transcribed,
                _ => return Err(LedgerError::NotReporter),
            }
        };
        let index: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::Reporters(asset.clone(), tier))
            .unwrap_or_else(|| Vec::new(&env));
        if !index.contains(&reporter) && index.len() >= MAX_REPORTERS_PER_TIER {
            let mut kept: u32 = 0;
            for held_by in index.iter() {
                let key = DataKey::ReportBy(asset.clone(), tier, held_by.clone());
                if env.storage().persistent().has(&key)
                    && counts_for_tier(&env, &registry_client, &asset, tier, &held_by)
                {
                    kept += 1;
                }
            }
            if kept >= MAX_REPORTERS_PER_TIER {
                return Err(LedgerError::TooManyReporters);
            }
        }
        Ok(())
    }

    /// Record a reserve figure for `sac`.
    pub fn post_reserve(
        env: Env,
        reporter: Address,
        sac: Address,
        amount: i128,
        as_of: u64,
        doc_hash: BytesN<32>,
        doc_uri: String,
    ) -> Tier {
        reporter.require_auth();
        require_not_paused(&env);
        let tier = match validate_post_reserve(&env, &reporter, &sac, amount, as_of, &doc_uri) {
            Ok(tier) => tier,
            Err(error) => panic_with_error!(&env, error),
        };
        let now = env.ledger().timestamp();

        migrate_legacy(&env, &sac, tier);
        let key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
        let mut index = reporters(&env, &sac, tier);
        if !index.contains(&reporter) {
            let registry_client = RegistryClient::new(&env, &registry(&env));
            if index.len() >= MAX_REPORTERS_PER_TIER {
                index = reclaim_slots(&env, &registry_client, &sac, tier, &index);
            }
            if index.len() >= MAX_REPORTERS_PER_TIER {
                panic_with_error!(&env, LedgerError::TooManyReporters);
            }
            let mut asset_list = asset_reporters(&env, &sac);
            if !asset_list.contains(&reporter) {
                let max = registry_client.max_reporters();
                if asset_list.len() >= max {
                    reclaim_asset(&env, &registry_client, &sac);
                    asset_list = asset_reporters(&env, &sac);
                }
                if asset_list.len() >= max {
                    panic_with_error!(&env, LedgerError::TooManyReportersPerAsset);
                }
            }
            index.push_back(reporter.clone());
            write_persistent(&env, &DataKey::Reporters(sac.clone(), tier), &index);
        }
        let report = ReserveReport {
            amount,
            as_of,
            posted_at: now,
            tier,
            reporter: reporter.clone(),
            doc_hash: doc_hash.clone(),
            doc_uri: doc_uri.clone(),
        };
        write_persistent(&env, &key, &report);
        push_recent_report(
            &env,
            RecentReport {
                sac: sac.clone(),
                report: report.clone(),
            },
        );
        write_persistent(
            &env,
            &DataKey::ReportPostedLedger(sac.clone(), tier, reporter.clone()),
            &env.ledger().sequence(),
        );
        bump_instance(&env);
        let _ = RegistryClient::new(&env, &registry(&env)).try_record_report_outcome(
            &env.current_contract_address(),
            &reporter,
            &true,
        );
        ReservePosted {
            sac: sac.clone(),
            tier,
            amount,
            as_of,
            reporter,
            doc_hash,
            doc_uri,
        }
        .publish(&env);
        if let Some(sup) = read_persistent::<SupplySnapshot>(&env, &DataKey::Supply(sac.clone())) {
            if let Some(bst) = best_report(&env, &sac, Tier::Transcribed) {
                history_push(
                    &env,
                    &sac,
                    CoverageSnapshot {
                        bps: coverage_bps(bst.amount, sup.amount),
                        supply: sup.amount,
                        reserves: bst.amount,
                        tier: bst.tier,
                        ledger: env.ledger().sequence(),
                        timestamp: now,
                    },
                );
            }
        }
        tier
    }

    /// Remove the caller's latest reserve report at the tier their identity
    /// resolves to.
    pub fn retract_reserve(env: Env, reporter: Address, sac: Address) {
        reporter.require_auth();
        let asset = require_listed(&env, &sac);
        let tier = if speaks_for_issuer(&env, &sac, &asset.issuer, &reporter) {
            Tier::IssuerSigned
        } else {
            match RegistryClient::new(&env, &registry(&env)).role_of(&reporter) {
                Some(Role::Auditor) => Tier::AuditorSigned,
                Some(Role::Transcriber) => Tier::Transcribed,
                _ => panic_with_error!(&env, LedgerError::NotReporter),
            }
        };

        migrate_legacy(&env, &sac, tier);
        let report_key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
        let report = match read_persistent::<ReserveReport>(&env, &report_key) {
            Some(report) if report.reporter == reporter => report,
            _ => panic_with_error!(&env, LedgerError::NoReportToRetract),
        };
        let mut index = reporters(&env, &sac, tier);
        if let Some(i) = index
            .iter()
            .position(|indexed| indexed == reporter)
            .and_then(|i| u32::try_from(i).ok())
        {
            index.remove(i);
        } else {
            panic_with_error!(&env, LedgerError::NoReportToRetract);
        }

        env.storage().persistent().remove(&report_key);
        env.storage()
            .persistent()
            .remove(&DataKey::ReportPostedLedger(
                sac.clone(),
                tier,
                reporter.clone(),
            ));
        let index_key = DataKey::Reporters(sac.clone(), tier);
        if index.is_empty() {
            env.storage().persistent().remove(&index_key);
        } else {
            write_persistent(&env, &index_key, &index);
        }
        bump_instance(&env);
        let _ = RegistryClient::new(&env, &registry(&env)).try_record_report_outcome(
            &env.current_contract_address(),
            &reporter,
            &false,
        );
        ReserveRetracted {
            sac,
            tier,
            reporter,
            as_of: report.as_of,
        }
        .publish(&env);
    }

    pub fn get_asset(env: Env, sac: Address) -> Option<AssetRecord> {
        read_persistent(&env, &DataKey::Asset(sac))
    }

    pub fn get_supply(env: Env, sac: Address) -> Option<SupplySnapshot> {
        read_persistent(&env, &DataKey::Supply(sac))
    }

    /// Register `new` as the successor of the deprecated asset `old`.
    pub fn alias_asset(env: Env, old: Address, new: Address) {
        admin(&env).require_auth();
        if old == new {
            panic_with_error!(&env, LedgerError::SelfAlias);
        }
        ensure_listed(&env, &old);
        ensure_listed(&env, &new);
        write_persistent(&env, &DataKey::Alias(old.clone()), &new);
        bump_instance(&env);
        AssetAliased { old, new }.publish(&env);
    }

    pub fn get_alias(env: Env, asset: Address) -> Option<Address> {
        read_persistent(&env, &DataKey::Alias(asset))
    }

    /// The freshest report at `tier` that still counts.
    pub fn get_report(env: Env, sac: Address, tier: Tier) -> Option<ReserveReport> {
        freshest_at(&env, &sac, tier)
    }

    /// Return every stored report that still counts.
    pub fn get_reports(env: Env, sac: Address) -> Vec<ReserveReport> {
        let registry_client = RegistryClient::new(&env, &registry(&env));
        let mut out = Vec::new(&env);
        for tier in Tier::ALL_DESC {
            for report in reports_at(&env, &sac, tier).iter() {
                if counts(&env, &registry_client, &sac, &report) {
                    out.push_back(report);
                }
            }
        }
        out
    }

    /// All live reports for `sac`, sorted by tier descending, capped at
    /// [`MAX_ALL_REPORTS`].
    pub fn get_all_reports(env: Env, sac: Address) -> Vec<ReserveReport> {
        let registry_client = RegistryClient::new(&env, &registry(&env));
        let now = env.ledger().timestamp();
        let mut out = Vec::new(&env);
        for tier in Tier::ALL_DESC {
            for report in reports_at(&env, &sac, tier).iter() {
                if now.saturating_sub(report.as_of) <= MAX_REPORT_AGE_SECS
                    && counts(&env, &registry_client, &sac, &report)
                {
                    out.push_back(report);
                    if out.len() >= MAX_ALL_REPORTS {
                        return out;
                    }
                }
            }
        }
        out
    }

    /// When `reporter` most recently posted a reserve figure for `asset`.
    pub fn reporter_last_post(env: Env, reporter: Address, asset: Address) -> Option<u64> {
        let mut last: Option<u64> = None;
        let mut note = |posted_at: u64| {
            if last.is_none_or(|seen| posted_at > seen) {
                last = Some(posted_at);
            }
        };
        for tier in Tier::ALL_DESC {
            if let Some(legacy) =
                read_persistent::<ReserveReport>(&env, &DataKey::Report(asset.clone(), tier))
            {
                if legacy.reporter == reporter {
                    note(legacy.posted_at);
                }
            }
            if let Some(report) = read_persistent::<ReserveReport>(
                &env,
                &DataKey::ReportBy(asset.clone(), tier, reporter.clone()),
            ) {
                note(report.posted_at);
            }
        }
        last
    }

    /// A page of the (asset, reporter) pairs a bootstrap walks.
    pub fn asset_reporter_pairs(
        env: Env,
        cursor: Option<u32>,
        limit: u32,
    ) -> Vec<(Address, Address)> {
        pair_page(&env, cursor.unwrap_or(0), limit.min(MAX_PAIRS_PER_CALL))
    }

    /// The ledger timestamp of the asset's most recent reserve post.
    pub fn last_updated(env: Env, asset: Address) -> Option<u64> {
        let resolved = read_persistent::<Address>(&env, &DataKey::Alias(asset.clone()))
            .unwrap_or_else(|| asset.clone());
        let key = DataKey::Asset(resolved.clone());
        if !env.storage().persistent().has(&key) {
            return None;
        }
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        let mut latest: Option<u64> = None;
        for tier in Tier::ALL_DESC {
            for report in reports_at(&env, &resolved, tier).iter() {
                latest = Some(match latest {
                    None => report.posted_at,
                    Some(seen) => seen.max(report.posted_at),
                });
            }
        }
        latest
    }

    /// One figure per (asset, reporter) pair across every listed asset.
    pub fn get_all_latest_reports(env: Env, cursor: Option<u32>, limit: u32) -> Vec<ReserveReport> {
        let mut out = Vec::new(&env);
        for (asset, reporter) in
            pair_page(&env, cursor.unwrap_or(0), limit.min(MAX_PAIRS_PER_CALL)).iter()
        {
            if let Some(report) = latest_for(&env, &asset, &reporter) {
                out.push_back(report);
            }
        }
        out
    }

    /// Latest supply against the freshest report at `min_tier` or stronger.
    pub fn coverage(env: Env, sac: Address, min_tier: Tier) -> Option<Coverage> {
        let resolved = read_persistent::<Address>(&env, &DataKey::Alias(sac.clone()))
            .unwrap_or_else(|| sac.clone());
        let supply = effective_supply(&env, &resolved)?;
        let report = best_report(&env, &resolved, min_tier)?;
        Some(coverage_of(&supply, &report))
    }

    /// True when the supply and report are at most `max_age` seconds old and
    /// coverage is at least `min_bps`.
    pub fn is_covered(env: Env, sac: Address, min_bps: u32, max_age: u64, min_tier: Tier) -> bool {
        match Self::coverage_status(env.clone(), sac, min_bps, max_age, min_tier) {
            CoverageStatus::Paused => panic_with_error!(&env, LedgerError::Paused),
            CoverageStatus::Covered(_) => true,
            CoverageStatus::Stale(_) | CoverageStatus::Uncovered => false,
        }
    }

    /// Evaluate currently retained figures at a historical ledger sequence.
    pub fn is_covered_at(
        env: Env,
        sac: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
        as_of_ledger: u32,
    ) -> bool {
        let current_ledger = env.ledger().sequence();
        if as_of_ledger > current_ledger {
            panic_with_error!(&env, LedgerError::FutureLedger);
        }
        if paused_flag(&env) {
            panic_with_error!(&env, LedgerError::Paused);
        }
        let effective_age = effective_max_age(&env, &sac, max_age);
        let resolved =
            read_persistent::<Address>(&env, &DataKey::Alias(sac.clone())).unwrap_or(sac);
        let supply = match posted_supply_at_ledger(&env, &resolved, as_of_ledger, false) {
            Some(supply) => supply,
            None => return false,
        };
        let report = match best_report_at_ledger(&env, &resolved, min_tier, as_of_ledger) {
            Some(report) => report,
            None => return false,
        };
        let elapsed = u64::from(current_ledger - as_of_ledger).saturating_mul(SECONDS_PER_LEDGER);
        let as_of_timestamp = env.ledger().timestamp().saturating_sub(elapsed);
        let age = as_of_timestamp
            .saturating_sub(supply.timestamp)
            .max(as_of_timestamp.saturating_sub(report.as_of));
        age <= effective_age && coverage_bps(report.amount, supply.amount) >= min_bps
    }

    /// Set the TTL grace window in ledgers. Zero disables it.
    pub fn set_ttl_grace(env: Env, grace_ledgers: u32) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::TtlGrace, &grace_ledgers);
        bump_instance(&env);
        TtlGraceUpdated { grace_ledgers }.publish(&env);
    }

    /// The current TTL grace window in ledgers.
    pub fn ttl_grace(env: Env) -> u32 {
        let grace = env
            .storage()
            .instance()
            .get(&DataKey::TtlGrace)
            .unwrap_or(0u32);
        if grace > 0 {
            bump_instance(&env);
        }
        grace
    }

    /// Coverage in basis points as the figures posted no later than
    /// `as_of_ledger` gave it.
    pub fn historical_coverage_bps(
        env: Env,
        asset: Address,
        max_age: u32,
        as_of_ledger: u32,
    ) -> Option<u128> {
        let current_ledger = env.ledger().sequence();
        if as_of_ledger > current_ledger {
            return None;
        }
        let resolved = read_persistent::<Address>(&env, &DataKey::Alias(asset.clone()))
            .unwrap_or_else(|| asset.clone());
        let supply = posted_supply_at_ledger(&env, &resolved, as_of_ledger, false)?;
        let report = best_report_at_ledger(&env, &resolved, Tier::Transcribed, as_of_ledger)?;
        let supply_posted =
            read_persistent::<u32>(&env, &DataKey::SupplyPostedLedger(resolved.clone()))
                .unwrap_or(current_ledger);
        let report_posted = read_persistent::<u32>(
            &env,
            &DataKey::ReportPostedLedger(resolved.clone(), report.tier, report.reporter.clone()),
        )
        .unwrap_or(current_ledger);
        if as_of_ledger.saturating_sub(supply_posted) > max_age
            || as_of_ledger.saturating_sub(report_posted) > max_age
        {
            return None;
        }
        Some(u128::from(coverage_bps(report.amount, supply.amount)))
    }

    /// The coverage `coverage` reported at ledger `as_of_ledger`.
    pub fn get_coverage_snapshot(env: Env, sac: Address, as_of_ledger: u32) -> Option<Coverage> {
        if as_of_ledger > env.ledger().sequence() {
            panic_with_error!(&env, LedgerError::FutureLedger);
        }
        let resolved = peek::<Address>(&env, &DataKey::Alias(sac.clone())).unwrap_or(sac);
        let supply = posted_supply_at_ledger(&env, &resolved, as_of_ledger, true)?;
        let report = best_report_as_of(&env, &resolved, Tier::Transcribed, as_of_ledger, true)?;
        Some(coverage_of(&supply, &report))
    }

    /// `coverage` with the reason attached, in one call.
    pub fn coverage_status(
        env: Env,
        sac: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
    ) -> CoverageStatus {
        if paused_flag(&env) {
            return CoverageStatus::Paused;
        }
        let effective_age = effective_max_age(&env, &sac, max_age);
        let coverage = match Self::coverage(env.clone(), sac, min_tier) {
            Some(c) => c,
            None => return CoverageStatus::Uncovered,
        };
        let now = env.ledger().timestamp();
        let age = now
            .saturating_sub(coverage.supply_timestamp)
            .max(now.saturating_sub(coverage.report_as_of));
        if age > effective_age {
            return CoverageStatus::Stale(StaleInfo {
                last_bps: coverage.bps,
                age_ledgers: (age / SECONDS_PER_LEDGER).min(u32::MAX as u64) as u32,
            });
        }
        if coverage.bps < min_bps {
            return CoverageStatus::Uncovered;
        }
        CoverageStatus::Covered(CoveredInfo { bps: coverage.bps })
    }

    /// Stop recording figures and answering `is_covered` during an incident.
    pub fn pause(env: Env) {
        let by = admin(&env);
        by.require_auth();
        env.storage().instance().set(&DataKey::Paused, &true);
        bump_instance(&env);
        Paused { by }.publish(&env);
    }

    /// Clear the incident switch.
    pub fn unpause(env: Env) {
        let by = admin(&env);
        by.require_auth();
        env.storage().instance().set(&DataKey::Paused, &false);
        bump_instance(&env);
        Unpaused { by }.publish(&env);
    }

    pub fn is_paused(env: Env) -> bool {
        paused_flag(&env)
    }

    /// Opt `sac` in to reading supply from `token.total_supply()`.
    pub fn enable_native_supply(env: Env, sac: Address, token: Address) {
        admin(&env).require_auth();
        ensure_listed(&env, &sac);
        write_persistent(&env, &DataKey::NativeSupply(sac.clone()), &token);
        bump_instance(&env);
        NativeSupplyEnabled { sac, token }.publish(&env);
    }

    /// The opted-in token, or `None` when the asset reads the snapshot.
    pub fn native_supply_token(env: Env, sac: Address) -> Option<Address> {
        native_token(&env, &sac)
    }

    /// The min(n, 50) most recently posted reports across all listed assets.
    pub fn get_recent_reports(env: Env, n: u32) -> Vec<RecentReport> {
        let cap = n.min(MAX_RECENT_REPORTS);
        let all: Vec<RecentReport> =
            read_persistent(&env, &DataKey::RecentReports).unwrap_or_else(|| Vec::new(&env));
        let len = all.len().min(cap);
        let mut out = Vec::new(&env);
        for i in 0..len {
            out.push_back(all.get(i).unwrap_or_else(|| unreachable!()));
        }
        out
    }

    /// Return up to `limit` coverage snapshots for `sac`, newest first.
    pub fn get_coverage_history(env: Env, sac: Address, limit: u32) -> Vec<CoverageSnapshot> {
        let head: u32 =
            read_persistent::<u32>(&env, &DataKey::HistoryHead(sac.clone())).unwrap_or(0);
        let count: u32 =
            read_persistent::<u32>(&env, &DataKey::HistoryCount(sac.clone())).unwrap_or(0);
        let take = limit.min(count).min(HISTORY_CAPACITY);
        let mut out = Vec::new(&env);
        for i in 0..take {
            let slot = head.wrapping_sub(i + 1) % HISTORY_CAPACITY;
            if let Some(snap) =
                read_persistent::<CoverageSnapshot>(&env, &DataKey::HistorySlot(sac.clone(), slot))
            {
                out.push_back(snap);
            }
        }
        out
    }

    /// The coverage of `sac` as basis points (`10_000 == 100 %`).
    pub fn coverage_bps(env: Env, sac: Address, max_age: u64) -> Option<u128> {
        let effective_age = effective_max_age(&env, &sac, max_age);
        let supply = read_persistent::<SupplySnapshot>(&env, &DataKey::Supply(sac.clone()))?;
        let report = best_report(&env, &sac, Tier::Transcribed)?;
        let now = env.ledger().timestamp();
        let fresh = |t: u64| now.saturating_sub(t) <= effective_age;
        if !fresh(supply.timestamp) || !fresh(report.as_of) {
            return None;
        }
        Some(coverage_bps(report.amount, supply.amount) as u128)
    }

    /// Freeze the report identified by `(sac, as_of)` for the dispute hold.
    pub fn dispute_report(env: Env, watcher: Address, sac: Address, as_of: u64) {
        watcher.require_auth();
        require_listed(&env, &sac);
        let role = RegistryClient::new(&env, &registry(&env)).role_of(&watcher);
        if role != Some(Role::Watcher) {
            panic_with_error!(&env, LedgerError::NotAWatcher);
        }
        let key = DataKey::Dispute(sac.clone(), as_of);
        if read_persistent::<DisputeRecord>(&env, &key).is_some() {
            panic_with_error!(&env, LedgerError::AlreadyDisputed);
        }
        let hold = dispute_hold_ledgers(&env);
        let hold_until_ledger = env.ledger().sequence().saturating_add(hold);
        let record = DisputeRecord {
            disputer: watcher.clone(),
            hold_until_ledger,
        };
        write_persistent(&env, &key, &record);
        bump_instance(&env);
        ReportDisputed {
            sac,
            as_of,
            disputer: watcher,
            hold_until_ledger,
        }
        .publish(&env);
    }

    /// The dispute record for `(sac, as_of)`, if one exists.
    pub fn get_dispute_status(env: Env, sac: Address, as_of: u64) -> Option<DisputeRecord> {
        read_persistent(&env, &DataKey::Dispute(sac, as_of))
    }

    /// Admin resolves a dispute early: removes the freeze.
    pub fn resolve_dispute(env: Env, sac: Address, as_of: u64) {
        admin(&env).require_auth();
        let key = DataKey::Dispute(sac.clone(), as_of);
        if read_persistent::<DisputeRecord>(&env, &key).is_none() {
            panic_with_error!(&env, LedgerError::DisputeNotFound);
        }
        env.storage().persistent().remove(&key);
        bump_instance(&env);
        DisputeResolved { sac, as_of }.publish(&env);
    }

    /// Set the number of ledgers a disputed report is frozen.
    pub fn set_dispute_hold(env: Env, n: u32) {
        admin(&env).require_auth();
        env.storage().instance().set(&DataKey::DisputeHold, &n);
        bump_instance(&env);
    }

    /// The current dispute hold period in ledgers.
    pub fn get_dispute_hold(env: Env) -> u32 {
        dispute_hold_ledgers(&env)
    }

    /// Return a compact authenticated attestation of `is_covered`.
    pub fn sign_coverage(
        env: Env,
        asset: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
    ) -> Bytes {
        let covered = Self::is_covered(env.clone(), asset.clone(), min_bps, max_age, min_tier);
        let ledger_contract = env.current_contract_address();
        let ledger_sequence = env.ledger().sequence();
        let ledger_timestamp = env.ledger().timestamp();
        encode_coverage_attestation(
            &env,
            &asset,
            &ledger_contract,
            min_bps,
            max_age,
            min_tier,
            covered,
            ledger_sequence,
            ledger_timestamp,
        )
    }

    /// Set the shortest `doc_uri` `post_reserve` accepts.
    pub fn set_min_doc_uri_len(env: Env, min_len: u32) {
        admin(&env).require_auth();
        if min_len > MAX_URI_LEN {
            panic_with_error!(&env, LedgerError::InvalidUri);
        }
        env.storage()
            .instance()
            .set(&DataKey::MinDocUriLen, &min_len);
        bump_instance(&env);
    }

    /// The shortest `doc_uri` `post_reserve` accepts, `0` when disabled.
    pub fn min_doc_uri_len(env: Env) -> u32 {
        configured_min_doc_uri_len(&env)
    }

    pub fn transfer_admin(env: Env, new_admin: Address) {
        admin(&env).require_auth();
        new_admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        bump_instance(&env);
        AdminTransferred { new_admin }.publish(&env);
    }

    /// Appoint, replace or clear the account that posts `IssuerSigned` reports
    /// for `sac`.
    pub fn set_issuer_delegate(env: Env, sac: Address, delegate: Option<Address>) {
        let asset = require_listed(&env, &sac);
        asset.issuer.require_auth();
        let key = DataKey::IssuerDelegate(sac.clone());
        match delegate {
            Some(delegate) => {
                write_persistent(&env, &key, &delegate);
                bump_instance(&env);
                IssuerDelegateSet { sac, delegate }.publish(&env);
            }
            None => {
                env.storage().persistent().remove(&key);
                bump_instance(&env);
                IssuerDelegateCleared { sac }.publish(&env);
            }
        }
    }

    /// The account the issuer of `sac` appointed to post for it, if any.
    pub fn get_issuer_delegate(env: Env, sac: Address) -> Option<Address> {
        read_persistent(&env, &DataKey::IssuerDelegate(sac))
    }

    /// Halt new reports for `sac`.
    pub fn freeze_asset(env: Env, sac: Address) {
        admin(&env).require_auth();
        require_listed(&env, &sac);
        write_persistent(&env, &DataKey::Frozen(sac.clone()), &true);
        bump_instance(&env);
        AssetFrozen { sac }.publish(&env);
    }

    /// Lift an asset freeze.
    pub fn unfreeze_asset(env: Env, sac: Address) {
        admin(&env).require_auth();
        require_listed(&env, &sac);
        env.storage()
            .persistent()
            .remove(&DataKey::Frozen(sac.clone()));
        bump_instance(&env);
        AssetUnfrozen { sac }.publish(&env);
    }

    /// Whether new reports for `sac` are halted.
    pub fn is_asset_frozen(env: Env, sac: Address) -> bool {
        read_persistent::<bool>(&env, &DataKey::Frozen(sac)).unwrap_or(false)
    }

    /// Override the global `max_age` seconds for `sac`.
    pub fn set_asset_coverage_window(env: Env, sac: Address, max_age_secs: u64) {
        admin(&env).require_auth();
        require_listed(&env, &sac);
        if max_age_secs == 0 {
            panic_with_error!(&env, LedgerError::InvalidCoverageWindow);
        }
        write_persistent(&env, &DataKey::CoverageWindow(sac.clone()), &max_age_secs);
        bump_instance(&env);
        AssetCoverageWindowSet { sac, max_age_secs }.publish(&env);
    }

    /// Clear the per-asset coverage window.
    pub fn clear_asset_coverage_window(env: Env, sac: Address) {
        admin(&env).require_auth();
        require_listed(&env, &sac);
        env.storage()
            .persistent()
            .remove(&DataKey::CoverageWindow(sac.clone()));
        bump_instance(&env);
        AssetCoverageWindowCleared { sac }.publish(&env);
    }

    /// The per-asset coverage window in seconds, if set.
    pub fn asset_coverage_window(env: Env, sac: Address) -> Option<u64> {
        configured_coverage_window(&env, &sac)
    }

    /// Propose a wasm hash for installation after the upgrade delay.
    pub fn propose_upgrade(env: Env, wasm_hash: BytesN<32>) {
        admin(&env).require_auth();
        let executable_at_ledger = env
            .ledger()
            .sequence()
            .saturating_add(UPGRADE_DELAY_LEDGERS);
        env.storage().instance().set(
            &DataKey::PendingUpgrade,
            &PendingUpgrade {
                wasm_hash: wasm_hash.clone(),
                executable_at_ledger,
            },
        );
        bump_instance(&env);
        UpgradeProposed {
            wasm_hash,
            executable_at_ledger,
        }
        .publish(&env);
    }

    /// Install the pending wasm once its delay has elapsed.
    pub fn execute_upgrade(env: Env) {
        admin(&env).require_auth();
        let proposed = match pending(&env) {
            Some(proposed) => proposed,
            None => panic_with_error!(&env, LedgerError::UpgradeNotProposed),
        };
        if env.ledger().sequence() < proposed.executable_at_ledger {
            panic_with_error!(&env, LedgerError::UpgradeDelayNotElapsed);
        }
        env.storage().instance().remove(&DataKey::PendingUpgrade);
        bump_instance(&env);
        UpgradeExecuted {
            wasm_hash: proposed.wasm_hash.clone(),
        }
        .publish(&env);
        env.deployer()
            .update_current_contract(ContractExecutable::Wasm(proposed.wasm_hash));
    }

    /// Cancel the pending upgrade.
    pub fn cancel_upgrade(env: Env) {
        admin(&env).require_auth();
        let proposed = match pending(&env) {
            Some(proposed) => proposed,
            None => panic_with_error!(&env, LedgerError::UpgradeNotProposed),
        };
        env.storage().instance().remove(&DataKey::PendingUpgrade);
        bump_instance(&env);
        UpgradeCancelled {
            wasm_hash: proposed.wasm_hash,
        }
        .publish(&env);
    }

    /// Return the pending upgrade, if any.
    pub fn pending_upgrade(env: Env) -> Option<PendingUpgrade> {
        let proposed = pending(&env);
        if proposed.is_some() {
            bump_instance(&env);
        }
        proposed
    }

    /// The contract version, raised on every behavioural change.
    pub fn version(_env: Env) -> u32 {
        VERSION
    }
}

#[cfg(test)]
mod test;
