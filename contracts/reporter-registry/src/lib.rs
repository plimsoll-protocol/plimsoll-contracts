//! Reporter registry: decides which addresses may post reserve reports and
//! supply snapshots to the coverage ledger, and in which role.
//!
//! Read-only entry points live in [`views`]; shared validation rules live in
//! the `plimsoll-validation` crate.
#![no_std]

use plimsoll_types::{
    PendingReporter, PendingUpgrade, RegistryRole, ReporterEntry, ReporterInfo, ReporterMetadata,
    Role, DEFAULT_MAX_REPORTERS_PER_ASSET, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD,
    PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD, UPGRADE_DELAY_LEDGERS,
};
use plimsoll_validation::{
    validate_metadata, validate_name, validate_positive_amount, ValidationError,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token::TokenClient, Address, Bytes, BytesN, ContractExecutable, Env, String,
    Symbol, Vec,
};

mod views;

const MAX_NAME_LEN: u32 = 64;
const MAX_REPORTERS_PAGE_LIMIT: u32 = 100;
const MAX_TAGS: u32 = 5;
/// Holding period (in seconds) within which distinct watcher disputes accrue.
pub const DISPUTE_HOLDING_PERIOD_SECS: u64 = 86_400;

const VERSION: u32 = 1;

contractmeta!(key = "description", val = "Plimsoll Reporter Registry");
contractmeta!(
    key = "repository",
    val = "https://github.com/plimsoll-protocol/plimsoll-contracts"
);

#[contracttype]
#[derive(Clone)]
pub(crate) enum DataKey {
    Admin,
    StakeAsset,
    MinStakeStroops,
    Reporter(Address),
    ReporterIndex,
    Expiry(Address),
    ReporterDisplayName(Address),
    Metadata(Address),
    /// SHA-256 of the metadata document a reporter pins on IPFS.
    MetadataHash(Address),
    Stake(Address),
    PendingReporter(Address),
    PendingUpgrade,
    AccessRole(Address),
    MaxReporters,
    DisputeQuorum,
    Dispute(BytesN<32>),
    Ledger,
    Score(Address),
    DisplayName(Address),
    PendingReporter(Address),
    Reporters,
    Tags(Address),
    Category(Symbol),
    /// Seconds a newly registered reporter is on probation. Absent means 0
    /// (probation disabled).
    ProbationPeriod,
}

#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum DisputeStatus {
    Held = 1,
    Rejected = 2,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeRecord {
    pub report_id: BytesN<32>,
    pub watchers: Vec<Address>,
    pub opened_at: u64,
    pub status: DisputeStatus,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum RegistryError {
    ReporterNotFound = 1,
    InvalidName = 2,
    UpgradeNotProposed = 3,
    UpgradeDelayNotElapsed = 4,
    InsufficientStake = 5,
    InvalidStakeAmount = 6,
    ReporterAlreadyRegistered = 7,
    InvalidMetadata = 8,
    InvalidMaxReporters = 9,
    EmptyBatch = 10,
    InvalidConfirmWindow = 11,
    PendingRegistrationNotFound = 12,
    RegistrationExpired = 13,
    InvalidQuorum = 14,
    DuplicateDispute = 15,
    DisputeAlreadyRejected = 16,
    HoldingPeriodElapsed = 17,
    TooManyTags = 18,
    UntrustedLedger = 19,
}

/// One place where validation failures become registry errors.
pub(crate) fn check<T>(env: &Env, result: Result<T, ValidationError>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic_with_error!(env, registry_error(error)),
    }
}

