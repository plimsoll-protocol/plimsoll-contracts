//! Coverage ledger: records circulating-supply snapshots and reserve reports
//! for Stellar-issued assets, and answers "is this asset covered?" for any
//! contract that asks.
//!
//! Read-only entry points live in [`views`]. Shared validation rules live in
//! the `plimsoll-validation` crate.
#![no_std]
// Reserve posts take the asset, figure, evidence and optional Merkle root.
#![allow(clippy::too_many_arguments)]

mod pagination;

use plimsoll_types::PROTOCOL_VERSION;
use plimsoll_types::{
    coverage_bps, AssetRecord, Coverage, CoverageCorrelation, CoverageSnapshot, PendingUpgrade,
    RegistryClient, ReserveReport, Role, SupplySnapshot, Tier, INSTANCE_EXTEND_TO,
    INSTANCE_THRESHOLD, MAX_PLAUSIBLE_BPS, MIN_PLAUSIBLE_BPS, PERSISTENT_EXTEND_TO,
    PERSISTENT_THRESHOLD, UPGRADE_DELAY_LEDGERS,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    Address, BytesN, ContractExecutable, Env, Executable, String, Vec,
};
use soroban_sdk::{Map, TryFromVal, Val};

mod views;

mod views;

const MAX_URI_LEN: u32 = 256;
/// Longest SAC name: 12-char code + ':' + 56-char G-address.
const MAX_SAC_NAME_LEN: usize = 69;
const STRKEY_LEN: usize = 56;
const MAX_CODE_LEN: usize = 12;

/// Most reporters whose figures one asset keeps at one tier.
pub const MAX_REPORTERS_PER_TIER: u32 = 4;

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

