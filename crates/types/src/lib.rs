//! Types shared by the Plimsoll contracts, and client traits for the
//! cross-contract calls between them.
#![no_std]

use soroban_sdk::{contractclient, contracttype, Address, Bytes, BytesN, Env, String, Symbol, Vec};

pub mod attestation;
mod ledger_client;
pub use ledger_client::is_covered;

/// One day of ledgers at a 5-second close time.
pub const DAY_IN_LEDGERS: u32 = 17_280;
/// Extend a persistent entry once it has less than this many ledgers left.
pub const PERSISTENT_THRESHOLD: u32 = 30 * DAY_IN_LEDGERS;
/// ...back up to this many ledgers.
pub const PERSISTENT_EXTEND_TO: u32 = 90 * DAY_IN_LEDGERS;
/// Same policy for instance storage.
pub const INSTANCE_THRESHOLD: u32 = 30 * DAY_IN_LEDGERS;
pub const INSTANCE_EXTEND_TO: u32 = 90 * DAY_IN_LEDGERS;

/// Minimum ledgers between proposing and executing an upgrade: one day at a
/// 5-second close time. Long enough for watchers to alert and consumers to
/// pause, short enough to ship a fix during an incident.
pub const UPGRADE_DELAY_LEDGERS: u32 = DAY_IN_LEDGERS;

/// Seconds per ledger, used only to render an age in ledgers for display.
/// Freshness itself is always judged in seconds.
pub const SECONDS_PER_LEDGER: u64 = 5;

/// Basis-point denominator: 10_000 bps = 100%.
pub const BPS_DENOMINATOR: i128 = 10_000;

/// Narrowest coverage a reserve report may claim: 1 bps, or 0.01%.
pub const MIN_PLAUSIBLE_BPS: u32 = 1;

/// Widest coverage a reserve report may claim: 1_000_000 bps, or 10,000%.
pub const MAX_PLAUSIBLE_BPS: u32 = 1_000_000;

/// How many reporters one asset may hold unless the registry admin changes
/// it. The registry stores the setting; the coverage ledger applies it when a
/// reporter posts a figure for an asset for the first time.
pub const DEFAULT_MAX_REPORTERS_PER_ASSET: u32 = 20;

/// What a registered address is allowed to say.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Role {
    Auditor = 1,
    Transcriber = 2,
    SupplyPoster = 3,
    /// A registered watcher may dispute reserve reports.
    Watcher = 4,
}

/// Access tier in the reporter registry's role-based access control model.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum RegistryRole {
    Observer = 1,
    Reporter = 2,
    Admin = 3,
}

/// How much weight a reserve report carries. Ordered: higher is stronger.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Tier {
    /// Copied from a published document by a registered transcriber.
    Transcribed = 1,
    /// Signed by the asset's own issuer account.
    IssuerSigned = 2,
    /// Signed by a registered independent auditor.
    AuditorSigned = 3,
}

impl Tier {
    /// All tiers, strongest first.
    pub const ALL_DESC: [Tier; 3] = [Tier::AuditorSigned, Tier::IssuerSigned, Tier::Transcribed];
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterInfo {
    pub role: Role,
    pub name: String,
    pub added_at: u64,
}

/// A pending reporter registration awaiting confirmation by the reporter
/// before `expires_at_ledger`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingReporter {
    pub role: Role,
    pub name: String,
    pub expires_at_ledger: u32,
}

/// Optional public details a reporter publishes about themselves.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterMetadata {
    pub name: Option<Symbol>,
    pub website_uri: Option<String>,
    pub contact_hash: Option<Bytes>,
    pub stellar_toml_domain: Option<String>,
}