fn registry_error(error: ValidationError) -> RegistryError {
    match error {
        ValidationError::InvalidName => RegistryError::InvalidName,
        ValidationError::InvalidMetadata => RegistryError::InvalidMetadata,
        ValidationError::InvalidStakeAmount => RegistryError::InvalidStakeAmount,
        ValidationError::InvalidUri | ValidationError::UriTooShort => {
            RegistryError::InvalidMetadata
        }
        ValidationError::InvalidAmount => RegistryError::InvalidStakeAmount,
        ValidationError::FutureTimestamp => RegistryError::InvalidMetadata,
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterExpirySet {
    #[topic]
    pub reporter: Address,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterSet {
    #[topic]
    pub reporter: Address,
    pub role: Role,
    pub name: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterRegistrationProposed {
    #[topic]
    pub reporter: Address,
    pub role: Role,
    pub name: String,
    pub expires_at_ledger: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterRegistrationConfirmed {
    #[topic]
    pub reporter: Address,
    pub role: Role,
    pub name: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterRegistrationExpired {
    #[topic]
    pub reporter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterMetadataUpdated {
    #[topic]
    pub reporter: Address,
    pub name: Option<Symbol>,
    pub website_uri: Option<String>,
    pub contact_hash: Option<Bytes>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterMetadataHashSet {
    #[topic]
    pub reporter: Address,
    pub metadata_hash: Option<BytesN<32>>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterBanned {
    #[topic]
    pub reporter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterRevoked {
    #[topic]
    pub reporter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterIdentityTransferred {
    #[topic]
    pub from: Address,
    #[topic]
    pub to: Address,
    pub stake: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StakeRequirementSet {
    #[topic]
    pub stake_asset: Address,
    pub min_stake_stroops: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StakeChanged {
    #[topic]
    pub reporter: Address,
    pub old_stake: i128,
    pub new_stake: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceiptMinted {
    #[topic]
    pub reporter: Address,
    pub amount: i128,
    pub balance: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceiptBurned {
    #[topic]
    pub reporter: Address,
    pub amount: i128,
    pub balance: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminTransferred {
    #[topic]
    pub new_admin: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaxReportersSet {
    #[topic]
    pub max: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbationPeriodSet {
    pub period_secs: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterTagsUpdated {
    #[topic]
    pub reporter: Address,
    pub tags: Vec<Symbol>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LedgerSet {
    #[topic]
    pub ledger: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScoreDecayUpdated {
    pub decay_ledgers: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReputationChanged {
    #[topic]
    pub reporter: Address,
    pub old_score: i32,
    pub new_score: i32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScoreDecayUpdated {
    pub decay_ledgers: u32,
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
pub struct RoleAssigned {
    #[topic]
    pub assignee: Address,
    pub tier: RegistryRole,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleRevoked {
    #[topic]
    pub assignee: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeQuorumSet {
    pub quorum: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReportDisputed {
    #[topic]
    pub report_id: BytesN<32>,
    pub watcher: Address,
    pub dispute_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReportRejected {
    #[topic]
    pub report_id: BytesN<32>,
    pub dispute_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterEndorsed {
    #[topic]
    pub applicant: Address,
    #[topic]
    pub endorser: Address,
    pub endorsement_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InactivityPolicySet {
    pub threshold_secs: u64,
    pub warning_secs: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndorsementWithdrawn {
    #[topic]
    pub applicant: Address,
    #[topic]
    pub endorser: Address,
    pub endorsement_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterInactivityWarning {
    #[topic]
    pub reporter: Address,
    pub last_active_at: u64,
    pub suspend_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterInactivitySuspended {
    #[topic]
    pub reporter: Address,
    pub last_active_at: u64,
    pub suspended_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndorsementThresholdSet {
    #[topic]
    pub threshold: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterActivityRecorded {
    #[topic]
    pub reporter: Address,
    pub last_active_at: u64,
}

#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum InactivityStatus {
    Active = 0,
    Warning = 1,
    Suspended = 2,
}

#[contract]
pub struct ReporterRegistry;

pub(crate) fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| unreachable!("admin is set in the constructor"))
}

pub(crate) fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn pending(env: &Env) -> Option<PendingUpgrade> {
    env.storage().instance().get(&DataKey::PendingUpgrade)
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

/// Addresses the registry has entries for, in first-registration order.
pub(crate) fn reporters(env: &Env) -> Vec<Address> {
    let key = DataKey::Reporters;
    let index = env.storage().persistent().get::<_, Vec<Address>>(&key);
    if index.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    index.unwrap_or_else(|| Vec::new(env))
}

fn write_reporters(env: &Env, index: &Vec<Address>) {
    let key = DataKey::Reporters;
    if index.is_empty() {
        env.storage().persistent().remove(&key);
        return;
    }
    env.storage().persistent().set(&key, index);
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}

fn index_add(env: &Env, reporter: &Address) {
    let mut index = reporters(env);
    if !index.contains(reporter) {
        index.push_back(reporter.clone());
        write_reporters(env, &index);
    }
}

fn index_remove(env: &Env, reporter: &Address) {
    let mut index = reporters(env);
    if let Some(position) = index.first_index_of(reporter) {
        index.remove(position);
        write_reporters(env, &index);
    }
}

pub(crate) fn meets_minimum_stake(env: &Env, reporter: &Address) -> bool {
    let minimum = env
        .storage()
        .instance()
        .get::<_, i128>(&DataKey::MinStakeStroops)
        .unwrap_or(0);
    if minimum == 0 {
        return true;
    }
    let asset = match env
        .storage()
        .instance()
        .get::<_, Address>(&DataKey::StakeAsset)
    {
        Some(asset) => asset,
        None => return false,
    };
    TokenClient::new(env, &asset).balance(reporter) >= minimum
}

pub(crate) fn configured_max_reporters(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::MaxReporters)
        .unwrap_or(DEFAULT_MAX_REPORTERS_PER_ASSET)
}

/// Seconds a newly registered reporter must wait before posting reserve
/// reports. Absent means 0: probation is off until an admin enables it.
pub(crate) fn configured_probation_period(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::ProbationPeriod)
        .unwrap_or(0)
}

fn require_registered(env: &Env, reporter: &Address) {
    if !env
        .storage()
        .persistent()
        .has(&DataKey::Reporter(reporter.clone()))
    {
        panic_with_error!(env, RegistryError::ReporterNotFound);
    }
}

fn read_stake(env: &Env, reporter: &Address) -> i128 {
    read_persistent::<i128>(env, &DataKey::Stake(reporter.clone())).unwrap_or(0)
}

/// The ledger at which this reporter last had a report accepted.
fn read_last_report_ledger(env: &Env, reporter: &Address) -> Option<u32> {
    let key = DataKey::LastReportLedger(reporter.clone());
    let ledger = env.storage().persistent().get::<_, u32>(&key);
    if ledger.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    ledger
}

/// How many ledgers of inactivity cost one point. Zero disables decay.
fn configured_score_decay(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::ScoreDecayLedgers)
        .unwrap_or(DEFAULT_SCORE_DECAY_LEDGERS)
}

/// The stored score less one point for every whole decay window that has
/// passed since the reporter's last accepted report. Computed on read rather
/// than written, so no job has to sweep the registry and a reporter who comes
/// back is charged only for the time they were away.
///
/// A reporter with a score but no recorded report predates the decay feature;
/// there is no instant to measure from, so their score stands until their next
/// accepted report sets one.
fn effective_score(env: &Env, reporter: &Address) -> i32 {
    let score = read_score(env, reporter);
    let window = configured_score_decay(env);
    if window == 0 {
        return score;
    }
    let Some(last) = read_last_report_ledger(env, reporter) else {
        return score;
    };
    let now = env.ledger().sequence();
    if now <= last {
        return score;
    }
    let periods = i32::try_from((now - last) / window).unwrap_or(i32::MAX);
    score.saturating_sub(periods)
}

fn read_receipt(env: &Env, reporter: &Address) -> i128 {
    let key = DataKey::Receipt(reporter.clone());
    let balance = env.storage().persistent().get::<_, i128>(&key);
    if balance.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    balance.unwrap_or(0)
}

fn read_receipt_supply(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::ReceiptSupply)
        .unwrap_or(0)
}

/// Mint or burn whatever brings `reporter`'s receipts level with `stake`.
///
/// Settling to the stake, rather than applying the caller's delta, means a
/// receipt can never be minted or burned twice for the same stake, and that
/// stake recorded before receipts existed is picked up by the next change.
fn settle_receipt(env: &Env, reporter: &Address, stake: i128) {
    let balance = read_receipt(env, reporter);
    if stake == balance {
        return;
    }
    let supply = (read_receipt_supply(env) - balance)
        .checked_add(stake)
        .unwrap_or_else(|| panic_with_error!(env, RegistryError::InvalidStakeAmount));
    let key = DataKey::Receipt(reporter.clone());
    if stake == 0 {
        env.storage().persistent().remove(&key);
    } else {
        env.storage().persistent().set(&key, &stake);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    env.storage()
        .instance()
        .set(&DataKey::ReceiptSupply, &supply);
    if stake > balance {
        ReceiptMinted {
            reporter: reporter.clone(),
            amount: stake - balance,
            balance: stake,
        }
        .publish(env);
    } else {
        ReceiptBurned {
            reporter: reporter.clone(),
            amount: balance - stake,
            balance: stake,
        }
        .publish(env);
    }
}

/// Store a reporter's tracked stake and settle their receipts to it. Every
/// stake change goes through here, so the two cannot drift.
fn write_stake(env: &Env, reporter: &Address, old_stake: i128, new_stake: i128) {
    let key = DataKey::Stake(reporter.clone());
    if new_stake == 0 {
        env.storage().persistent().remove(&key);
    } else {
        env.storage().persistent().set(&key, &new_stake);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    last
}

fn write_last_post(env: &Env, reporter: &Address, ledger: u32) {
    let key = DataKey::LastPost(reporter.clone());
    env.storage().persistent().set(&key, &ledger);
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}

fn configured_score_decay(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::ScoreDecayLedgers)
        .unwrap_or(DEFAULT_SCORE_DECAY_LEDGERS)
}

/// The stored score minus one point for every full decay window elapsed since
/// the reporter's last accepted post.
fn effective_score(env: &Env, reporter: &Address) -> i32 {
    let score = read_score(env, reporter);
    let window = configured_score_decay(env);
    if window == 0 {
        return score;
    }
    .publish(env);
    settle_receipt(env, reporter, new_stake);
}

pub(crate) fn read_score(env: &Env, reporter: &Address) -> i32 {
    read_persistent::<i32>(env, &DataKey::Score(reporter.clone())).unwrap_or(0)
}

fn add_to_category(env: &Env, tag: &Symbol, reporter: &Address) {
    let key = DataKey::Category(tag.clone());
    let mut index = read_persistent::<Vec<Address>>(env, &key).unwrap_or_else(|| Vec::new(env));
    if !index.contains(reporter) {
        index.push_back(reporter.clone());
        write_persistent(env, &key, &index);
    }
}

fn remove_from_category(env: &Env, tag: &Symbol, reporter: &Address) {
    let key = DataKey::Category(tag.clone());
    let mut index = match read_persistent::<Vec<Address>>(env, &key) {
        Some(index) => index,
        None => return,
    };
    if let Some(i) = index
        .iter()
        .position(|indexed| indexed == *reporter)
        .and_then(|i| u32::try_from(i).ok())
    {
        index.remove(i);
    }
    if index.is_empty() {
        env.storage().persistent().remove(&key);
    } else {
        write_persistent(env, &key, &index);
    }
}

/// Add a reporter, or change an existing reporter's role and name.
fn write_reporter(env: &Env, reporter: &Address, role: Role, name: &String) {
    let key = DataKey::Reporter(reporter.clone());
    // Whitelist mode gates new registrations only: an existing reporter's
    // role or name can still be corrected. Gating here rather than in
    // `set_reporter` keeps `batch_register` from registering past the
    // whitelist, since both write through this function.
    if !env.storage().persistent().has(&key)
        && whitelist_mode_enabled(env)
        && !is_whitelisted_inner(env, reporter)
    {
        panic_with_error!(env, RegistryError::NotWhitelisted);
    }
    // A ban outranks the whitelist and applies to an existing entry too: a
    // banned address must not keep a registration by being updated.
    if banned(env, reporter) {
        panic_with_error!(env, RegistryError::ReporterBanned);
    }
    let added_at = env
        .storage()
        .persistent()
        .get::<_, ReporterInfo>(&key)
        .map(|existing| existing.added_at)
        .unwrap_or_else(|| env.ledger().timestamp());
    let info = ReporterInfo {
        role,
        name: name.clone(),
        added_at,
    };
    write_persistent(env, &key, &info);
    index_add(env, reporter);
    ReporterSet {
        reporter: reporter.clone(),
        role,
        name: name.clone(),
    }
    .publish(env);
}

fn deregister_one(env: &Env, reporter: Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::Reporter(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::Metadata(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::DisplayName(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::ReporterDisplayName(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::PendingReporter(reporter.clone()));
    let tags_key = DataKey::Tags(reporter.clone());
    if let Some(tags) = read_persistent::<Vec<Symbol>>(env, &tags_key) {
        for tag in tags.iter() {
            remove_from_category(env, &tag, &reporter);
        }
        env.storage().persistent().remove(&tags_key);
    }
    let stake_key = DataKey::Stake(reporter.clone());
    if let Some(old_stake) = read_persistent::<i128>(env, &stake_key) {
        env.storage().persistent().remove(&stake_key);
        if old_stake > 0 {
            StakeChanged {
                reporter: reporter.clone(),
                old_stake,
                new_stake: 0,
            }
            .publish(env);
        }
    }
    index_remove(env, &reporter);
    bump_instance(env);
    ReporterRevoked { reporter }.publish(env);
}

#[contractimpl]
impl ReporterRegistry {
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        bump_instance(&env);
    }

    pub fn set_stake_requirement(env: Env, stake_asset: Address, min_stake_stroops: i128) {
        admin(&env).require_auth();
        if min_stake_stroops < 0 {
            panic_with_error!(&env, RegistryError::InvalidStakeAmount);
        }
        env.storage()
            .instance()
            .set(&DataKey::StakeAsset, &stake_asset);
        env.storage()
            .instance()
            .set(&DataKey::MinStakeStroops, &min_stake_stroops);
        bump_instance(&env);
        StakeRequirementSet {
            stake_asset,
            min_stake_stroops,
        }
        .publish(&env);
    }

    /// Self-registration as a SupplyPoster.
    pub fn register_reporter(env: Env, reporter: Address, name: String) {
        reporter.require_auth();
        check(&env, validate_name(&name));
        let key = DataKey::Reporter(reporter.clone());
        if env.storage().persistent().has(&key) {
            panic_with_error!(&env, RegistryError::ReporterAlreadyRegistered);
        }
        if !meets_minimum_stake(&env, &reporter) {
            panic_with_error!(&env, RegistryError::InsufficientStake);
        }
        let info = ReporterInfo {
            role: Role::SupplyPoster,
            name: name.clone(),
            added_at: env.ledger().timestamp(),
        };
        write_persistent(&env, &key, &info);
        index_add(&env, &reporter);
        bump_instance(&env);
        ReporterSet {
            reporter,
            role: Role::SupplyPoster,
            name,
        }
        .publish(&env);
    }

    pub fn set_reporter(env: Env, reporter: Address, role: Role, name: String) {
        admin(&env).require_auth();
        check(&env, validate_name(&name));
        write_reporter(&env, &reporter, role, &name);
        index_add(&env, &reporter);
        bump_instance(&env);
    }

    pub fn batch_register(env: Env, reporters: Vec<ReporterEntry>) {
        admin(&env).require_auth();
        if reporters.is_empty() {
            panic_with_error!(&env, RegistryError::EmptyBatch);
        }
        for entry in reporters.iter() {
            check(&env, validate_name(&entry.name));
        }
        for entry in reporters.iter() {
            write_reporter(&env, &entry.reporter, entry.role, &entry.name);
            index_add(&env, &entry.reporter);
        }
        bump_instance(&env);
    }

    /// Two-factor onboarding: admin proposes a pending registration.
    pub fn register_reporter_with_window(
        env: Env,
        reporter: Address,
        role: Role,
        name: String,
        confirm_window_ledgers: u32,
    ) {
        admin(&env).require_auth();
        check(&env, validate_name(&name));
        if confirm_window_ledgers == 0 {
            panic_with_error!(&env, RegistryError::InvalidConfirmWindow);
        }
        let expires_at_ledger = env
            .ledger()
            .sequence()
            .saturating_add(confirm_window_ledgers);
        let key = DataKey::PendingReporter(reporter.clone());
        let entry = PendingReporter {
            role,
            name: name.clone(),
            expires_at_ledger,
        };
        write_persistent(&env, &key, &entry);
        bump_instance(&env);
        ReporterRegistrationProposed {
            reporter,
            role,
            name,
            expires_at_ledger,
        }
        .publish(&env);
    }

    pub fn confirm_registration(env: Env, reporter: Address) {
        reporter.require_auth();
        let pending_key = DataKey::PendingReporter(reporter.clone());
        let pending = match read_persistent::<PendingReporter>(&env, &pending_key) {
            Some(pending) => pending,
            None => panic_with_error!(&env, RegistryError::PendingRegistrationNotFound),
        };
        if env.ledger().sequence() > pending.expires_at_ledger {
            panic_with_error!(&env, RegistryError::RegistrationExpired);
        }
        let threshold = endorsement_threshold_value(&env);
        if threshold > 0 && Self::endorsement_count(env.clone(), reporter.clone()) < threshold {
            panic_with_error!(&env, RegistryError::InsufficientEndorsements);
        }
        env.storage().persistent().remove(&pending_key);
        let key = DataKey::Reporter(reporter.clone());
        if !env.storage().persistent().has(&key)
            && whitelist_mode_enabled(&env)
            && !is_whitelisted_inner(&env, &reporter)
        {
            panic_with_error!(&env, RegistryError::NotWhitelisted);
        }
        let added_at = env
            .storage()
            .persistent()
            .get::<_, ReporterInfo>(&key)
            .map(|existing| existing.added_at)
            .unwrap_or_else(|| env.ledger().timestamp());
        let info = ReporterInfo {
            role: pending.role,
            name: pending.name.clone(),
            added_at,
        };
        write_persistent(&env, &key, &info);
        index_add(&env, &reporter);
        bump_instance(&env);
        ReporterRegistrationConfirmed {
            reporter,
            role: pending.role,
            name: pending.name,
        }
        .publish(&env);
    }

    pub fn cleanup_expired_registration(env: Env, reporter: Address) -> bool {
        let key = DataKey::PendingReporter(reporter.clone());
        let pending = match env.storage().persistent().get::<_, PendingReporter>(&key) {
            Some(pending) => pending,
            None => return false,
        };
        if env.ledger().sequence() <= pending.expires_at_ledger {
            return false;
        }
        env.storage().persistent().remove(&key);
        bump_instance(&env);
        ReporterRegistrationExpired { reporter }.publish(&env);
        true
    }

    pub fn revoke(env: Env, reporter: Address) {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        deregister_one(&env, reporter);
    }

    pub fn batch_deregister(env: Env, addresses: Vec<Address>) {
        admin(&env).require_auth();
        for reporter in addresses.iter() {
            if env
                .storage()
                .persistent()
                .has(&DataKey::Reporter(reporter.clone()))
            {
                deregister_one(&env, reporter);
            }
        }
    }

    pub fn top_up_stake(env: Env, reporter: Address, amount: i128) -> i128 {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        check(&env, validate_positive_amount(amount));
        let old_stake = read_stake(&env, &reporter);
        let new_stake = match old_stake.checked_add(amount) {
            Some(value) => value,
            None => panic_with_error!(&env, RegistryError::InvalidStakeAmount),
        };
        write_stake(&env, &reporter, old_stake, new_stake);
        new_stake
    }

    pub fn reduce_stake(env: Env, reporter: Address, amount: i128) -> i128 {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        check(&env, validate_positive_amount(amount));
        let old_stake = read_stake(&env, &reporter);
        if amount > old_stake {
            panic_with_error!(&env, RegistryError::InsufficientStake);
        }
        let new_stake = old_stake - amount;
        write_stake(&env, &reporter, old_stake, new_stake);
        new_stake
    }

    pub fn update_reporter_metadata(
        env: Env,
        reporter: Address,
        name: Option<Symbol>,
        website_uri: Option<String>,
        contact_hash: Option<Bytes>,
    ) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        check(&env, validate_metadata(&website_uri, &contact_hash));
        let key = DataKey::Metadata(reporter.clone());
        if name.is_none() && website_uri.is_none() && contact_hash.is_none() {
            env.storage().persistent().remove(&key);
        } else {
            let metadata = ReporterMetadata {
                name: name.clone(),
                website_uri: website_uri.clone(),
                contact_hash: contact_hash.clone(),
            };
            write_persistent(&env, &key, &metadata);
        }
        bump_instance(&env);
        ReporterMetadataUpdated {
            reporter,
            name,
            website_uri,
            contact_hash,
        }
        .publish(&env);
    }

    pub fn update_reporter_uri(env: Env, reporter: Address, new_uri: String) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        let key = DataKey::Metadata(reporter.clone());
        let existing = read_persistent::<ReporterMetadata>(&env, &key);
        let (name, contact_hash) = existing
            .map(|m| (m.name, m.contact_hash))
            .unwrap_or((None, None));
        check(
            &env,
            validate_metadata(&Some(new_uri.clone()), &contact_hash),
        );
        let metadata = ReporterMetadata {
            name: name.clone(),
            website_uri: Some(new_uri.clone()),
            contact_hash: contact_hash.clone(),
        };
        write_persistent(&env, &key, &metadata);
        bump_instance(&env);
        ReporterMetadataUpdated {
            reporter,
            name,
            website_uri: Some(new_uri),
            contact_hash,
        }
        .publish(&env);
    }

    pub fn update_reporter_tags(env: Env, reporter: Address, tags: Vec<Symbol>) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        if tags.len() > MAX_TAGS {
            panic_with_error!(&env, RegistryError::TooManyTags);
        }
        let mut deduped = Vec::new(&env);
        for tag in tags.iter() {
            if !deduped.contains(&tag) {
                deduped.push_back(tag);
            }
        }
        let key = DataKey::Tags(reporter.clone());
        let old_tags = read_persistent::<Vec<Symbol>>(&env, &key).unwrap_or_else(|| Vec::new(&env));
        for old in old_tags.iter() {
            if !deduped.contains(&old) {
                remove_from_category(&env, &old, &reporter);
            }
        }
        for tag in deduped.iter() {
            add_to_category(&env, &tag, &reporter);
        }
        write_persistent(&env, &key, &deduped);
        bump_instance(&env);
        ReporterTagsUpdated {
            reporter,
            tags: deduped,
        }
        .publish(&env);
    }

    pub fn set_reporter_name(env: Env, reporter: Address, name: Symbol) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        write_persistent(&env, &DataKey::ReporterDisplayName(reporter.clone()), &name);
        write_persistent(&env, &DataKey::DisplayName(reporter), &name);
        bump_instance(&env);
    }

    pub fn set_expiry(env: Env, reporter: Address, expires_at: u64) {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        write_persistent(&env, &DataKey::Expiry(reporter.clone()), &expires_at);
        bump_instance(&env);
        ReporterExpirySet {
            reporter,
            expires_at,
        }
        .publish(&env);
    }

    pub fn set_max_reporters(env: Env, max: u32) {
        admin(&env).require_auth();
        if max == 0 {
            panic_with_error!(&env, RegistryError::InvalidMaxReporters);
        }
        env.storage().instance().set(&DataKey::MaxReporters, &max);
        bump_instance(&env);
        MaxReportersSet { max }.publish(&env);
    }

    /// Set the probation window (seconds) for newly registered reporters.
    /// Zero disables probation.
    pub fn set_probation_period(env: Env, period_secs: u64) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::ProbationPeriod, &period_secs);
        bump_instance(&env);
        ProbationPeriodSet { period_secs }.publish(&env);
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
            None => panic_with_error!(&env, RegistryError::UpgradeNotProposed),
        };
        if env.ledger().sequence() < proposed.executable_at_ledger {
            panic_with_error!(&env, RegistryError::UpgradeDelayNotElapsed);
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
            None => panic_with_error!(&env, RegistryError::UpgradeNotProposed),
        };
        env.storage().instance().remove(&DataKey::PendingUpgrade);
        bump_instance(&env);
        UpgradeCancelled {
            wasm_hash: proposed.wasm_hash,
        }
        .publish(&env);
    }

    pub fn assign_role(env: Env, assignee: Address, tier: RegistryRole) {
        admin(&env).require_auth();
        write_persistent(&env, &DataKey::AccessRole(assignee.clone()), &tier);
        bump_instance(&env);
        RoleAssigned { assignee, tier }.publish(&env);
    }

    pub fn revoke_role(env: Env, assignee: Address) {
        admin(&env).require_auth();
        env.storage()
            .persistent()
            .remove(&DataKey::AccessRole(assignee.clone()));
        bump_instance(&env);
        RoleRevoked { assignee }.publish(&env);
    }

    pub fn set_dispute_quorum(env: Env, quorum: u32) {
        admin(&env).require_auth();
        if quorum == 0 {
            panic_with_error!(&env, RegistryError::InvalidQuorum);
        }
        env.storage()
            .instance()
            .set(&DataKey::DisputeQuorum, &quorum);
        bump_instance(&env);
        DisputeQuorumSet { quorum }.publish(&env);
    }

    pub fn dispute_report(env: Env, watcher: Address, report_id: BytesN<32>) -> DisputeStatus {
        watcher.require_auth();
        let now = env.ledger().timestamp();
        let key = DataKey::Dispute(report_id.clone());
        let mut record = match read_persistent::<DisputeRecord>(&env, &key) {
            Some(existing) => {
                if existing.status == DisputeStatus::Rejected {
                    panic_with_error!(&env, RegistryError::DisputeAlreadyRejected);
                }
                if now
                    > existing
                        .opened_at
                        .saturating_add(DISPUTE_HOLDING_PERIOD_SECS)
                {
                    panic_with_error!(&env, RegistryError::HoldingPeriodElapsed);
                }
                if existing.watchers.contains(&watcher) {
                    panic_with_error!(&env, RegistryError::DuplicateDispute);
                }
                existing
            }
            None => DisputeRecord {
                report_id: report_id.clone(),
                watchers: Vec::new(&env),
                opened_at: now,
                status: DisputeStatus::Held,
            },
        };
        record.watchers.push_back(watcher.clone());
        let dispute_count = record.watchers.len();
        let quorum = views::dispute_quorum_impl(&env);
        if dispute_count >= quorum {
            record.status = DisputeStatus::Rejected;
        }
        write_persistent(&env, &key, &record);
        bump_instance(&env);
        ReportDisputed {
            report_id: report_id.clone(),
            watcher,
            dispute_count,
        }
        .publish(&env);
        if record.status == DisputeStatus::Rejected {
            ReportRejected {
                report_id,
                dispute_count,
            }
            .publish(&env);
        }
        record.status
    }

    pub fn set_ledger(env: Env, ledger: Address) {
        admin(&env).require_auth();
        env.storage().instance().set(&DataKey::Ledger, &ledger);
        bump_instance(&env);
        LedgerSet { ledger }.publish(&env);
    }

    pub fn record_report_outcome(env: Env, ledger: Address, reporter: Address, accepted: bool) {
        let trusted: Option<Address> = env.storage().instance().get(&DataKey::Ledger);
        if trusted != Some(ledger.clone()) {
            panic_with_error!(&env, RegistryError::UntrustedLedger);
        }
        ledger.require_auth();
        require_registered(&env, &reporter);
        let old_score = read_score(&env, &reporter);
        let new_score = if accepted {
            old_score.saturating_add(1)
        } else {
            old_score.saturating_sub(1)
        };
        write_persistent(&env, &DataKey::Score(reporter.clone()), &new_score);
        bump_instance(&env);
        ReputationChanged {
            reporter,
            old_score,
            new_score,
        }
        .publish(&env);
    }
}

#[cfg(test)]
mod test;