#[contracttype]
#[derive(Clone)]
pub(crate) enum DataKey {
    Admin,
    Registry,
    PendingUpgrade,
    Asset(Address),
    Supply(Address),
    Report(Address, Tier),
    ReportBy(Address, Tier, Address),
    Reporters(Address, Tier),
    /// The latest frozen coverage view for an asset.
    Snapshot(Address),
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
    // Retained for wire compatibility; these are no longer raised.
    SelfAlias = 16,
    Paused = 17,
    LedgerTooOld = 18,
    NoReportToRetract = 19,
    NoCoverage = 20,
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
pub struct CoverageSnapshotted {
    #[topic]
    pub sac: Address,
    pub min_tier: Tier,
    pub coverage: Coverage,
    pub ledger: u32,
    pub timestamp: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminTransferred {
    #[topic]
    pub new_admin: Address,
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

#[contract]
pub struct CoverageLedger;

pub(crate) fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .expect("admin is set in the constructor")
}

pub(crate) fn registry(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Registry)
        .expect("registry is set in the constructor")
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

fn require_listed(env: &Env, sac: &Address) -> AssetRecord {
    match read_persistent::<AssetRecord>(env, &DataKey::Asset(sac.clone())) {
        Some(asset) => asset,
        None => panic_with_error!(env, LedgerError::AssetNotListed),
    }
}

/// Split a Stellar Asset Contract name (`CODE:GISSUER...`) into code and
/// issuer. Returns `None` for `native` or anything malformed.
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

/// Every stored report at `tier`: a not-yet-migrated v0.1 entry first, then
/// the indexed reporters' in first-post order.
fn reports_at(env: &Env, sac: &Address, tier: Tier) -> Vec<ReserveReport> {
    let mut out = Vec::new(env);
    if let Some(legacy) = read_persistent::<ReserveReport>(env, &DataKey::Report(sac.clone(), tier))
    {
        out.push_back(legacy);
    }
    for reporter in reporters(env, sac, tier).iter() {
        if let Some(report) =
            read_persistent::<ReserveReport>(env, &DataKey::ReportBy(sac.clone(), tier, reporter))
        {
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

/// Whether a stored report still counts: its reporter must still be entitled
/// to its tier. Issuer-signed reports always count; the issuer is fixed by the
/// asset record. A revoked auditor or transcriber, or one whose role changed,
/// no longer speaks for the figures they posted.
fn counts(registry: &RegistryClient, report: &ReserveReport) -> bool {
    let needed = match report.tier {
        Tier::IssuerSigned => return true,
        Tier::AuditorSigned => Role::Auditor,
        Tier::Transcribed => Role::Transcriber,
    };
    registry.role_of(&report.reporter) == Some(needed)
}

/// The freshest report in `candidates` that still counts. Candidates come in
/// priority order (strongest tier first, then first-post order), so on equal
/// `as_of` the earlier one wins. The registry is asked only about the report
/// that would win, and again only if that one no longer counts, so a fresh
/// issuer-signed report costs no cross-contract call at all.
fn pick_counting(env: &Env, mut candidates: Vec<ReserveReport>) -> Option<ReserveReport> {
    let registry = RegistryClient::new(env, &registry(env));
    loop {
        let mut best: Option<(u32, ReserveReport)> = None;
        for (i, report) in candidates.iter().enumerate() {
            if best.as_ref().is_none_or(|(_, b)| report.as_of > b.as_of) {
                best = Some((i as u32, report));
            }
        }
        let (i, report) = best?;
        if counts(&registry, &report) {
            return Some(report);
        }
        candidates.remove(i);
    }
}

fn freshest_at(env: &Env, sac: &Address, tier: Tier) -> Option<ReserveReport> {
    pick_counting(env, reports_at(env, sac, tier))
}

fn best_report(env: &Env, sac: &Address, min_tier: Tier) -> Option<ReserveReport> {
    let mut candidates = Vec::new(env);
    for tier in Tier::ALL_DESC {
        if tier >= min_tier {
            candidates.append(&reports_at(env, sac, tier));
        }
    }
    pick_counting(env, candidates)
}

/// Drop index entries, and their reports, whose reporter no longer counts.
/// Called only when a tier is full, so a revoked reporter cannot hold a slot
/// against a working one.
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
        let keep = env
            .storage()
            .persistent()
            .get::<_, ReserveReport>(&key)
            .is_some_and(|report| counts(registry, &report));
        if keep {
            kept.push_back(reporter);
        } else {
            env.storage().persistent().remove(&key);
        }
    }
    kept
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

    pub fn registry(env: Env) -> Address {
        registry(&env)
    }

    /// List a Stellar-issued asset by its Stellar Asset Contract address.
    /// Permissionless: the code and issuer are read from the SAC itself.
    pub fn list_asset(env: Env, sac: Address) -> AssetRecord {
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
        };
        write_persistent(&env, &key, &record);
        bump_instance(&env);
        AssetListed { sac, code, issuer }.publish(&env);
        record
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
        let role = RegistryClient::new(&env, &registry(&env)).role_of(&poster);
        if role != Some(Role::SupplyPoster) {
            panic_with_error!(&env, LedgerError::NotSupplyPoster);
        }
        require_listed(&env, &sac);
        if amount < 0 {
            panic_with_error!(&env, LedgerError::InvalidAmount);
        }
        if ledger > env.ledger().sequence() {
            panic_with_error!(&env, LedgerError::FutureLedger);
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
        bump_instance(&env);
        SupplyPosted {
            sac,
            amount,
            ledger,
            breakdown_hash,
            poster,
        }
        .publish(&env);
    }

    /// Record a reserve figure for `sac`. The reporter's identity sets the
    /// tier: the asset's issuer account, a registered auditor, or a
    /// registered transcriber.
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
        let asset = require_listed(&env, &sac);
        let tier = if reporter == asset.issuer {
            Tier::IssuerSigned
        } else {
            match RegistryClient::new(&env, &registry(&env)).role_of(&reporter) {
                Some(Role::Auditor) => Tier::AuditorSigned,
                Some(Role::Transcriber) => Tier::Transcribed,
                _ => panic_with_error!(&env, LedgerError::NotReporter),
            }
        };
        if amount < 0 {
            panic_with_error!(&env, LedgerError::InvalidAmount);
        }
        if doc_uri.is_empty() || doc_uri.len() > MAX_URI_LEN {
            panic_with_error!(&env, LedgerError::InvalidUri);
        }
        let now = env.ledger().timestamp();
        if as_of > now {
            panic_with_error!(&env, LedgerError::FutureTimestamp);
        }
        // A figure typed in whole units instead of the asset's smallest unit is
        // 10,000,000 times too small, and the asset then reads as uncovered --
        // the same reading as backing that has genuinely gone. Refuse rather
        // than publish an ambiguity like that. Zero is exempt: no reserves at
        // all is a real statement and cannot come from a unit slip.
        if amount != 0 {
            if let Some(supply) =
                read_persistent::<SupplySnapshot>(&env, &DataKey::Supply(sac.clone()))
            {
                // With no supply there is nothing to judge the figure against,
                // and coverage_bps reports u32::MAX for it.
                if supply.amount > 0 {
                    let bps = coverage_bps(amount, supply.amount);
                    if !(MIN_PLAUSIBLE_BPS..=MAX_PLAUSIBLE_BPS).contains(&bps) {
                        panic_with_error!(&env, LedgerError::ImplausibleAmount);
                    }
                }
            }
        }

        migrate_legacy(&env, &sac, tier);
        // Staleness is per reporter: another reporter's figure at this tier,
        // however recent, does not stop this one being recorded.
        let key = DataKey::ReportBy(sac.clone(), tier, reporter.clone());
        if let Some(previous) = read_persistent::<ReserveReport>(&env, &key) {
            if as_of <= previous.as_of {
                panic_with_error!(&env, LedgerError::StaleReport);
            }
        }
        let mut index = reporters(&env, &sac, tier);
        if let Some(previous) = peek::<ReserveReport>(&env, &key) {
            if as_of <= previous.as_of {
                panic_with_error!(&env, LedgerError::StaleReport);
            }
        }
        if !index.contains(&reporter) {
            if index.len() >= MAX_REPORTERS_PER_TIER {
                let registry = RegistryClient::new(&env, &registry(&env));
                index = reclaim_slots(&env, &registry, &sac, tier, &index);
            }
            if index.len() >= MAX_REPORTERS_PER_TIER {
                panic_with_error!(&env, LedgerError::TooManyReporters);
            }
            index.push_back(reporter.clone());
            write_persistent(&env, &DataKey::Reporters(sac.clone(), tier), &index);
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
        write_persistent(&env, &key, &report);
        bump_instance(&env);
        ReservePosted {
            sac,
            tier,
            amount,
            as_of,
            doc_hash,
            doc_uri,
        );
        ReserveDeltaPosted {
            sac,
            tier: posted_tier,
            delta,
            amount_after: amount,
            reporter,
            as_of,
        }
        .publish(&env);
        tier
    }

    pub fn get_asset(env: Env, sac: Address) -> Option<AssetRecord> {
        read_persistent(&env, &DataKey::Asset(sac))
    }

    pub fn get_supply(env: Env, sac: Address) -> Option<SupplySnapshot> {
        read_persistent(&env, &DataKey::Supply(sac))
    }

    /// The freshest report at `tier` that still counts.
    pub fn get_report(env: Env, sac: Address, tier: Tier) -> Option<ReserveReport> {
        freshest_at(&env, &sac, tier)
    }

    /// Every stored report that still counts, strongest tier first, then
    /// first-post order within a tier.
    pub fn get_reports(env: Env, sac: Address) -> Vec<ReserveReport> {
        let registry_client = RegistryClient::new(&env, &registry(&env));
        let mut out = Vec::new(&env);
        for tier in Tier::ALL_DESC {
            for report in reports_at(&env, &sac, tier).iter() {
                if counts(&registry, &report) {
                    out.push_back(report);
                }
            }
        }
        out
    }

    /// Latest supply against the freshest report at `min_tier` or stronger.
    pub fn coverage(env: Env, sac: Address, min_tier: Tier) -> Option<Coverage> {
        let supply = read_persistent::<SupplySnapshot>(&env, &DataKey::Supply(sac.clone()))?;
        let report = best_report(&env, &sac, min_tier)?;
        Some(Coverage {
            bps: coverage_bps(report.amount, supply.amount),
            supply: supply.amount,
            reserves: report.amount,
            tier: report.tier,
            supply_ledger: supply.ledger,
            supply_timestamp: supply.timestamp,
            report_as_of: report.as_of,
        })
    }

    /// True when both the supply snapshot and the chosen report are at most
    /// `max_age` seconds old and coverage is at least `min_bps`.
    pub fn is_covered(env: Env, sac: Address, min_bps: u32, max_age: u64, min_tier: Tier) -> bool {
        let coverage = match Self::coverage(env.clone(), sac, min_tier) {
            Some(c) => c,
            None => return false,
        };
        let now = env.ledger().timestamp();
        let fresh = |t: u64| now.saturating_sub(t) <= max_age;
        fresh(coverage.supply_timestamp) && fresh(coverage.report_as_of) && coverage.bps >= min_bps
    }

    /// Freeze the current coverage view for `sac` at `min_tier` on-chain.
    /// The stored snapshot is not recomputed when supply or reports change.
    pub fn snapshot_coverage(env: Env, sac: Address, min_tier: Tier) -> CoverageSnapshot {
        require_listed(&env, &sac);
        let coverage = match Self::coverage(env.clone(), sac.clone(), min_tier) {
            Some(coverage) => coverage,
            None => panic_with_error!(&env, LedgerError::NoCoverage),
        };
        let snapshot = CoverageSnapshot {
            sac: sac.clone(),
            min_tier,
            coverage: coverage.clone(),
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        };
        write_persistent(&env, &DataKey::Snapshot(sac.clone()), &snapshot);
        bump_instance(&env);
        CoverageSnapshotted {
            sac,
            min_tier,
            coverage,
            ledger: snapshot.ledger,
            timestamp: snapshot.timestamp,
        }
        .publish(&env);
        snapshot
    }

    /// The latest frozen coverage snapshot for `sac`, if any.
    pub fn get_snapshot(env: Env, sac: Address) -> Option<CoverageSnapshot> {
        read_persistent(&env, &DataKey::Snapshot(sac))
    }

    /// Compare the current coverage of two assets. Returns `None` when either
    /// asset has no coverage at `min_tier`.
    pub fn coverage_correlation(
        env: Env,
        asset_a: Address,
        asset_b: Address,
        min_tier: Tier,
    ) -> Option<CoverageCorrelation> {
        let coverage_a = Self::coverage(env.clone(), asset_a.clone(), min_tier)?;
        let coverage_b = Self::coverage(env.clone(), asset_b.clone(), min_tier)?;
        let reporter_a = best_report(&env, &asset_a, min_tier).map(|report| report.reporter);
        let reporter_b = best_report(&env, &asset_b, min_tier).map(|report| report.reporter);
        let shared_reporter = match (reporter_a, reporter_b) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        let same_issuer = match (
            read_persistent::<AssetRecord>(&env, &DataKey::Asset(asset_a.clone())),
            read_persistent::<AssetRecord>(&env, &DataKey::Asset(asset_b.clone())),
        ) {
            (Some(a), Some(b)) => a.issuer == b.issuer,
            _ => false,
        };
        Some(CoverageCorrelation {
            asset_a,
            asset_b,
            bps_a: coverage_a.bps,
            bps_b: coverage_b.bps,
            delta_bps: coverage_a.bps.abs_diff(coverage_b.bps),
            same_issuer,
            shared_reporter,
        })
    }

    /// Transfer admin rights to `new_admin`. Requires both current and new
    /// admin to authorise.
    ///
    /// # Arguments
    /// * `new_admin` - the address that will become administrator
    ///
    /// # Events
    /// * [`AdminTransferred`] on success
    pub fn transfer_admin(env: Env, new_admin: Address) {
        admin(&env).require_auth();
        new_admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        bump_instance(&env);
        AdminTransferred { new_admin }.publish(&env);
    }

    /// Propose a wasm hash for installation after the upgrade delay. A new
    /// proposal replaces any pending one and restarts the clock.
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

    /// The pending upgrade, if any.
    pub fn pending_upgrade(env: Env) -> Option<PendingUpgrade> {
        let proposed = pending(&env);
        if proposed.is_some() {
            bump_instance(&env);
        }
        proposed
    }
}

#[cfg(test)]
mod test;
