//! Coverage ledger: records circulating-supply snapshots and reserve reports
//! for Stellar-issued assets, and answers "is this asset covered?" for any
//! contract that asks.
//!
//! Read-only entry points live in [`views`]. Shared validation rules live in
//! the `plimsoll-validation` crate.
#![no_std]

mod pagination;

use plimsoll_types::PROTOCOL_VERSION;
use plimsoll_types::{
    coverage_bps as compute_bps, Coverage, CoverageSnapshot, PendingUpgrade, RegistryClient,
    ReportPost, ReserveReport, Role, SupplySnapshot, SupplyTokenClient, Tier, DAY_IN_LEDGERS,
    INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD, MAX_PLAUSIBLE_BPS, MIN_PLAUSIBLE_BPS,
    PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD, UPGRADE_DELAY_LEDGERS,
};
use plimsoll_validation::{
    validate_doc_uri, validate_non_negative_amount, validate_timestamp, ValidationError,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token, Address, BytesN, ContractExecutable, Env, Executable, String, Symbol,
    Vec,
};
use soroban_sdk::{Map, TryFromVal, Val};

mod views;

const MAX_URI_LEN: u32 = 256;
/// Longest SAC name: 12-char code + ':' + 56-char G-address.
const MAX_SAC_NAME_LEN: usize = 69;
const STRKEY_LEN: usize = 56;
const MAX_CODE_LEN: usize = 12;

/// Most reporters whose figures one asset keeps at one tier. Bounds what
/// `coverage` reads, and so what every `is_covered` caller pays.
pub const MAX_REPORTERS_PER_TIER: u32 = 4;
/// At Stellar's usual five-second ledger cadence, bounds supply snapshots to
/// approximately one hour of age.
pub const MAX_SUPPLY_LEDGER_AGE: u32 = 720;
/// Most asset-reporter pairs one `asset_reporter_pairs` call returns.
pub const MAX_PAIRS_PER_CALL: u32 = 50;
/// Maximum number of live reports returned by `get_all_reports`.
pub const MAX_ALL_REPORTS: u32 = 20;
/// Maximum report age in seconds for `get_all_reports`.
pub const MAX_REPORT_AGE_SECS: u64 = 90 * 86_400;
/// Maximum coverage snapshots kept per asset in the history ring buffer.
pub const HISTORY_CAPACITY: u32 = 10;
/// Largest N accepted by `get_recent_reports`.
pub const MAX_RECENT_REPORTS: u32 = 50;
/// Default number of ledgers a disputed report is frozen.
pub const DEFAULT_DISPUTE_HOLD_LEDGERS: u32 = DAY_IN_LEDGERS;
/// Shortest `doc_uri` accepted until an admin sets `MinDocUriLen`.
pub const DEFAULT_MIN_DOC_URI_LEN: u32 = 10;
/// Seconds after posting during which a reporter may amend their own report.
pub const REPORT_AMENDMENT_WINDOW_SECS: u64 = 3_600;

/// A single entry in the cross-asset recent-reports index.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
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

/// Contract version. Increment on every behavioural change.
const VERSION: u32 = 1;

contractmeta!(key = "description", val = "Plimsoll Coverage Ledger");
contractmeta!(
    key = "repository",
    val = "https://github.com/plimsoll-protocol/plimsoll-contracts"
);

/// Coverage queries accept any window until the admin sets a floor. Zero
/// means no floor, so an unconfigured ledger behaves as before.
pub const DEFAULT_MIN_COVERAGE_WINDOW: u64 = 0;

/// A bundle of related assets judged under one shared coverage policy, so a
/// consumer can ask "is this basket backed?" in a single call instead of
/// querying each member and combining the answers itself.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetGroup {
    pub group: Symbol,
    pub min_bps: u32,
    pub max_age: u64,
    pub min_tier: Tier,
    pub members: Vec<Address>,
}

#[contracttype]
#[derive(Clone)]
pub(crate) enum DataKey {
    Admin,
    Registry,
    PendingUpgrade,
    TtlGrace,
    /// Ceiling on the coverage a new report may claim, in basis points.
    /// Absent means `DEFAULT_MAX_COVERAGE_BPS`.
    MaxCoverageBps,
    Asset(Address),
    Supply(Address),
    Report(Address, Tier),
    ReportBy(Address, Tier, Address),
    Reporters(Address, Tier),
    IssuerDelegate(Address),
    /// The N most recently posted reports across all assets.
    RecentReports,
    Dispute(Address, u64),
    DisputeHold,
    /// One slot in the coverage-history ring buffer for `sac`.
    HistorySlot(Address, u32),
    /// Next write index for `sac`'s history ring buffer.
    HistoryHead(Address),
    /// Number of entries in `sac`'s ring buffer.
    HistoryCount(Address),
    /// Incident switch. Absent means not paused.
    Paused,
    NativeSupply(Address),
    /// Maps a deprecated asset SAC to its successor SAC (at most one hop).
    Alias(Address),
    Assets,
    SupplyPostedLedger(Address),
    ReportPostedLedger(Address, Tier, Address),
    /// Shortest `doc_uri` `post_reserve` accepts.
    MinDocUriLen,
    /// The `as_of` values of every active dispute for one asset, so delisting
    /// can remove each `Dispute(sac, as_of)` entry.
    AssetDisputes(Address),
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
    /// Kept for the append-only numbering: supply posters must meet the
    /// registry's minimum XLM balance.
    InsufficientStake = 16,
    SelfAlias = 17,
    Paused = 18,
    LedgerTooOld = 19,
    NoReportToRetract = 20,
    TooManyReportersPerAsset = 21,
    UriTooShort = 22,
    NotAWatcher = 23,
    AlreadyDisputed = 24,
    DisputeNotFound = 25,
    NoReportToAmend = 26,
    AmendmentWindowExpired = 27,
    EmptyBatch = 28,
    ReporterOnProbation = 29,
}