/// One reporter in a reporter-registry `batch_register` call.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterEntry {
    pub reporter: Address,
    pub role: Role,
    pub name: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetRecord {
    pub sac: Address,
    pub code: String,
    pub issuer: Address,
    pub listed_at: u64,
    pub display_name: Option<Symbol>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawalRequest {
    pub requester: Address,
    pub amount: i128,
    pub unlock_ledger: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetMeta {
    pub issuer: Address,
    pub code: Symbol,
    pub display_name: Option<Symbol>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SupplySnapshot {
    pub amount: i128,
    pub ledger: u32,
    pub timestamp: u64,
    pub breakdown_hash: BytesN<32>,
    pub poster: Address,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveReport {
    pub amount: i128,
    pub as_of: u64,
    pub posted_at: u64,
    pub tier: Tier,
    pub reporter: Address,
    pub doc_hash: BytesN<32>,
    pub doc_uri: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Coverage {
    pub bps: u32,
    pub supply: i128,
    pub reserves: i128,
    pub tier: Tier,
    pub supply_ledger: u32,
    pub supply_timestamp: u64,
    pub report_as_of: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverageSnapshot {
    pub bps: u32,
    pub supply: i128,
    pub reserves: i128,
    pub tier: Tier,
    pub ledger: u32,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoveredInfo {
    pub bps: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StaleInfo {
    pub last_bps: u32,
    pub age_ledgers: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CoverageStatus {
    Covered(CoveredInfo),
    Stale(StaleInfo),
    Uncovered,
    Paused,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingUpgrade {
    pub wasm_hash: BytesN<32>,
    pub executable_at_ledger: u32,
}

fn mul_div_ceil_bps(a: i128, b: i128) -> Option<i128> {
    let whole = b / BPS_DENOMINATOR;
    let part = b % BPS_DENOMINATOR;
    let high = a.checked_mul(whole)?;
    let low = (a * part + BPS_DENOMINATOR - 1) / BPS_DENOMINATOR;
    high.checked_add(low)
}

fn fractional_bps(remainder: i128, supply: i128) -> u32 {
    if let Some(scaled) = remainder.checked_mul(BPS_DENOMINATOR) {
        return (scaled / supply) as u32;
    }
    let mut low = 0u32;
    let mut high = BPS_DENOMINATOR as u32;
    while low + 1 < high {
        let mid = low + (high - low) / 2;
        let threshold = mul_div_ceil_bps(mid as i128, supply).unwrap_or(i128::MAX);
        if remainder >= threshold {
            low = mid;
        } else {
            high = mid;
        }
    }
    low
}

pub fn coverage_bps(reserves: i128, supply: i128) -> u32 {
    if supply <= 0 {
        return u32::MAX;
    }
    if reserves <= 0 {
        return 0;
    }
    let whole = reserves / supply;
    if whole > (u32::MAX as i128) / BPS_DENOMINATOR {
        return u32::MAX;
    }
    let bps =
        whole as u64 * BPS_DENOMINATOR as u64 + fractional_bps(reserves % supply, supply) as u64;
    if bps > u32::MAX as u64 {
        u32::MAX
    } else {
        bps as u32
    }
}

#[contractclient(name = "RegistryClient")]
pub trait RegistryInterface {
    fn role_of(env: Env, reporter: Address) -> Option<Role>;
    fn has_minimum_stake(env: Env, reporter: Address) -> bool;
    fn max_reporters(env: Env) -> u32;
    fn record_report_outcome(env: Env, ledger: Address, reporter: Address, accepted: bool);
}

#[contractclient(name = "SupplyTokenClient")]
pub trait SupplyTokenInterface {
    fn total_supply(env: Env) -> i128;
}

#[contractclient(name = "CoverageLedgerClient")]
pub trait CoverageLedgerInterface {
    fn get_supply(env: Env, sac: Address) -> Option<SupplySnapshot>;
    fn coverage(env: Env, sac: Address, min_tier: Tier) -> Option<Coverage>;
    fn is_covered(env: Env, sac: Address, min_bps: u32, max_age: u64, min_tier: Tier) -> bool;
    fn get_coverage_history(env: Env, sac: Address, limit: u32) -> Vec<CoverageSnapshot>;
    fn is_covered_at(
        env: Env,
        sac: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
        as_of_ledger: u32,
    ) -> bool;
    fn coverage_status(
        env: Env,
        sac: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
    ) -> CoverageStatus;
}

#[cfg(test)]
mod test {
    extern crate std;
    use super::*;
    use num_bigint::BigInt;
    use proptest::prelude::*;

    fn reference_bps(reserves: i128, supply: i128) -> u32 {
        if supply <= 0 {
            return u32::MAX;
        }
        let scaled = BigInt::from(reserves) * BigInt::from(BPS_DENOMINATOR);
        let bps = scaled / BigInt::from(supply);
        if bps > BigInt::from(u32::MAX) {
            u32::MAX
        } else if bps < BigInt::from(0) {
            0
        } else {
            u32::try_from(bps).unwrap()
        }
    }

    proptest! {
        #[test]
        fn bps_never_panics(reserves: i128, supply: i128) {
            let _ = coverage_bps(reserves, supply);
        }

        #[test]
        fn bps_matches_a_big_integer_reference(reserves: i128, supply: i128) {
            prop_assert_eq!(coverage_bps(reserves, supply), reference_bps(reserves, supply));
        }
    }
}