/// One place where validation failures become ledger errors.
pub(crate) fn check<T>(env: &Env, result: Result<T, ValidationError>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic_with_error!(env, ledger_error(error)),
    }
}

fn ledger_error(error: ValidationError) -> LedgerError {
    match error {
        ValidationError::InvalidName => LedgerError::InvalidUri,
        ValidationError::InvalidUri => LedgerError::InvalidUri,
        ValidationError::UriTooShort => LedgerError::UriTooShort,
        ValidationError::InvalidAmount => LedgerError::InvalidAmount,
        ValidationError::InvalidStakeAmount => LedgerError::InvalidAmount,
        ValidationError::FutureTimestamp => LedgerError::FutureTimestamp,
        ValidationError::InvalidMetadata => LedgerError::InvalidUri,
    }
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

/// A reserve figure restated by delta: `amount_after` is the full figure
/// now stored (also carried by the `reserve_posted` event in the same
/// transaction); `delta` is the signed change the reporter submitted.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveDeltaPosted {
    #[topic]
    pub sac: Address,
    #[topic]
    pub tier: Tier,
    pub delta: i128,
    pub amount_after: i128,
    pub reporter: Address,
    pub as_of: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveAmended {
    #[topic]
    pub sac: Address,
    #[topic]
    pub tier: Tier,
    pub amount: i128,
    pub previous_amount: i128,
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
pub struct AssetGroupCreated {
    #[topic]
    pub group: Symbol,
    pub min_bps: u32,
    pub max_age: u64,
    pub min_tier: Tier,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetGroupMemberAdded {
    #[topic]
    pub group: Symbol,
    #[topic]
    pub sac: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetGroupMemberRemoved {
    #[topic]
    pub group: Symbol,
    #[topic]
    pub sac: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetGroupDissolved {
    #[topic]
    pub group: Symbol,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MinCoverageWindowUpdated {
    pub min_max_age: u64,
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

#[contract]
pub struct CoverageLedger;

pub(crate) fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| unreachable!("admin is set in the constructor"))
}

pub(crate) fn registry(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Registry)
        .unwrap_or_else(|| unreachable!("registry is set in the constructor"))
}

pub(crate) fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn resolve_alias_chain(env: &Env, sac: &Address, max_depth: u32) -> Result<Address, LedgerError> {
    let mut current = sac.clone();
    let mut visited: Vec<Address> = Vec::new(env);
    for _ in 0..max_depth {
        let alias = read_persistent::<Address>(env, &DataKey::Alias(current.clone()));
        match alias {
            Some(a) => {
                // Check for cycle: if the alias points to an already-visited address
                if visited.contains(&a) || a == current {
                    return Err(LedgerError::AliasCycle);
                }
                visited.push_back(current.clone());
                current = a;
            }
            None => {
                // No alias found: we've reached the canonical asset
                return Ok(current);
            }
        }
    }
    // Exceeded max depth without resolving to a canonical asset
    Err(LedgerError::AliasMaxDepthExceeded)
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

pub(crate) fn paused_flag(env: &Env) -> bool {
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

pub(crate) fn read_persistent<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(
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

/// Decode a stored report. A report stored before `protocol_version` existed
/// has no such key, and the derived decoder traps on a missing field, so the
/// key is filled in with `0` first.
fn decode_report(env: &Env, mut stored: Map<Symbol, Val>) -> ReserveReport {
    let version = Symbol::new(env, "protocol_version");
    if !stored.contains_key(version.clone()) {
        stored.set(version, 0u32.into());
    }
    ReserveReport::try_from_val(env, &stored.to_val())
        .unwrap_or_else(|_| unreachable!("only reports are stored under report keys"))
}

/// [`read_persistent`] for a report key. Every report read goes through here,
/// so that reports of any age decode.
fn read_report(env: &Env, key: &DataKey) -> Option<ReserveReport> {
    read_persistent(env, key).map(|stored| decode_report(env, stored))
}

/// [`read_or_peek`] for a report key.
fn read_or_peek_report(env: &Env, key: &DataKey, peek_only: bool) -> Option<ReserveReport> {
    read_or_peek(env, key, peek_only).map(|stored| decode_report(env, stored))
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

/// Read a persistent entry without extending its TTL.
pub(crate) fn peek<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(
    env: &Env,
    key: &DataKey,
) -> Option<V> {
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

fn require_listed(env: &Env, sac: &Address) -> plimsoll_types::AssetRecord {
    match read_persistent::<plimsoll_types::AssetRecord>(env, &DataKey::Asset(sac.clone())) {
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

pub(crate) fn reporters(env: &Env, sac: &Address, tier: Tier) -> Vec<Address> {
    read_persistent(env, &DataKey::Reporters(sac.clone(), tier)).unwrap_or_else(|| Vec::new(env))
}

pub(crate) fn assets(env: &Env) -> Vec<Address> {
    read_persistent(env, &DataKey::Assets).unwrap_or_else(|| Vec::new(env))
}

pub(crate) fn gather_reports_at(
    env: &Env,
    sac: &Address,
    tier: Tier,
    peek_only: bool,
) -> Vec<ReserveReport> {
    let mut out = Vec::new(env);
    let legacy_key = DataKey::Report(sac.clone(), tier);
    if let Some(legacy) = read_or_peek_report(env, &legacy_key, peek_only) {
        out.push_back(legacy);
    }
    let index_key = DataKey::Reporters(sac.clone(), tier);
    let stored: Option<Vec<Address>> = read_or_peek(env, &index_key, peek_only);
    let index = stored.unwrap_or_else(|| Vec::new(env));
    for reporter in index.iter() {
        let report_key = DataKey::ReportBy(sac.clone(), tier, reporter);
        if let Some(report) = read_or_peek_report(env, &report_key, peek_only) {
            out.push_back(report);
        }
    }
    out
}

fn reports_at(env: &Env, sac: &Address, tier: Tier) -> Vec<ReserveReport> {
    gather_reports_at(env, sac, tier, false)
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
    if let Some(legacy) = read_report(env, &legacy_key) {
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

fn speaks_for_issuer(env: &Env, sac: &Address, issuer: &Address, reporter: &Address) -> bool {
    reporter == issuer
        || read_persistent::<Address>(env, &DataKey::IssuerDelegate(sac.clone()))
            .is_some_and(|delegate| delegate == *reporter)
}

#[derive(Clone, Copy)]
pub(crate) struct SupplyFigure {
    pub(crate) amount: i128,
    pub(crate) ledger: u32,
    pub(crate) timestamp: u64,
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

pub(crate) fn effective_supply(env: &Env, sac: &Address) -> Option<SupplyFigure> {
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

pub(crate) fn posted_supply_at_ledger(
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

fn counts_for_tier(registry: &RegistryClient, tier: Tier, reporter: &Address) -> bool {
    let needed = match tier {
        Tier::IssuerSigned => return true,
        Tier::AuditorSigned => Role::Auditor,
        Tier::Transcribed => Role::Transcriber,
    };
    registry.role_of(reporter) == Some(needed)
}

pub(crate) fn coverage_of(supply: &SupplyFigure, report: &ReserveReport) -> Coverage {
    Coverage {
        bps: compute_bps(report.amount, supply.amount),
        supply: supply.amount,
        reserves: report.amount,
        tier: report.tier,
        supply_ledger: supply.ledger,
        supply_timestamp: supply.timestamp,
        report_as_of: report.as_of,
    }
}

fn configured_min_doc_uri_len(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::MinDocUriLen)
        .unwrap_or(DEFAULT_MIN_DOC_URI_LEN)
}

pub(crate) fn counts_public(env: &Env, sac: &Address, report: &ReserveReport) -> bool {
    let registry = RegistryClient::new(env, &registry(env));
    counts(env, &registry, sac, report)
}

fn counts(env: &Env, registry: &RegistryClient, sac: &Address, report: &ReserveReport) -> bool {
    match report.tier {
        Tier::IssuerSigned => {
            read_persistent::<plimsoll_types::AssetRecord>(env, &DataKey::Asset(sac.clone()))
                .is_some_and(|asset| speaks_for_issuer(env, sac, &asset.issuer, &report.reporter))
        }
        Tier::AuditorSigned => registry.role_of(&report.reporter) == Some(Role::Auditor),
        Tier::Transcribed => registry.role_of(&report.reporter) == Some(Role::Transcriber),
    }
}

fn is_disputed(env: &Env, sac: &Address, report: &ReserveReport) -> bool {
    let key = DataKey::Dispute(sac.clone(), report.as_of);
    peek::<DisputeRecord>(env, &key).is_some()
}

/// The freshest report in `candidates` that still counts and is not disputed.
///
/// The tier authorization (`counts`) is resolved lazily: the registry is asked
/// only about the candidate that would win, and only again when that one no
/// longer counts. A fresh issuer-signed report therefore costs no cross-contract
/// call, and a revoked reporter costs one.
pub(crate) fn pick_counting(
    env: &Env,
    sac: &Address,
    candidates: Vec<ReserveReport>,
) -> Option<ReserveReport> {
    let registry = RegistryClient::new(env, &registry(env));
    let mut skip: Vec<bool> = Vec::new(env);
    for _ in 0..candidates.len() {
        skip.push_back(false);
    }
    loop {
        let mut best_i: Option<u32> = None;
        for i in 0..candidates.len() {
            if skip.get(i).unwrap_or(false) {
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
        skip.set(i, true);
    }
}

pub(crate) fn best_report(env: &Env, sac: &Address, min_tier: Tier) -> Option<ReserveReport> {
    let mut candidates = Vec::new(env);
    for tier in Tier::ALL_DESC {
        if tier >= min_tier {
            candidates.append(&reports_at(env, sac, tier));
        }
    }
    pick_counting(env, sac, candidates)
}

pub(crate) fn best_report_as_of(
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
        let keep =
            env.storage().persistent().has(&key) && counts_for_tier(registry, tier, &reporter);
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

fn reclaim_asset(env: &Env, registry: &RegistryClient, sac: &Address) {
    for tier in Tier::ALL_DESC {
        let index = reporters(env, sac, tier);
        let kept = reclaim_slots(env, registry, sac, tier, &index);
        if kept.len() != index.len() {
            write_persistent(env, &DataKey::Reporters(sac.clone(), tier), &kept);
        }
    }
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

/// Replace any entry in the recent-reports ring that holds the previous
/// version of `amended`, so the cross-asset feed shows the corrected figure.
fn replace_recent_report(env: &Env, sac: &Address, amended: &ReserveReport) {
    let key = DataKey::RecentReports;
    let existing: Vec<RecentReport> = match read_persistent(env, &key) {
        Some(existing) => existing,
        None => return,
    };
    let mut updated = Vec::new(env);
    for item in existing.iter() {
        if &item.sac == sac
            && item.report.reporter == amended.reporter
            && item.report.tier == amended.tier
            && item.report.as_of == amended.as_of
        {
            updated.push_back(RecentReport {
                sac: item.sac.clone(),
                report: amended.clone(),
            });
        } else {
            updated.push_back(item);
        }
    }
    write_persistent(env, &key, &updated);
}

/// Record `as_of` in the asset's dispute index so `batch_delist` can remove
/// every `Dispute(sac, as_of)` entry without enumerating storage.
fn index_dispute(env: &Env, sac: &Address, as_of: u64) {
    let key = DataKey::AssetDisputes(sac.clone());
    let mut list: Vec<u64> = read_persistent(env, &key).unwrap_or_else(|| Vec::new(env));
    if !list.contains(as_of) {
        list.push_back(as_of);
        write_persistent(env, &key, &list);
    }
}

fn unindex_dispute(env: &Env, sac: &Address, as_of: u64) {
    let key = DataKey::AssetDisputes(sac.clone());
    let mut list = match read_persistent::<Vec<u64>>(env, &key) {
        Some(list) => list,
        None => return,
    };
    if let Some(position) = list.first_index_of(as_of) {
        list.remove(position);
    }
    if list.is_empty() {
        env.storage().persistent().remove(&key);
    } else {
        write_persistent(env, &key, &list);
    }
}

/// Probationary reporters may not post reserve reports until the registry's
/// probation period has elapsed. Issuer-signed reports are exempt because the
/// issuer is not a registry reporter.
fn ensure_not_on_probation(env: &Env, reporter: &Address, tier: Tier) -> Result<(), LedgerError> {
    if tier == Tier::IssuerSigned {
        return Ok(());
    }
    if RegistryClient::new(env, &registry(env)).is_on_probation(reporter) {
        return Err(LedgerError::ReporterOnProbation);
    }
    Ok(())
}

pub(crate) fn history_push(env: &Env, sac: &Address, snapshot: CoverageSnapshot) {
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

fn resolve_tier(
    env: &Env,
    asset: &plimsoll_types::AssetRecord,
    reporter: &Address,
) -> Result<Tier, LedgerError> {
    if speaks_for_issuer(env, &asset.sac, &asset.issuer, reporter) {
        return Ok(Tier::IssuerSigned);
    }
    match RegistryClient::new(env, &registry(env)).role_of(reporter) {
        Some(Role::Auditor) => Ok(Tier::AuditorSigned),
        Some(Role::Transcriber) => Ok(Tier::Transcribed),
        _ => Err(LedgerError::NotReporter),
    }
}

fn validate_post_reserve(
    env: &Env,
    reporter: &Address,
    sac: &Address,
    amount: i128,
    as_of: u64,
    doc_hash: &BytesN<32>,
    doc_uri: &String,
) -> Result<Tier, LedgerError> {
    if paused_flag(env) {
        return Err(LedgerError::Paused);
    }
    let asset = match peek::<plimsoll_types::AssetRecord>(env, &DataKey::Asset(sac.clone())) {
        Some(asset) => asset,
        None => return Err(LedgerError::AssetNotListed),
    };
    let tier = resolve_tier(env, &asset, reporter)?;
    ensure_not_on_probation(env, reporter, tier)?;
    validate_non_negative_amount(amount).map_err(ledger_error)?;
    validate_doc_uri(doc_uri, 0).map_err(ledger_error)?;
    if doc_uri.len() < configured_min_doc_uri_len(env) {
        return Err(LedgerError::UriTooShort);
    }
    validate_timestamp(as_of, env.ledger().timestamp()).map_err(ledger_error)?;
    if amount != 0 {
        if let Some(supply) = peek::<SupplySnapshot>(env, &DataKey::Supply(sac.clone())) {
            if supply.amount > 0 {
                let bps = compute_bps(amount, supply.amount);
                if !(MIN_PLAUSIBLE_BPS..=MAX_PLAUSIBLE_BPS).contains(&bps) {
                    return Err(LedgerError::ImplausibleAmount);
                }
            }
        }
    }
    let legacy = peek::<ReserveReport>(env, &DataKey::Report(sac.clone(), tier));
    let report_key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
    if let Some(previous) = peek::<ReserveReport>(env, &report_key) {
        if as_of <= previous.as_of {
            return Err(LedgerError::StaleReport);
        }
    } else if let Some(previous) = legacy.as_ref() {
        if &previous.reporter == reporter && as_of <= previous.as_of {
            return Err(LedgerError::StaleReport);
        }
    }
    let index = reporters(env, sac, tier);
    if !index.contains(reporter) && index.len() >= MAX_REPORTERS_PER_TIER {
        let registry = RegistryClient::new(env, &registry(env));
        let mut active = 0u32;
        for indexed in index.iter() {
            let report = match legacy.as_ref() {
                Some(previous) if previous.reporter == indexed => Some(previous.clone()),
                _ => peek::<ReserveReport>(
                    env,
                    &DataKey::ReportBy(sac.clone(), tier, indexed.clone()),
                ),
            };
            if report
                .as_ref()
                .is_some_and(|report| counts_for_tier(&registry, tier, &report.reporter))
            {
                active = active.saturating_add(1);
            }
        }
        if active >= MAX_REPORTERS_PER_TIER {
            return Err(LedgerError::TooManyReporters);
        }
    }
    Ok(tier)
}

fn post_reserve_inner(
    env: &Env,
    reporter: &Address,
    sac: Address,
    amount: i128,
    as_of: u64,
    doc_hash: BytesN<32>,
    doc_uri: String,
) -> Tier {
    require_not_paused(env);
    let asset = require_listed(env, &sac);
    let tier = match resolve_tier(env, &asset, reporter) {
        Ok(tier) => tier,
        Err(error) => panic_with_error!(env, error),
    };
    match ensure_not_on_probation(env, reporter, tier) {
        Ok(()) => {}
        Err(error) => panic_with_error!(env, error),
    }
    check(
        env,
        validate_non_negative_amount(amount)
            .and_then(|_| validate_doc_uri(&doc_uri, configured_min_doc_uri_len(env))),
    );
    check(env, validate_timestamp(as_of, env.ledger().timestamp()));
    if amount != 0 {
        if let Some(supply) = peek::<SupplySnapshot>(env, &DataKey::Supply(sac.clone())) {
            if supply.amount > 0 {
                let bps = compute_bps(amount, supply.amount);
                if !(MIN_PLAUSIBLE_BPS..=MAX_PLAUSIBLE_BPS).contains(&bps) {
                    panic_with_error!(env, LedgerError::ImplausibleAmount);
                }
            }
        }
    }
    migrate_legacy(env, &sac, tier);
    let key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
    let mut index = reporters(env, &sac, tier);
    if let Some(previous) = peek::<ReserveReport>(env, &key) {
        if as_of <= previous.as_of {
            panic_with_error!(env, LedgerError::StaleReport);
        }
    }
    if !index.contains(reporter) {
        let registry_client = RegistryClient::new(env, &registry(env));
        if index.len() >= MAX_REPORTERS_PER_TIER {
            index = reclaim_slots(env, &registry_client, &sac, tier, &index);
        }
        if index.len() >= MAX_REPORTERS_PER_TIER {
            panic_with_error!(env, LedgerError::TooManyReporters);
        }
        let mut asset_reps = asset_reporters(env, &sac);
        if !asset_reps.contains(reporter) {
            let max = registry_client.max_reporters();
            if asset_reps.len() >= max {
                reclaim_asset(env, &registry_client, &sac);
                asset_reps = asset_reporters(env, &sac);
            }
            if asset_reps.len() >= max {
                panic_with_error!(env, LedgerError::TooManyReportersPerAsset);
            }
        }
        index.push_back(reporter.clone());
        write_persistent(env, &DataKey::Reporters(sac.clone(), tier), &index);
    }
    let now = env.ledger().timestamp();
    let report = ReserveReport {
        amount,
        as_of,
        posted_at: now,
        tier,
        reporter: reporter.clone(),
        doc_hash: doc_hash.clone(),
        doc_uri: doc_uri.clone(),
    };
    write_persistent(env, &key, &report);
    push_recent_report(
        env,
        RecentReport {
            sac: sac.clone(),
            report: report.clone(),
        },
    );
    let sequence = env.ledger().sequence();
    write_persistent(
        env,
        &DataKey::ReportPostedLedger(sac.clone(), tier, reporter.clone()),
        &sequence,
    );
    bump_instance(env);
    let _ = RegistryClient::new(env, &registry(env)).try_record_report_outcome(
        &env.current_contract_address(),
        reporter,
        &true,
    );
    ReservePosted {
        sac: sac.clone(),
        tier,
        amount,
        as_of,
        reporter: reporter.clone(),
        doc_hash,
        doc_uri,
    }
    .publish(env);
    if let Some(sup) = peek::<SupplySnapshot>(env, &DataKey::Supply(sac.clone())) {
        if let Some(best) = best_report(env, &sac, Tier::Transcribed) {
            history_push(
                env,
                &sac,
                CoverageSnapshot {
                    bps: compute_bps(best.amount, sup.amount),
                    supply: sup.amount,
                    reserves: best.amount,
                    tier: best.tier,
                    ledger: sequence,
                    timestamp: now,
                },
            );
        }
    }
    tier
}

pub(crate) fn alias_target(env: &Env, asset: &Address, peek_only: bool) -> Address {
    read_or_peek::<Address>(env, &DataKey::Alias(asset.clone()), peek_only)
        .unwrap_or_else(|| asset.clone())
}

/// The body of `post_reserve` without its auth check, so
/// `post_reserve_delta` can reuse every validation and write after doing
/// its own `require_auth` once. Callers must authorise `reporter` first.
fn post_reserve_inner(
    env: &Env,
    reporter: Address,
    sac: Address,
    amount: i128,
    as_of: u64,
    doc_hash: BytesN<32>,
    doc_uri: String,
) -> Tier {
    require_not_paused(env);
    let tier = match check_figure_and_tier(env, &reporter, &sac, amount, as_of, &doc_hash, &doc_uri)
    {
        Ok(tier) => tier,
        Err(error) => panic_with_error!(env, error),
    };
    // A placeholder is not a source document. The floor is admin-settable
    // because the length that carries information depends on the scheme
    // a reporter uses (`ipfs://` needs fewer bytes than `https://`).
    if doc_uri.len() < configured_min_doc_uri_len(env) {
        panic_with_error!(env, LedgerError::UriTooShort);
    }
    let now = env.ledger().timestamp();

    migrate_legacy(env, &sac, tier);
    let key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
    let mut index = reporters(env, &sac, tier);
    if !index.contains(&reporter) {
        let registry_client = RegistryClient::new(env, &registry(env));
        if index.len() >= MAX_REPORTERS_PER_TIER {
            index = reclaim_slots(env, &registry_client, &sac, tier, &index);
        }
        if index.len() >= MAX_REPORTERS_PER_TIER {
            panic_with_error!(env, LedgerError::TooManyReporters);
        }
        // The registry's cap on how many reporters one asset may hold. A
        // reporter who already speaks for this asset at another tier keeps
        // their slot: the cap counts reporters, not entries.
        let mut asset = asset_reporters(env, &sac);
        if !asset.contains(&reporter) {
            let max = registry_client.max_reporters();
            if asset.len() >= max {
                reclaim_asset(env, &registry_client, &sac);
                asset = asset_reporters(env, &sac);
            }
            if asset.len() >= max {
                panic_with_error!(env, LedgerError::TooManyReportersPerAsset);
            }
        }
        index.push_back(reporter.clone());
        write_persistent(env, &DataKey::Reporters(sac.clone(), tier), &index);
    }
    let report = ReserveReport {
        amount,
        as_of,
        posted_at: now,
        tier,
        reporter: reporter.clone(),
        doc_hash: doc_hash.clone(),
        doc_uri: doc_uri.clone(),
        protocol_version: PROTOCOL_VERSION,
    };
    write_persistent(env, &key, &report);
    // Stamp the post time only while the limit is on, so a deployment that
    // leaves it at zero writes no extra entry per report.
    if report_rate_limit_seconds(env) > 0 {
        write_persistent(
            env,
            &DataKey::LastReportAt(reporter.clone(), sac.clone()),
            &now,
        );
    }
    push_recent_report(
        env,
        RecentReport {
            sac: sac.clone(),
            report: report.clone(),
        },
    );
    write_persistent(
        env,
        &DataKey::ReportPostedLedger(sac.clone(), tier, reporter.clone()),
        &env.ledger().sequence(),
    );
    bump_instance(env);
    ReservePosted {
        sac: sac.clone(),
        tier,
        amount,
        as_of,
        reporter,
        doc_hash,
        doc_uri,
    }
    .publish(env);
    // Notified here rather than in `post_reserve`, so a figure arriving through
    // `post_reserve_delta` or a `post_reserves` batch reaches the hook too.
    notify_coverage_hook(env, &sac);
    tier
}

#[contractimpl]
impl CoverageLedger {
    pub fn __constructor(env: Env, admin: Address, registry: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Registry, &registry);
        bump_instance(&env);
    }

    /// List a Stellar-issued asset by its Stellar Asset Contract address.
    pub fn list_asset(env: Env, sac: Address) -> plimsoll_types::AssetRecord {
        Self::list_asset_with_display_name(env, sac, None)
    }

    /// List an asset and record an optional admin-chosen display name.
    pub fn list_asset_with_display_name(
        env: Env,
        sac: Address,
        display_name: Option<Symbol>,
    ) -> plimsoll_types::AssetRecord {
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
        let record = plimsoll_types::AssetRecord {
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

    /// Remove multiple listed assets in a single transaction, together with
    /// every per-asset entry the ledger keeps for them.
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
                .remove(&DataKey::SupplyPostedLedger(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::NativeSupply(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::Alias(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::IssuerDelegate(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::HistoryHead(sac.clone()));
            env.storage()
                .persistent()
                .remove(&DataKey::HistoryCount(sac.clone()));
            for slot in 0..HISTORY_CAPACITY {
                env.storage()
                    .persistent()
                    .remove(&DataKey::HistorySlot(sac.clone(), slot));
            }
            let disputes_key = DataKey::AssetDisputes(sac.clone());
            if let Some(disputes) = env.storage().persistent().get::<_, Vec<u64>>(&disputes_key) {
                for as_of in disputes.iter() {
                    env.storage()
                        .persistent()
                        .remove(&DataKey::Dispute(sac.clone(), as_of));
                }
                env.storage().persistent().remove(&disputes_key);
            }
            for tier in Tier::ALL_DESC {
                env.storage()
                    .persistent()
                    .remove(&DataKey::Report(sac.clone(), tier));
                let reporters_key = DataKey::Reporters(sac.clone(), tier);
                if let Some(index) = env
                    .storage()
                    .persistent()
                    .get::<_, Vec<Address>>(&reporters_key)
                {
                    for reporter in index.iter() {
                        env.storage().persistent().remove(&DataKey::ReportBy(
                            sac.clone(),
                            tier,
                            reporter.clone(),
                        ));
                        env.storage()
                            .persistent()
                            .remove(&DataKey::ReportPostedLedger(sac.clone(), tier, reporter));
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
            let recent_key = DataKey::RecentReports;
            if let Some(recent) = env
                .storage()
                .persistent()
                .get::<_, Vec<RecentReport>>(&recent_key)
            {
                let mut kept = Vec::new(&env);
                for entry in recent.iter() {
                    if env
                        .storage()
                        .persistent()
                        .has(&DataKey::Asset(entry.sac.clone()))
                    {
                        kept.push_back(entry);
                    }
                }
                if kept.is_empty() {
                    env.storage().persistent().remove(&recent_key);
                } else {
                    write_persistent(&env, &recent_key, &kept);
                }
            }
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
        let role = RegistryClient::new(&env, &registry(&env)).role_of(&poster);
        if role != Some(Role::SupplyPoster) {
            panic_with_error!(&env, LedgerError::NotSupplyPoster);
        }
        require_listed(&env, &sac);
        if !RegistryClient::new(&env, &registry(&env)).has_minimum_stake(&poster) {
            panic_with_error!(&env, LedgerError::InsufficientStake);
        }
        check(&env, validate_non_negative_amount(amount));
        let current_ledger = env.ledger().sequence();
        if ledger > current_ledger {
            panic_with_error!(&env, LedgerError::FutureLedger);
        }
        if current_ledger - ledger > MAX_SUPPLY_LEDGER_AGE {
            panic_with_error!(&env, LedgerError::LedgerTooOld);
        }
        let key = DataKey::Supply(sac.clone());
        if let Some(previous) = peek::<SupplySnapshot>(&env, &key) {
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
        if let Some(best) = best_report(&env, &sac, Tier::Transcribed) {
            history_push(
                &env,
                &sac,
                CoverageSnapshot {
                    bps: compute_bps(best.amount, snapshot.amount),
                    supply: snapshot.amount,
                    reserves: best.amount,
                    tier: best.tier,
                    ledger: current_ledger,
                    timestamp: env.ledger().timestamp(),
                },
            );
        }
    }

    /// Pre-flight for a full `post_reserve` call.
    pub fn can_post_report(
        env: Env,
        reporter: Address,
        sac: Address,
        amount: i128,
        as_of: u64,
        doc_hash: BytesN<32>,
        doc_uri: String,
    ) -> Result<(), LedgerError> {
        let _ = doc_hash;
        validate_post_reserve(&env, &reporter, &sac, amount, as_of, &doc_uri).map(|_| ())
    }

    /// Pre-flight for reporter and asset only, without writing storage.
    pub fn can_post_report_for(
        env: Env,
        reporter: Address,
        asset: Address,
    ) -> Result<(), LedgerError> {
        if paused_flag(&env) {
            return Err(LedgerError::Paused);
        }
        let record = peek::<plimsoll_types::AssetRecord>(&env, &DataKey::Asset(asset.clone()))
            .ok_or(LedgerError::AssetNotListed)?;
        let tier = resolve_tier(&env, &record, &reporter)?;
        let index: Vec<Address> =
            peek(&env, &DataKey::Reporters(asset.clone(), tier)).unwrap_or_else(|| Vec::new(&env));
        if !index.contains(&reporter) && index.len() >= MAX_REPORTERS_PER_TIER {
            let registry = RegistryClient::new(&env, &registry(&env));
            let mut kept = 0u32;
            for held_by in index.iter() {
                let key = DataKey::ReportBy(asset.clone(), tier, held_by.clone());
                if peek::<ReserveReport>(&env, &key).is_some()
                    && counts_for_tier(&registry, tier, &held_by)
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

    /// Record a reserve figure for `sac`; the reporter's identity sets the tier.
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
        post_reserve_inner(&env, &reporter, sac, amount, as_of, doc_hash, doc_uri)
    }

    /// Post one reserve report per entry for the same reporter in one
    /// transaction. All entries are validated in order; if any fails, the
    /// whole transaction rolls back.
    pub fn batch_post_report(env: Env, reporter: Address, reports: Vec<ReportPost>) -> Vec<Tier> {
        reporter.require_auth();
        require_not_paused(&env);
        if reports.is_empty() {
            panic_with_error!(&env, LedgerError::EmptyBatch);
        }
        let mut tiers = Vec::new(&env);
        for entry in reports.iter() {
            let tier = post_reserve_inner(
                &env,
                &reporter,
                entry.sac,
                entry.amount,
                entry.as_of,
                entry.doc_hash,
                entry.doc_uri,
            );
            tiers.push_back(tier);
        }
        tiers
    }

    /// Correct the figure or document of the caller's existing report for
    /// `sac` within [`REPORT_AMENDMENT_WINDOW_SECS`] of posting it.
    pub fn amend_report(
        env: Env,
        reporter: Address,
        sac: Address,
        amount: i128,
        doc_hash: BytesN<32>,
        doc_uri: String,
    ) -> Tier {
        reporter.require_auth();
        require_not_paused(&env);
        let asset = require_listed(&env, &sac);
        let tier = match resolve_tier(&env, &asset, &reporter) {
            Ok(tier) => tier,
            Err(error) => panic_with_error!(&env, error),
        };
        match ensure_not_on_probation(&env, &reporter, tier) {
            Ok(()) => {}
            Err(error) => panic_with_error!(&env, error),
        }
        check(
            &env,
            validate_non_negative_amount(amount)
                .and_then(|_| validate_doc_uri(&doc_uri, configured_min_doc_uri_len(&env))),
        );
        if amount != 0 {
            if let Some(supply) = peek::<SupplySnapshot>(&env, &DataKey::Supply(sac.clone())) {
                if supply.amount > 0 {
                    let bps = compute_bps(amount, supply.amount);
                    if !(MIN_PLAUSIBLE_BPS..=MAX_PLAUSIBLE_BPS).contains(&bps) {
                        panic_with_error!(&env, LedgerError::ImplausibleAmount);
                    }
                }
            }
        }
        migrate_legacy(&env, &sac, tier);
        let key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
        let previous = match peek::<ReserveReport>(&env, &key) {
            Some(previous) if previous.reporter == reporter => previous,
            _ => panic_with_error!(&env, LedgerError::NoReportToAmend),
        };
        let now = env.ledger().timestamp();
        if now
            > previous
                .posted_at
                .saturating_add(REPORT_AMENDMENT_WINDOW_SECS)
        {
            panic_with_error!(&env, LedgerError::AmendmentWindowExpired);
        }
        let amended = ReserveReport {
            amount,
            as_of: previous.as_of,
            posted_at: previous.posted_at,
            tier,
            reporter: reporter.clone(),
            doc_hash: doc_hash.clone(),
            doc_uri: doc_uri.clone(),
        };
        write_persistent(&env, &key, &amended);
        replace_recent_report(&env, &sac, &amended);
        bump_instance(&env);
        ReserveAmended {
            sac: sac.clone(),
            tier,
            amount,
            previous_amount: previous.amount,
            as_of: previous.as_of,
            reporter,
            doc_hash,
            doc_uri,
        }
        .publish(&env);
        let sequence = env.ledger().sequence();
        if let Some(sup) = peek::<SupplySnapshot>(&env, &DataKey::Supply(sac.clone())) {
            if let Some(best) = best_report(&env, &sac, Tier::Transcribed) {
                history_push(
                    &env,
                    &sac,
                    CoverageSnapshot {
                        bps: compute_bps(best.amount, sup.amount),
                        supply: sup.amount,
                        reserves: best.amount,
                        tier: best.tier,
                        ledger: sequence,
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
        let tier = match resolve_tier(&env, &asset, &reporter) {
            Ok(tier) => tier,
            Err(error) => panic_with_error!(&env, error),
        };
        migrate_legacy(&env, &sac, tier);
        let report_key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
        let report = match read_report(&env, &report_key) {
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
            sac: sac.clone(),
            tier,
            reporter,
            as_of: report.as_of,
        }
        .publish(&env);
        notify_coverage_hook(&env, &sac);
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

    pub fn set_ttl_grace(env: Env, grace_ledgers: u32) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::TtlGrace, &grace_ledgers);
        bump_instance(&env);
        TtlGraceUpdated { grace_ledgers }.publish(&env);
    }

    pub fn pause(env: Env) {
        let by = admin(&env);
        by.require_auth();
        env.storage().instance().set(&DataKey::Paused, &true);
        bump_instance(&env);
        Paused { by }.publish(&env);
    }

    pub fn unpause(env: Env) {
        let by = admin(&env);
        by.require_auth();
        env.storage().instance().set(&DataKey::Paused, &false);
        bump_instance(&env);
        Unpaused { by }.publish(&env);
    }

    pub fn enable_native_supply(env: Env, sac: Address, token: Address) {
        admin(&env).require_auth();
        ensure_listed(&env, &sac);
        write_persistent(&env, &DataKey::NativeSupply(sac.clone()), &token);
        bump_instance(&env);
        NativeSupplyEnabled { sac, token }.publish(&env);
    }

    pub fn dispute_report(env: Env, watcher: Address, sac: Address, as_of: u64) {
        watcher.require_auth();
        require_listed(&env, &sac);
        let role = RegistryClient::new(&env, &registry(&env)).role_of(&watcher);
        if role != Some(Role::Watcher) {
            panic_with_error!(&env, LedgerError::NotAWatcher);
        }
        let key = DataKey::Dispute(sac.clone(), as_of);
        if peek::<DisputeRecord>(&env, &key).is_some() {
            panic_with_error!(&env, LedgerError::AlreadyDisputed);
        }
        let hold = dispute_hold_ledgers(&env);
        let hold_until_ledger = env.ledger().sequence().saturating_add(hold);
        let record = DisputeRecord {
            disputer: watcher.clone(),
            hold_until_ledger,
        };
        write_persistent(&env, &key, &record);
        index_dispute(&env, &sac, as_of);
        bump_instance(&env);
        ReportDisputed {
            sac,
            as_of,
            disputer: watcher,
            hold_until_ledger,
        }
        .publish(&env);
    }

    pub fn resolve_dispute(env: Env, sac: Address, as_of: u64) {
        admin(&env).require_auth();
        let key = DataKey::Dispute(sac.clone(), as_of);
        if peek::<DisputeRecord>(&env, &key).is_none() {
            panic_with_error!(&env, LedgerError::DisputeNotFound);
        }
        env.storage().persistent().remove(&key);
        unindex_dispute(&env, &sac, as_of);
        bump_instance(&env);
        DisputeResolved { sac, as_of }.publish(&env);
    }

    pub fn set_dispute_hold(env: Env, n: u32) {
        admin(&env).require_auth();
        env.storage().instance().set(&DataKey::DisputeHold, &n);
        bump_instance(&env);
    }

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

    pub fn transfer_admin(env: Env, new_admin: Address) {
        admin(&env).require_auth();
        new_admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        bump_instance(&env);
        AdminTransferred { new_admin }.publish(&env);
    }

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

    pub fn sign_coverage(
        env: Env,
        asset: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
    ) -> soroban_sdk::Bytes {
        let covered = views::is_covered_impl(&env, &asset, min_bps, max_age, min_tier);
        let ledger_contract = env.current_contract_address();
        let ledger_sequence = env.ledger().sequence();
        let ledger_timestamp = env.ledger().timestamp();
        plimsoll_types::attestation::encode_coverage_attestation(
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
}

#[cfg(test)]
mod test;
