//! Reporter registry: decides which addresses may post reserve reports and
//! supply snapshots to the coverage ledger, and in which role.
#![no_std]

mod pointer;

use plimsoll_types::{
    grace_seconds, PendingReporter, PendingUpgrade, RegistryRole, ReporterEntry, ReporterInfo,
    ReporterMetadata, ReporterStatus, Role, DEFAULT_MAX_REPORTERS_PER_ASSET, INSTANCE_EXTEND_TO,
    INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD, UPGRADE_DELAY_LEDGERS,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token::TokenClient, Address, Bytes, BytesN, ContractExecutable, Env, String,
    Symbol, Vec,
};

const MAX_NAME_LEN: u32 = 64;
/// Maximum number of reporters returned in a single `reporters` call.
const MAX_REPORTERS_PAGE_LIMIT: u32 = 100;
const MAX_WEBSITE_URI_LEN: u32 = 256;
const MAX_CONTACT_HASH_LEN: u32 = 64;
/// Holding period (in seconds) within which distinct watcher disputes accrue
/// toward `dispute_quorum` (24 hours).
pub const DISPUTE_HOLDING_PERIOD_SECS: u64 = 86_400;

/// Score decay is off until an admin configures a window, so an existing
/// deployment reads exactly the scores it read before.
pub const DEFAULT_SCORE_DECAY_LEDGERS: u32 = 0;
/// Most category tags a reporter may self-assign at once.
const MAX_TAGS: u32 = 5;
/// Most endorsements one pending applicant may hold.
const MAX_ENDORSEMENTS_PER_APPLICANT: u32 = 16;

/// Contract version. Increment on every behavioural change.
const VERSION: u32 = 5;

// Contract metadata for `stellar contract info meta`
contractmeta!(key = "description", val = "Plimsoll Reporter Registry");
contractmeta!(
    key = "repository",
    val = "https://github.com/plimsoll-protocol/plimsoll-contracts"
);

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    StakeAsset,
    MinStakeStroops,
    Reporter(Address),
    /// Unix-timestamp at which the reporter's registration expires.
    Expiry(Address),
    /// Ledgers of grace after `Expiry` during which the reporter may still
    /// post. Absent means no grace at all.
    ReporterGraceLedgers(Address),
    DisplayName(Address),
    Metadata(Address),
    /// SHA-256 of the metadata document a reporter pins on IPFS.
    MetadataHash(Address),
    Stake(Address),
    PendingUpgrade,
    /// Explicit access tier assigned to an address via `assign_role`.
    AccessRole(Address),
    MaxReporters,
    DisputeQuorum,
    Dispute(BytesN<32>),
    PendingReporter(Address),
    /// A reporter's self-assigned category tags.
    Tags(Address),
    /// Reverse index: reporters currently holding a given category tag.
    Category(Symbol),
    /// The geographic jurisdiction a reporter publishes for compliance filtering.
    Jurisdiction(Address),
    /// Reverse index: reporters currently holding a jurisdiction tag.
    JurisdictionIndex(Symbol),
    /// The coverage-ledger contract trusted to report post/retract outcomes
    /// for reputation scoring.
    Ledger,
    /// A reporter's reputation score, before decay.
    Score(Address),
    /// The ledger at which a reporter's last report was accepted. Decay is
    /// measured from here.
    LastReportLedger(Address),
    /// How many ledgers of inactivity cost a reporter one point. Absent means
    /// `DEFAULT_SCORE_DECAY_LEDGERS`, which disables decay.
    ScoreDecayLedgers,
    /// Every reporter ever registered and not since revoked, in registration
    /// order. Append-only, so stored keys keep their discriminants.
    Reporters,
    /// Endorsers that have vouched for a pending applicant, in endorsement
    /// order.
    Endorsements(Address),
    /// Number of endorsements a pending applicant needs before
    /// `confirm_registration` succeeds. Absent means `0` (disabled).
    EndorsementThreshold,
    /// Unix timestamp of the reporter's last recorded activity.
    LastActivity(Address),
    /// Whether the reporter was warned during the current idle period.
    InactivityWarned(Address),
    /// Whether inactivity tracking suspended the reporter.
    InactivitySuspended(Address),
    /// Seconds of inactivity before automatic suspension. Zero disables it.
    InactivityThreshold,
    /// Seconds before the threshold at which the warning event fires.
    InactivityWarning,
    /// Whether registration is restricted to pre-approved addresses.
    WhitelistMode,
    /// An address pre-approved for registration while whitelist mode is on.
    Whitelisted(Address),
    /// Stake locked on a reporter's behalf by one delegator.
    Delegation(Address, Address),
    /// A permanent block on registering this address again.
    Banned(Address),
    /// Deposit receipts a reporter holds, one per unit of tracked stake.
    Receipt(Address),
    /// Sum of every reporter's `Receipt` balance.
    ReceiptSupply,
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
    InvalidMetadata = 7,
    InvalidMaxReporters = 8,
    EmptyBatch = 9,
    InvalidQuorum = 10,
    DuplicateDispute = 11,
    DisputeAlreadyRejected = 12,
    HoldingPeriodElapsed = 13,
    InvalidConfirmWindow = 14,
    PendingRegistrationNotFound = 15,
    RegistrationExpired = 16,
    TooManyTags = 17,
    UntrustedLedger = 18,
    TransferToAlreadyRegisteredReporter = 19,
    SelfTransfer = 20,
    AlreadyEndorsed = 21,
    EndorsementNotFound = 22,
    TooManyEndorsements = 23,
    InsufficientEndorsements = 24,
    SelfEndorsement = 25,
    InvalidInactivityPolicy = 26,
    NotWhitelisted = 27,
    ReporterBanned = 28,
    InvalidJurisdiction = 29,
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
pub struct ReporterGraceLedgersSet {
    #[topic]
    pub reporter: Address,
    pub grace_ledgers: u32,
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
pub struct WhitelistModeSet {
    pub enabled: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterWhitelisted {
    #[topic]
    pub reporter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterUnwhitelisted {
    #[topic]
    pub reporter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DelegationChanged {
    #[topic]
    pub reporter: Address,
    #[topic]
    pub delegator: Address,
    pub new_amount: i128,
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
pub struct ReporterTagsUpdated {
    #[topic]
    pub reporter: Address,
    pub tags: Vec<Symbol>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterJurisdictionSet {
    #[topic]
    pub reporter: Address,
    pub jurisdiction: Option<Symbol>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LedgerSet {
    #[topic]
    pub ledger: Address,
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
pub struct DisputeQuorumSet {
    pub quorum: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleRevoked {
    #[topic]
    pub assignee: Address,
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

fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| unreachable!("admin is set in the constructor"))
}

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn pending(env: &Env) -> Option<PendingUpgrade> {
    env.storage().instance().get(&DataKey::PendingUpgrade)
}

/// Addresses the registry has entries for, in the order they were first
/// registered. Reading an existing index extends its TTL like `get_reporter`.
fn reporters(env: &Env) -> Vec<Address> {
    let key = DataKey::Reporters;
    let index = env.storage().persistent().get::<_, Vec<Address>>(&key);
    if index.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    index.unwrap_or_else(|| Vec::new(env))
}

/// Store the index, or remove it when the last reporter is revoked so an empty
/// registry leaves nothing behind.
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

/// Append `reporter` to the index unless it is already there.
fn index_add(env: &Env, reporter: &Address) {
    let mut index = reporters(env);
    if !index.contains(reporter) {
        index.push_back(reporter.clone());
        write_reporters(env, &index);
    }
}

/// Remove `reporter` from the index, keeping the others in order.
fn index_remove(env: &Env, reporter: &Address) {
    let mut index = reporters(env);
    if let Some(position) = index.first_index_of(reporter) {
        index.remove(position);
        write_reporters(env, &index);
    }
}

/// The reporter's post-expiry grace window in ledgers, or zero when none was
/// set. Reading an existing window extends its TTL, like `get_reporter`.
fn grace_ledgers_of(env: &Env, reporter: &Address) -> u32 {
    let key = DataKey::ReporterGraceLedgers(reporter.clone());
    match env.storage().persistent().get::<_, u32>(&key) {
        Some(grace_ledgers) => {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
            grace_ledgers
        }
        None => 0,
    }
}

fn meets_minimum_stake(env: &Env, reporter: &Address) -> bool {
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

/// The admin's per-asset reporter cap, or `DEFAULT_MAX_REPORTERS_PER_ASSET`
/// while it has not been set. A registry upgraded from v0.1 has no stored
/// value, so it answers the default without a migration.
fn configured_max_reporters(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::MaxReporters)
        .unwrap_or(DEFAULT_MAX_REPORTERS_PER_ASSET)
}

fn inactivity_threshold_secs(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::InactivityThreshold)
        .unwrap_or(0)
}

fn inactivity_warning_secs(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::InactivityWarning)
        .unwrap_or(0)
}

fn read_last_activity(env: &Env, reporter: &Address) -> Option<u64> {
    let key = DataKey::LastActivity(reporter.clone());
    let at = env.storage().persistent().get::<_, u64>(&key);
    if at.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    at
}

/// Record `reporter` as active now and clear any warning or inactivity
/// suspension left from an earlier idle period.
fn touch_reporter_activity(env: &Env, reporter: &Address) {
    let key = DataKey::LastActivity(reporter.clone());
    env.storage()
        .persistent()
        .set(&key, &env.ledger().timestamp());
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    env.storage()
        .persistent()
        .remove(&DataKey::InactivityWarned(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::InactivitySuspended(reporter.clone()));
}

/// A reporter's last activity, falling back to `added_at` for a reporter
/// registered before activity tracking existed.
fn last_activity_for(env: &Env, reporter: &Address) -> u64 {
    if let Some(at) = read_last_activity(env, reporter) {
        return at;
    }
    env.storage()
        .persistent()
        .get::<_, ReporterInfo>(&DataKey::Reporter(reporter.clone()))
        .map(|info| info.added_at)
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

fn is_registered(env: &Env, reporter: &Address) -> bool {
    env.storage()
        .persistent()
        .has(&DataKey::Reporter(reporter.clone()))
}

fn endorsement_threshold_value(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::EndorsementThreshold)
        .unwrap_or(0)
}

fn stored_endorsements(env: &Env, applicant: &Address) -> Vec<Address> {
    let key = DataKey::Endorsements(applicant.clone());
    let stored = env.storage().persistent().get::<_, Vec<Address>>(&key);
    if stored.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    stored.unwrap_or_else(|| Vec::new(env))
}

/// Endorsers that still hold a registration, in endorsement order. A revoked
/// reporter's endorsement stops counting without a second admin action.
fn valid_endorsements(env: &Env, applicant: &Address) -> Vec<Address> {
    let stored = stored_endorsements(env, applicant);
    let mut valid = Vec::new(env);
    for endorser in stored.iter() {
        if is_registered(env, &endorser) && !valid.contains(&endorser) {
            valid.push_back(endorser);
        }
    }
    valid
}

fn write_endorsements(env: &Env, applicant: &Address, endorsers: &Vec<Address>) {
    let key = DataKey::Endorsements(applicant.clone());
    if endorsers.is_empty() {
        env.storage().persistent().remove(&key);
    } else {
        env.storage().persistent().set(&key, endorsers);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

/// Remove a reporter's registration, metadata and stake, emitting the same
/// events `revoke` does. Caller is responsible for the admin auth check.
/// Whether `reporter` is on the permanent ban list. Reading an existing entry
/// extends its TTL like `get_reporter`.
fn banned(env: &Env, reporter: &Address) -> bool {
    let key = DataKey::Banned(reporter.clone());
    let banned = env.storage().persistent().get::<_, bool>(&key);
    if banned.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    banned.unwrap_or(false)
}

fn deregister_one(env: &Env, reporter: Address) {
    let jurisdiction_key = DataKey::Jurisdiction(reporter.clone());
    if let Some(jurisdiction) = env
        .storage()
        .persistent()
        .get::<_, Symbol>(&jurisdiction_key)
    {
        remove_from_jurisdiction(env, &jurisdiction, &reporter);
        env.storage().persistent().remove(&jurisdiction_key);
    }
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
        .remove(&DataKey::MetadataHash(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&(soroban_sdk::symbol_short!("contact"), reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::LastActivity(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::InactivityWarned(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::InactivitySuspended(reporter.clone()));
    let stake_key = DataKey::Stake(reporter.clone());
    if let Some(old_stake) = env.storage().persistent().get::<_, i128>(&stake_key) {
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
    // The stake is gone, so the receipts that stood for it are burned too.
    settle_receipt(env, &reporter, 0);
    index_remove(env, &reporter);
    bump_instance(env);
    ReporterRevoked { reporter }.publish(env);
}

fn whitelist_mode_enabled(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::WhitelistMode)
        .unwrap_or(false)
}

fn is_whitelisted_inner(env: &Env, reporter: &Address) -> bool {
    let key = DataKey::Whitelisted(reporter.clone());
    let listed = env.storage().persistent().has(&key);
    if listed {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    listed
}

/// Store an i128 under `key`, removing the entry when the value falls to zero
/// so a fully withdrawn delegation leaves nothing behind.
fn write_value(env: &Env, key: &DataKey, value: i128) {
    if value == 0 {
        env.storage().persistent().remove(key);
    } else {
        env.storage().persistent().set(key, &value);
        env.storage()
            .persistent()
            .extend_ttl(key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

fn read_delegation(env: &Env, reporter: &Address, delegator: &Address) -> i128 {
    let key = DataKey::Delegation(reporter.clone(), delegator.clone());
    let amount = env.storage().persistent().get::<_, i128>(&key);
    if amount.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    amount.unwrap_or(0)
}

fn read_stake(env: &Env, reporter: &Address) -> i128 {
    let key = DataKey::Stake(reporter.clone());
    let stake = env.storage().persistent().get::<_, i128>(&key);
    if stake.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    stake.unwrap_or(0)
}

/// Move a persistent entry from one key to another, leaving the target
/// untouched when the source holds nothing. `V` is the stored type, so the
/// value round-trips without the caller naming it at each call site.
fn move_entry<K, V>(env: &Env, from: &K, to: &K)
where
    K: soroban_sdk::IntoVal<Env, soroban_sdk::Val> + Clone,
    V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val> + soroban_sdk::IntoVal<Env, soroban_sdk::Val>,
{
    if let Some(value) = env.storage().persistent().get::<K, V>(from) {
        env.storage().persistent().remove(from);
        env.storage().persistent().set(to, &value);
        env.storage()
            .persistent()
            .extend_ttl(to, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

fn add_to_category(env: &Env, tag: &Symbol, reporter: &Address) {
    let key = DataKey::Category(tag.clone());
    let mut index = env
        .storage()
        .persistent()
        .get::<_, Vec<Address>>(&key)
        .unwrap_or_else(|| Vec::new(env));
    if !index.contains(reporter) {
        index.push_back(reporter.clone());
        env.storage().persistent().set(&key, &index);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

fn remove_from_category(env: &Env, tag: &Symbol, reporter: &Address) {
    let key = DataKey::Category(tag.clone());
    let mut index = match env.storage().persistent().get::<_, Vec<Address>>(&key) {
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
        env.storage().persistent().set(&key, &index);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

fn add_to_jurisdiction(env: &Env, jurisdiction: &Symbol, reporter: &Address) {
    let key = DataKey::JurisdictionIndex(jurisdiction.clone());
    let mut index = env
        .storage()
        .persistent()
        .get::<_, Vec<Address>>(&key)
        .unwrap_or_else(|| Vec::new(env));
    if !index.contains(reporter) {
        index.push_back(reporter.clone());
        env.storage().persistent().set(&key, &index);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

fn remove_from_jurisdiction(env: &Env, jurisdiction: &Symbol, reporter: &Address) {
    let key = DataKey::JurisdictionIndex(jurisdiction.clone());
    let mut index = match env.storage().persistent().get::<_, Vec<Address>>(&key) {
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
        env.storage().persistent().set(&key, &index);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
}

fn read_score(env: &Env, reporter: &Address) -> i32 {
    let key = DataKey::Score(reporter.clone());
    let score = env.storage().persistent().get::<_, i32>(&key);
    if score.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    score.unwrap_or(0)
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
    bump_instance(env);
    StakeChanged {
        reporter: reporter.clone(),
        old_stake,
        new_stake,
    }
    .publish(env);
    settle_receipt(env, reporter, new_stake);
}

fn require_valid_name(env: &Env, name: &String) {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        panic_with_error!(env, RegistryError::InvalidName);
    }
}

/// Add a reporter, or change an existing reporter's role and name. Used by
/// both the single and the batch entry point, so the two can never drift.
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
    env.storage().persistent().set(&key, &info);
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    index_add(env, reporter);
    touch_reporter_activity(env, reporter);
    ReporterSet {
        reporter: reporter.clone(),
        role,
        name: name.clone(),
    }
    .publish(env);
}

#[contractimpl]
impl ReporterRegistry {
    /// Publish an indirect contact link. Empty input removes the pointer.
    pub fn set_contact(env: Env, reporter: Address, uri: String) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        if uri.len() > MAX_WEBSITE_URI_LEN {
            panic_with_error!(&env, RegistryError::InvalidMetadata);
        }
        let mut bytes = [0u8; MAX_WEBSITE_URI_LEN as usize];
        let value = &mut bytes[..uri.len() as usize];
        uri.copy_into_slice(value);
        if !pointer::valid(value) {
            panic_with_error!(&env, RegistryError::InvalidMetadata);
        }
        bump_instance(&env);
        let key = (soroban_sdk::symbol_short!("contact"), reporter);
        let storage = env.storage().persistent();
        if uri.is_empty() {
            storage.remove(&key);
        } else {
            storage.set(&key, &uri);
            storage.extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
    }

    /// The caller must treat the returned URI as untrusted.
    pub fn contact(env: Env, reporter: Address) -> Option<String> {
        Self::get_reporter(env.clone(), reporter.clone())?;
        let key = (soroban_sdk::symbol_short!("contact"), reporter);
        let storage = env.storage().persistent();
        let uri = storage.get(&key)?;
        storage.extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        Some(uri)
    }

    /// Initialises the registry with `admin` as the sole administrator.
    ///
    /// # Arguments
    /// * `admin` - the address that will control this contract
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        bump_instance(&env);
    }

    /// Returns the current administrator address.
    pub fn admin(env: Env) -> Address {
        admin(&env)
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

    pub fn min_stake_stroops(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::MinStakeStroops)
            .unwrap_or(0)
    }

    pub fn has_minimum_stake(env: Env, reporter: Address) -> bool {
        meets_minimum_stake(&env, &reporter)
    }

    /// Add a reporter, or change an existing reporter's role and name.
    ///
    /// If `reporter` already exists, `added_at` is preserved; otherwise it is
    /// set to the current ledger timestamp.
    ///
    /// # Arguments
    /// * `reporter` - the address being registered or updated
    /// * `role` - `Auditor`, `Transcriber`, or `SupplyPoster`
    /// * `name` - display name, 1–64 bytes
    ///
    /// # Errors
    /// * [`RegistryError::InvalidName`] when `name` is empty or longer than 64 bytes
    ///
    /// # Events
    /// * [`ReporterSet`] on success
    pub fn set_reporter(env: Env, reporter: Address, role: Role, name: String) {
        admin(&env).require_auth();
        require_valid_name(&env, &name);
        write_reporter(&env, &reporter, role, &name);
        bump_instance(&env);
    }

    /// Add or change many reporters in one transaction, so populating the
    /// registry does not take a transaction per reporter.
    ///
    /// Every entry is validated before the first one is written, and a failed
    /// call reverts the whole transaction, so the batch is all or nothing. The
    /// per-asset cap (`max_reporters`) is not a registry rule -- the registry
    /// does not know which assets a reporter will speak for -- so the coverage
    /// ledger applies it at post time and a batch cannot register its way past
    /// it.
    pub fn batch_register(env: Env, reporters: Vec<ReporterEntry>) {
        admin(&env).require_auth();
        if reporters.is_empty() {
            panic_with_error!(&env, RegistryError::EmptyBatch);
        }
        for entry in reporters.iter() {
            require_valid_name(&env, &entry.name);
        }
        for entry in reporters.iter() {
            write_reporter(&env, &entry.reporter, entry.role, &entry.name);
        }
        bump_instance(&env);
    }

    /// Create a pending reporter registration that the reporter must confirm
    /// within `confirm_window_ledgers` before becoming active.
    pub fn register_reporter(
        env: Env,
        reporter: Address,
        role: Role,
        name: String,
        confirm_window_ledgers: u32,
    ) {
        admin(&env).require_auth();
        if name.is_empty() || name.len() > MAX_NAME_LEN {
            panic_with_error!(&env, RegistryError::InvalidName);
        }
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
        env.storage().persistent().set(&key, &entry);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterRegistrationProposed {
            reporter,
            role,
            name,
            expires_at_ledger,
        }
        .publish(&env);
    }

    /// Confirm a pending reporter registration. Must be called by the reporter
    /// themselves before `expires_at_ledger`.
    pub fn confirm_registration(env: Env, reporter: Address) {
        reporter.require_auth();
        let pending_key = DataKey::PendingReporter(reporter.clone());
        let pending = env
            .storage()
            .persistent()
            .get::<_, PendingReporter>(&pending_key)
            .unwrap_or_else(|| panic_with_error!(&env, RegistryError::PendingRegistrationNotFound));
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
        env.storage().persistent().set(&key, &info);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        // A role or name change for an existing reporter is not a new entry.
        let mut index = reporters(&env);
        if !index.contains(&reporter) {
            index.push_back(reporter.clone());
            write_reporters(&env, &index);
        }
        touch_reporter_activity(&env, &reporter);
        bump_instance(&env);
        ReporterRegistrationConfirmed {
            reporter,
            role: pending.role,
            name: pending.name,
        }
        .publish(&env);
    }

    /// Remove an expired pending registration. Returns true if an expired
    /// entry was removed, false otherwise.
    pub fn cleanup_expired_registration(env: Env, reporter: Address) -> bool {
        let key = DataKey::PendingReporter(reporter.clone());
        let Some(pending) = env.storage().persistent().get::<_, PendingReporter>(&key) else {
            return false;
        };
        if env.ledger().sequence() <= pending.expires_at_ledger {
            return false;
        }
        env.storage().persistent().remove(&key);
        bump_instance(&env);
        ReporterRegistrationExpired { reporter }.publish(&env);
        true
    }

    /// Read a pending reporter registration if one exists and has not expired.
    pub fn get_pending_reporter(env: Env, reporter: Address) -> Option<PendingReporter> {
        let key = DataKey::PendingReporter(reporter);
        let pending = env.storage().persistent().get::<_, PendingReporter>(&key)?;
        if env.ledger().sequence() > pending.expires_at_ledger {
            return None;
        }
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        Some(pending)
    }

    /// Set the number of endorsement votes a pending applicant needs before
    /// `confirm_registration` accepts them. Zero (the default) disables the
    /// requirement, so an upgraded registry keeps its existing onboarding flow.
    pub fn set_endorsement_threshold(env: Env, threshold: u32) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::EndorsementThreshold, &threshold);
        bump_instance(&env);
        EndorsementThresholdSet { threshold }.publish(&env);
    }

    /// The endorsement threshold, or `0` when the requirement is disabled.
    pub fn endorsement_threshold(env: Env) -> u32 {
        endorsement_threshold_value(&env)
    }

    /// Vouch for a pending applicant. Only a registered reporter may endorse,
    /// and an address cannot endorse itself. The endorsement is recorded once
    /// per endorser; a later call fails with `AlreadyEndorsed`.
    ///
    /// The applicant must have a live pending registration. Endorsements stop
    /// counting when the endorser is later revoked.
    pub fn endorse(env: Env, endorser: Address, applicant: Address) -> u32 {
        endorser.require_auth();
        require_registered(&env, &endorser);
        if endorser == applicant {
            panic_with_error!(&env, RegistryError::SelfEndorsement);
        }
        let pending_key = DataKey::PendingReporter(applicant.clone());
        let pending: PendingReporter = match env.storage().persistent().get(&pending_key) {
            Some(pending) => pending,
            None => panic_with_error!(&env, RegistryError::PendingRegistrationNotFound),
        };
        if env.ledger().sequence() > pending.expires_at_ledger {
            panic_with_error!(&env, RegistryError::RegistrationExpired);
        }
        let mut endorsers = valid_endorsements(&env, &applicant);
        if endorsers.contains(&endorser) {
            panic_with_error!(&env, RegistryError::AlreadyEndorsed);
        }
        if endorsers.len() >= MAX_ENDORSEMENTS_PER_APPLICANT {
            panic_with_error!(&env, RegistryError::TooManyEndorsements);
        }
        endorsers.push_back(endorser.clone());
        let endorsement_count = endorsers.len();
        write_endorsements(&env, &applicant, &endorsers);
        bump_instance(&env);
        ReporterEndorsed {
            applicant,
            endorser,
            endorsement_count,
        }
        .publish(&env);
        endorsement_count
    }

    /// Withdraw an endorsement previously given to `applicant`. Fails with
    /// `EndorsementNotFound` when `endorser` has no stored endorsement for
    /// that applicant.
    pub fn withdraw_endorsement(env: Env, endorser: Address, applicant: Address) -> u32 {
        endorser.require_auth();
        let stored = stored_endorsements(&env, &applicant);
        if !stored.contains(&endorser) {
            panic_with_error!(&env, RegistryError::EndorsementNotFound);
        }
        let mut endorsers = valid_endorsements(&env, &applicant);
        let position = endorsers
            .iter()
            .position(|entry| entry == endorser)
            .and_then(|i| u32::try_from(i).ok());
        if let Some(position) = position {
            endorsers.remove(position);
        }
        let endorsement_count = endorsers.len();
        write_endorsements(&env, &applicant, &endorsers);
        bump_instance(&env);
        EndorsementWithdrawn {
            applicant,
            endorser,
            endorsement_count,
        }
        .publish(&env);
        endorsement_count
    }

    /// The endorsers that currently count for `applicant`: those still
    /// registered, in endorsement order.
    pub fn endorsements_of(env: Env, applicant: Address) -> Vec<Address> {
        valid_endorsements(&env, &applicant)
    }

    /// How many registered reporters currently endorse `applicant`.
    pub fn endorsement_count(env: Env, applicant: Address) -> u32 {
        valid_endorsements(&env, &applicant).len()
    }

    /// Remove a reporter from the registry.
    ///
    /// # Arguments
    /// * `reporter` - the address to revoke
    ///
    /// # Errors
    /// * [`RegistryError::ReporterNotFound`] when `reporter` is not registered
    ///
    /// # Events
    /// * [`ReporterRevoked`] on success
    pub fn revoke(env: Env, reporter: Address) {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        deregister_one(&env, reporter);
    }

    /// Permanently block `reporter` from registering again. Admin-gated and
    /// idempotent. A registered address is removed first, exactly as `revoke`
    /// would. There is no unban: the entry can only be read back with
    /// `is_banned`.
    ///
    /// # Events
    /// * [`ReporterRevoked`] when the address was registered, then
    ///   [`ReporterBanned`]
    pub fn ban_reporter(env: Env, reporter: Address) {
        admin(&env).require_auth();
        if env
            .storage()
            .persistent()
            .has(&DataKey::Reporter(reporter.clone()))
        {
            deregister_one(&env, reporter.clone());
        }
        let key = DataKey::Banned(reporter.clone());
        env.storage().persistent().set(&key, &true);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterBanned { reporter }.publish(&env);
    }

    /// Whether `reporter` is on the permanent ban list.
    pub fn is_banned(env: Env, reporter: Address) -> bool {
        banned(&env, &reporter)
    }

    /// Move a reporter's registration, and every piece of state keyed to it,
    /// from one address to another. Used when a reporter rotates keys: the
    /// registration keeps its `added_at`, stake, score and tags, so no
    /// standing is lost.
    ///
    /// Both addresses must authorise the call, as `transfer_admin` does: `from`
    /// because the registration and its stake are theirs to move, and `to`
    /// because the stake and any slashing exposure that comes with it must not
    /// be forced onto an unwilling address.
    ///
    /// # Arguments
    /// * `from` - the registered address to move the identity off
    /// * `to` - the address to move it to
    ///
    /// # Errors
    /// * [`RegistryError::ReporterNotFound`] when `from` is not registered
    /// * [`RegistryError::SelfTransfer`] when `from` == `to`
    /// * [`RegistryError::TransferToAlreadyRegisteredReporter`] when `to` is
    ///   already registered
    ///
    /// # Events
    /// * [`ReporterIdentityTransferred`] on success
    pub fn transfer_identity(env: Env, from: Address, to: Address) {
        // Checked before the auth calls: `require_auth` on one address twice
        // in a row is itself an invalid auth context, which would mask the
        // real reason the call is refused.
        if from == to {
            panic_with_error!(&env, RegistryError::SelfTransfer);
        }
        from.require_auth();
        to.require_auth();
        require_registered(&env, &from);
        if env
            .storage()
            .persistent()
            .has(&DataKey::Reporter(to.clone()))
        {
            panic_with_error!(&env, RegistryError::TransferToAlreadyRegisteredReporter);
        }

        // The registration itself, carrying `added_at` across so seniority is
        // preserved.
        let info: ReporterInfo = env
            .storage()
            .persistent()
            .get(&DataKey::Reporter(from.clone()))
            .expect("require_registered checked the registration exists");
        env.storage()
            .persistent()
            .remove(&DataKey::Reporter(from.clone()));
        env.storage()
            .persistent()
            .set(&DataKey::Reporter(to.clone()), &info);

        // Tags move with the reporter, so the category reverse index has to be
        // re-pointed one tag at a time.
        if let Some(tags) = env
            .storage()
            .persistent()
            .get::<_, Vec<Symbol>>(&DataKey::Tags(from.clone()))
        {
            for tag in tags.iter() {
                remove_from_category(&env, &tag, &from);
                add_to_category(&env, &tag, &to);
            }
            env.storage()
                .persistent()
                .remove(&DataKey::Tags(from.clone()));
            env.storage()
                .persistent()
                .set(&DataKey::Tags(to.clone()), &tags);
        }

        // Everything else keyed to the address, moved only when present so the
        // target does not gain empty entries. `Metadata` is deliberately not
        // moved: nothing in the contract writes it.
        move_entry::<_, i128>(
            &env,
            &DataKey::Stake(from.clone()),
            &DataKey::Stake(to.clone()),
        );
        move_entry::<_, i32>(
            &env,
            &DataKey::Score(from.clone()),
            &DataKey::Score(to.clone()),
        );
        move_entry::<_, u64>(
            &env,
            &DataKey::Expiry(from.clone()),
            &DataKey::Expiry(to.clone()),
        );
        move_entry::<_, Symbol>(
            &env,
            &DataKey::DisplayName(from.clone()),
            &DataKey::DisplayName(to.clone()),
        );
        if let Some(jurisdiction) = env
            .storage()
            .persistent()
            .get::<_, Symbol>(&DataKey::Jurisdiction(from.clone()))
        {
            remove_from_jurisdiction(&env, &jurisdiction, &from);
            add_to_jurisdiction(&env, &jurisdiction, &to);
            env.storage()
                .persistent()
                .remove(&DataKey::Jurisdiction(from.clone()));
            env.storage()
                .persistent()
                .set(&DataKey::Jurisdiction(to.clone()), &jurisdiction);
            env.storage().persistent().extend_ttl(
                &DataKey::Jurisdiction(to.clone()),
                PERSISTENT_THRESHOLD,
                PERSISTENT_EXTEND_TO,
            );
        }
        move_entry::<_, BytesN<32>>(
            &env,
            &DataKey::MetadataHash(from.clone()),
            &DataKey::MetadataHash(to.clone()),
        );
        move_entry::<_, RegistryRole>(
            &env,
            &DataKey::AccessRole(from.clone()),
            &DataKey::AccessRole(to.clone()),
        );
        move_entry::<_, String>(
            &env,
            &(soroban_sdk::symbol_short!("contact"), from.clone()),
            &(soroban_sdk::symbol_short!("contact"), to.clone()),
        );
        // A half-finished registration on the old address is meaningless once
        // the identity has moved.
        env.storage()
            .persistent()
            .remove(&DataKey::PendingReporter(from.clone()));

        index_remove(&env, &from);
        index_add(&env, &to);
        bump_instance(&env);
        let stake = env
            .storage()
            .persistent()
            .get::<_, i128>(&DataKey::Stake(to.clone()))
            .unwrap_or(0);
        ReporterIdentityTransferred { from, to, stake }.publish(&env);
    }

    /// Revoke every reporter in `addresses` that is currently registered.
    /// Addresses that are not registered are skipped rather than erroring,
    /// so a batch can be retried after a partial run without failing.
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

    /// How many reporters are currently active: every indexed address whose
    /// `Reporter(Address)` entry is still present. `revoke` drops the address
    /// from the index in the same transaction, so the two normally agree;
    /// checking the entry as well keeps the answer tied to the registrations
    /// if an index entry ever outlives its reporter.
    pub fn reporter_count(env: Env) -> u32 {
        let mut count = 0u32;
        for reporter in reporters(&env).iter() {
            if env.storage().persistent().has(&DataKey::Reporter(reporter)) {
                count += 1;
            }
        }
        count
    }

    /// Top up a registered reporter's tracked stake by `amount`.
    pub fn top_up_stake(env: Env, reporter: Address, amount: i128) -> i128 {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        if amount <= 0 {
            panic_with_error!(&env, RegistryError::InvalidStakeAmount);
        }
        let old_stake = read_stake(&env, &reporter);
        let new_stake = old_stake
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, RegistryError::InvalidStakeAmount));
        write_stake(&env, &reporter, old_stake, new_stake);
        new_stake
    }

    /// Reduce a registered reporter's tracked stake by `amount`.
    pub fn reduce_stake(env: Env, reporter: Address, amount: i128) -> i128 {
        admin(&env).require_auth();
        require_registered(&env, &reporter);
        if amount <= 0 {
            panic_with_error!(&env, RegistryError::InvalidStakeAmount);
        }
        let old_stake = read_stake(&env, &reporter);
        if amount > old_stake {
            panic_with_error!(&env, RegistryError::InsufficientStake);
        }
        let new_stake = old_stake - amount;
        write_stake(&env, &reporter, old_stake, new_stake);
        new_stake
    }

    /// A reporter's tracked stake, or `0` when none is recorded.
    /// Turn reporter whitelist mode on or off. When on, registering an
    /// address that is not whitelisted is refused; existing reporters are
    /// unaffected.
    pub fn set_whitelist_mode(env: Env, enabled: bool) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::WhitelistMode, &enabled);
        bump_instance(&env);
        WhitelistModeSet { enabled }.publish(&env);
    }

    /// Whether whitelist mode is on. Off until an admin turns it on, so an
    /// upgraded registry keeps registering as before without a migration.
    pub fn whitelist_mode(env: Env) -> bool {
        whitelist_mode_enabled(&env)
    }

    /// Pre-approve an address so it may be registered while whitelist mode is
    /// on. Approving does not register the address.
    pub fn whitelist_reporter(env: Env, reporter: Address) {
        admin(&env).require_auth();
        let key = DataKey::Whitelisted(reporter.clone());
        env.storage().persistent().set(&key, &true);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterWhitelisted { reporter }.publish(&env);
    }

    /// Remove an address from the whitelist. An existing registration is not
    /// revoked; this only blocks future registration of the address.
    ///
    /// # Errors
    /// * [`RegistryError::NotWhitelisted`] when the address is not listed
    pub fn unwhitelist_reporter(env: Env, reporter: Address) {
        admin(&env).require_auth();
        let key = DataKey::Whitelisted(reporter.clone());
        if !env.storage().persistent().has(&key) {
            panic_with_error!(&env, RegistryError::NotWhitelisted);
        }
        env.storage().persistent().remove(&key);
        bump_instance(&env);
        ReporterUnwhitelisted { reporter }.publish(&env);
    }

    pub fn is_whitelisted(env: Env, reporter: Address) -> bool {
        is_whitelisted_inner(&env, &reporter)
    }

    /// Lock tracked stake on a registered reporter's behalf. The delegator
    /// authorises the call and cannot withdraw more than it locked.
    ///
    /// # Errors
    /// * [`RegistryError::ReporterNotFound`] when `reporter` has no entry
    /// * [`RegistryError::InvalidStakeAmount`] when `amount` is not positive,
    ///   or the stake or delegation would overflow
    ///
    /// # Events
    /// * [`StakeChanged`] then [`DelegationChanged`]
    pub fn delegate_stake(env: Env, delegator: Address, reporter: Address, amount: i128) -> i128 {
        delegator.require_auth();
        if !env
            .storage()
            .persistent()
            .has(&DataKey::Reporter(reporter.clone()))
        {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        if amount <= 0 {
            panic_with_error!(&env, RegistryError::InvalidStakeAmount);
        }
        let old_stake = read_stake(&env, &reporter);
        let new_stake = old_stake
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, RegistryError::InvalidStakeAmount));
        let old_delegation = read_delegation(&env, &reporter, &delegator);
        let new_delegation = old_delegation
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, RegistryError::InvalidStakeAmount));
        write_value(&env, &DataKey::Stake(reporter.clone()), new_stake);
        settle_receipt(&env, &reporter, new_stake);
        write_value(
            &env,
            &DataKey::Delegation(reporter.clone(), delegator.clone()),
            new_delegation,
        );
        bump_instance(&env);
        StakeChanged {
            reporter: reporter.clone(),
            old_stake,
            new_stake,
        }
        .publish(&env);
        DelegationChanged {
            reporter,
            delegator,
            new_amount: new_delegation,
        }
        .publish(&env);
        new_stake
    }

    /// Withdraw tracked stake that `delegator` locked on `reporter`'s behalf.
    /// A delegator can only take back what it locked, so one delegator cannot
    /// withdraw another's contribution.
    ///
    /// # Errors
    /// * [`RegistryError::InvalidStakeAmount`] when `amount` is not positive
    /// * [`RegistryError::InsufficientStake`] when `amount` is more than this
    ///   delegator locked, or more than the reporter's tracked stake
    ///
    /// # Events
    /// * [`StakeChanged`] then [`DelegationChanged`]
    pub fn withdraw_delegated_stake(
        env: Env,
        delegator: Address,
        reporter: Address,
        amount: i128,
    ) -> i128 {
        delegator.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, RegistryError::InvalidStakeAmount);
        }
        let old_delegation = read_delegation(&env, &reporter, &delegator);
        if amount > old_delegation {
            panic_with_error!(&env, RegistryError::InsufficientStake);
        }
        // `revoke` zeroes a reporter's tracked stake but cannot find and clear
        // their delegations, so a delegation can outlive the stake it added
        // to. Clamping at zero lets the delegator still clear their own
        // record without driving the tracked stake negative.
        let old_stake = read_stake(&env, &reporter);
        let new_stake = old_stake.saturating_sub(amount).max(0);
        let new_delegation = old_delegation - amount;
        write_value(&env, &DataKey::Stake(reporter.clone()), new_stake);
        settle_receipt(&env, &reporter, new_stake);
        write_value(
            &env,
            &DataKey::Delegation(reporter.clone(), delegator.clone()),
            new_delegation,
        );
        bump_instance(&env);
        StakeChanged {
            reporter: reporter.clone(),
            old_stake,
            new_stake,
        }
        .publish(&env);
        DelegationChanged {
            reporter,
            delegator,
            new_amount: new_delegation,
        }
        .publish(&env);
        new_stake
    }

    /// The stake `delegator` currently has locked on `reporter`'s behalf.
    pub fn delegated_stake_of(env: Env, reporter: Address, delegator: Address) -> i128 {
        read_delegation(&env, &reporter, &delegator)
    }

    /// Deposit receipts `reporter` holds: one per unit of tracked stake, or
    /// `0` when none. Receipts are proof of a stake record, not a claim on
    /// funds: there is no transfer and the registry holds no money.
    pub fn receipt_balance(env: Env, reporter: Address) -> i128 {
        read_receipt(&env, &reporter)
    }

    /// Receipts outstanding across every reporter.
    pub fn receipt_supply(env: Env) -> i128 {
        read_receipt_supply(&env)
    }

    pub fn stake_of(env: Env, reporter: Address) -> i128 {
        read_stake(&env, &reporter)
    }

    /// Replace a registered reporter's optional public metadata. The reporter
    /// authorises the change; an admin cannot edit it on their behalf. A `None`
    /// field clears that field, and clearing all three removes the entry.
    pub fn update_reporter_metadata(
        env: Env,
        reporter: Address,
        name: Option<Symbol>,
        website_uri: Option<String>,
        contact_hash: Option<Bytes>,
    ) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        if let Some(uri) = website_uri.as_ref() {
            if uri.is_empty() || uri.len() > MAX_WEBSITE_URI_LEN {
                panic_with_error!(&env, RegistryError::InvalidMetadata);
            }
        }
        if let Some(hash) = contact_hash.as_ref() {
            if hash.is_empty() || hash.len() > MAX_CONTACT_HASH_LEN {
                panic_with_error!(&env, RegistryError::InvalidMetadata);
            }
        }

        let key = DataKey::Metadata(reporter.clone());
        if name.is_none() && website_uri.is_none() && contact_hash.is_none() {
            env.storage().persistent().remove(&key);
        } else {
            let metadata = ReporterMetadata {
                name: name.clone(),
                website_uri: website_uri.clone(),
                contact_hash: contact_hash.clone(),
            };
            env.storage().persistent().set(&key, &metadata);
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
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

    /// A reporter's optional metadata, or `None` when they have published
    /// none. Reading an existing entry extends its TTL like `get_reporter`.
    pub fn get_reporter_metadata(env: Env, reporter: Address) -> Option<ReporterMetadata> {
        let key = DataKey::Metadata(reporter);
        let metadata = env.storage().persistent().get::<_, ReporterMetadata>(&key);
        if metadata.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        metadata
    }

    /// Rotate a registered reporter's published website URI without
    /// disturbing their other metadata fields. The reporter authorises the
    /// change; an admin cannot do it on their behalf.
    pub fn update_reporter_uri(env: Env, reporter: Address, new_uri: String) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        if new_uri.is_empty() || new_uri.len() > MAX_WEBSITE_URI_LEN {
            panic_with_error!(&env, RegistryError::InvalidMetadata);
        }
        let key = DataKey::Metadata(reporter.clone());
        let existing = env.storage().persistent().get::<_, ReporterMetadata>(&key);
        let (name, contact_hash) = existing
            .map(|m| (m.name, m.contact_hash))
            .unwrap_or((None, None));
        let metadata = ReporterMetadata {
            name: name.clone(),
            website_uri: Some(new_uri.clone()),
            contact_hash: contact_hash.clone(),
        };
        env.storage().persistent().set(&key, &metadata);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterMetadataUpdated {
            reporter,
            name,
            website_uri: Some(new_uri),
            contact_hash,
        }
        .publish(&env);
    }

    /// Replace a registered reporter's self-assigned category tags (e.g.
    /// `bank`, `custodian`, `dex`), capped at `MAX_TAGS`. The reporter
    /// authorises the change. Duplicate tags are collapsed to one entry.
    pub fn update_reporter_tags(env: Env, reporter: Address, tags: Vec<Symbol>) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        if tags.len() > MAX_TAGS {
            panic_with_error!(&env, RegistryError::TooManyTags);
        }
        let mut deduped: Vec<Symbol> = Vec::new(&env);
        for tag in tags.iter() {
            if !deduped.contains(&tag) {
                deduped.push_back(tag);
            }
        }

        let key = DataKey::Tags(reporter.clone());
        let old_tags: Vec<Symbol> = env
            .storage()
            .persistent()
            .get::<_, Vec<Symbol>>(&key)
            .unwrap_or_else(|| Vec::new(&env));

        for tag in old_tags.iter() {
            if !deduped.contains(&tag) {
                remove_from_category(&env, &tag, &reporter);
            }
        }
        for tag in deduped.iter() {
            if !old_tags.contains(&tag) {
                add_to_category(&env, &tag, &reporter);
            }
        }

        if deduped.is_empty() {
            env.storage().persistent().remove(&key);
        } else {
            env.storage().persistent().set(&key, &deduped);
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        bump_instance(&env);
        ReporterTagsUpdated {
            reporter,
            tags: deduped,
        }
        .publish(&env);
    }

    /// A reporter's self-assigned category tags, or an empty list.
    pub fn get_reporter_tags(env: Env, reporter: Address) -> Vec<Symbol> {
        let key = DataKey::Tags(reporter);
        let tags = env.storage().persistent().get::<_, Vec<Symbol>>(&key);
        if tags.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        tags.unwrap_or_else(|| Vec::new(&env))
    }

    /// Every reporter address currently self-assigned to `tag`.
    pub fn get_reporters_by_category(env: Env, tag: Symbol) -> Vec<Address> {
        let key = DataKey::Category(tag);
        let index = env.storage().persistent().get::<_, Vec<Address>>(&key);
        if index.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        index.unwrap_or_else(|| Vec::new(&env))
    }

    /// Set or clear a registered reporter's geographic jurisdiction tag.
    pub fn set_reporter_jurisdiction(env: Env, reporter: Address, jurisdiction: Option<Symbol>) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        if jurisdiction.as_ref() == Some(&Symbol::new(&env, "")) {
            panic_with_error!(&env, RegistryError::InvalidJurisdiction);
        }
        let key = DataKey::Jurisdiction(reporter.clone());
        let old = env.storage().persistent().get::<_, Symbol>(&key);
        if let Some(old_jurisdiction) = old.as_ref() {
            remove_from_jurisdiction(&env, old_jurisdiction, &reporter);
        }
        match jurisdiction.as_ref() {
            Some(new_jurisdiction) => {
                env.storage().persistent().set(&key, new_jurisdiction);
                env.storage().persistent().extend_ttl(
                    &key,
                    PERSISTENT_THRESHOLD,
                    PERSISTENT_EXTEND_TO,
                );
                add_to_jurisdiction(&env, new_jurisdiction, &reporter);
            }
            None => env.storage().persistent().remove(&key),
        }
        bump_instance(&env);
        ReporterJurisdictionSet {
            reporter,
            jurisdiction,
        }
        .publish(&env);
    }

    /// Get a reporter's geographic jurisdiction tag, if set.
    pub fn get_reporter_jurisdiction(env: Env, reporter: Address) -> Option<Symbol> {
        let key = DataKey::Jurisdiction(reporter);
        let jurisdiction = env.storage().persistent().get::<_, Symbol>(&key);
        if jurisdiction.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        jurisdiction
    }

    /// Return every registered reporter currently carrying `jurisdiction`.
    pub fn get_reporters_by_jurisdiction(env: Env, jurisdiction: Symbol) -> Vec<Address> {
        let key = DataKey::JurisdictionIndex(jurisdiction);
        let reporters = env.storage().persistent().get::<_, Vec<Address>>(&key);
        if reporters.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        reporters.unwrap_or_else(|| Vec::new(&env))
    }

    /// Commit to the SHA-256 of a metadata document the reporter pins on IPFS,
    /// or clear the commitment with `None`. The reporter authorises the
    /// change; an admin cannot do it on their behalf.
    ///
    /// For a document stored as a single raw block (CIDv1, `raw` codec,
    /// sha2-256) this is also the digest inside its CID, so the CID can be
    /// derived from the hash alone.
    pub fn set_reporter_metadata_hash(
        env: Env,
        reporter: Address,
        metadata_hash: Option<BytesN<32>>,
    ) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        let key = DataKey::MetadataHash(reporter.clone());
        match metadata_hash.as_ref() {
            Some(hash) => {
                env.storage().persistent().set(&key, hash);
                env.storage().persistent().extend_ttl(
                    &key,
                    PERSISTENT_THRESHOLD,
                    PERSISTENT_EXTEND_TO,
                );
            }
            None => env.storage().persistent().remove(&key),
        }
        bump_instance(&env);
        ReporterMetadataHashSet {
            reporter,
            metadata_hash,
        }
        .publish(&env);
    }

    /// The metadata hash a reporter committed to, or `None`.
    pub fn get_reporter_metadata_hash(env: Env, reporter: Address) -> Option<BytesN<32>> {
        let key = DataKey::MetadataHash(reporter);
        let hash = env.storage().persistent().get::<_, BytesN<32>>(&key);
        if hash.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        hash
    }

    /// Whether `metadata`, the document's exact bytes as fetched from IPFS,
    /// hashes to what `reporter` committed to. `false` when there is no
    /// commitment. A contract cannot fetch from IPFS, so the caller supplies
    /// the bytes; a match proves integrity, not that the claims are true or
    /// that the document is still pinned.
    pub fn verify_reporter_metadata(env: Env, reporter: Address, metadata: Bytes) -> bool {
        match Self::get_reporter_metadata_hash(env.clone(), reporter) {
            Some(expected) => env.crypto().sha256(&metadata).to_bytes() == expected,
            None => false,
        }
    }

    /// Set a registered reporter's on-chain display name. Only the reporter
    /// can set it; a later call replaces it. `Symbol` caps it at 32
    /// characters.
    pub fn set_reporter_name(env: Env, reporter: Address, name: Symbol) {
        reporter.require_auth();
        let reporter_key = DataKey::Reporter(reporter.clone());
        if !env.storage().persistent().has(&reporter_key) {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        // Soroban symbols are limited to 32 bytes, which bounds this name at
        // 32 single-byte characters before the contract receives it.
        env.storage().persistent().extend_ttl(
            &reporter_key,
            PERSISTENT_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        let key = DataKey::DisplayName(reporter.clone());
        env.storage().persistent().set(&key, &name);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
    }

    /// A reporter's display name, or `None` when they have not set one.
    pub fn get_reporter_name(env: Env, reporter: Address) -> Option<Symbol> {
        let key = DataKey::DisplayName(reporter);
        let name = env.storage().persistent().get::<_, Symbol>(&key);
        if name.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        name
    }

    /// Returns the reporter's role only while the reporter is still active.
    /// A trial reporter whose approval has expired (see `set_expiry` /
    /// `is_reporter_active`) no longer holds a role, so it cannot post
    /// supply snapshots or reserve reports and its figures stop counting.
    pub fn role_of(env: Env, reporter: Address) -> Option<Role> {
        if !Self::is_reporter_active(env.clone(), reporter.clone()) {
            return None;
        }
        Self::get_reporter(env, reporter).map(|info| info.role)
    }

    /// Return the full reporter record for `reporter`, or `None` if not registered.
    ///
    /// # Arguments
    /// * `reporter` - the address to query
    pub fn get_reporter(env: Env, reporter: Address) -> Option<ReporterInfo> {
        let key = DataKey::Reporter(reporter);
        let info = env.storage().persistent().get::<_, ReporterInfo>(&key);
        if info.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        info
    }

    /// Up to `min(limit, 100)` indexed reporters from position `start`, in
    /// first-indexed order. Empty when `start` is past the end.
    pub fn reporters(env: Env, start: u32, limit: u32) -> Vec<Address> {
        let index = reporters(&env);
        let len = index.len();
        if start >= len {
            return Vec::new(&env);
        }
        let end = start
            .saturating_add(limit.min(MAX_REPORTERS_PAGE_LIMIT))
            .min(len);
        index.slice(start..end)
    }

    /// Set or update the Unix-timestamp after which `reporter` is considered
    /// inactive. The comparison in `is_reporter_active` is always against
    /// `env.ledger().timestamp()` (not `ledger().sequence()`).
    pub fn set_expiry(env: Env, reporter: Address, expires_at: u64) {
        admin(&env).require_auth();
        if !env
            .storage()
            .persistent()
            .has(&DataKey::Reporter(reporter.clone()))
        {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        let key = DataKey::Expiry(reporter.clone());
        env.storage().persistent().set(&key, &expires_at);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        // Renewal is an explicit reinstatement: clear an inactivity suspension
        // and restart the inactivity clock.
        touch_reporter_activity(&env, &reporter);
        bump_instance(&env);
        ReporterExpirySet {
            reporter,
            expires_at,
        }
        .publish(&env);
    }

    /// The registry-level cap on how many reporters one asset may hold. The
    /// coverage ledger reads it when a reporter posts for an asset for the
    /// first time.
    pub fn max_reporters(env: Env) -> u32 {
        configured_max_reporters(&env)
    }

    /// Set the per-asset reporter cap. Zero would stop every asset taking a
    /// new reporter, so it is refused; one is the tightest useful setting.
    pub fn set_max_reporters(env: Env, max: u32) {
        admin(&env).require_auth();
        if max == 0 {
            panic_with_error!(&env, RegistryError::InvalidMaxReporters);
        }
        env.storage().instance().set(&DataKey::MaxReporters, &max);
        bump_instance(&env);
        MaxReportersSet { max }.publish(&env);
    }

    /// Returns `true` when `reporter` may currently post: it exists in the
    /// registry, is not suspended for inactivity, and either has no expiry or
    /// is still inside its expiry's grace window. The expiry is compared
    /// against `env.ledger().timestamp()` (a Unix second-resolution clock),
    /// not against `ledger().sequence()`.
    ///
    /// This is [`ReporterRegistry::reporter_status`] reduced to a yes or no;
    /// read that instead to tell an active registration from one that has
    /// lapsed into its grace window.
    pub fn is_reporter_active(env: Env, reporter: Address) -> bool {
        Self::reporter_status(env, reporter) != ReporterStatus::Inactive
    }

    /// Whether `reporter` is `Active`, inside its post-expiry `GracePeriod`,
    /// or `Inactive`.
    ///
    /// A reporter with no expiry is `Active`; an unregistered, revoked or
    /// inactivity-suspended one is `Inactive`. From the expiry timestamp
    /// (inclusive) until `expires_at` plus the grace window set by
    /// [`ReporterRegistry::set_reporter_grace_ledgers`] (exclusive) it is
    /// `GracePeriod`, and `Inactive` thereafter. With no grace window set the
    /// expiry still locks the reporter out the moment it passes.
    pub fn reporter_status(env: Env, reporter: Address) -> ReporterStatus {
        if !env
            .storage()
            .persistent()
            .has(&DataKey::Reporter(reporter.clone()))
        {
            return ReporterStatus::Inactive;
        }
        if env
            .storage()
            .persistent()
            .get::<_, bool>(&DataKey::InactivitySuspended(reporter.clone()))
            .unwrap_or(false)
        {
            return ReporterStatus::Inactive;
        }
        let expires_at = match env
            .storage()
            .persistent()
            .get::<_, u64>(&DataKey::Expiry(reporter.clone()))
        {
            None => return ReporterStatus::Active,
            Some(expires_at) => expires_at,
        };
        let now = env.ledger().timestamp();
        if now < expires_at {
            return ReporterStatus::Active;
        }
        let grace_ends_at =
            expires_at.saturating_add(grace_seconds(grace_ledgers_of(&env, &reporter)));
        if now < grace_ends_at {
            ReporterStatus::GracePeriod
        } else {
            ReporterStatus::Inactive
        }
    }

    /// Give `reporter` `grace_ledgers` ledgers of grace after its registration
    /// expires, during which it may still post. Admin only. Zero removes the
    /// grace window, so the expiry takes effect immediately again.
    ///
    /// # Errors
    /// * [`RegistryError::ReporterNotFound`] when `reporter` is not registered
    ///
    /// # Events
    /// * [`ReporterGraceLedgersSet`] on success
    pub fn set_reporter_grace_ledgers(env: Env, reporter: Address, grace_ledgers: u32) {
        admin(&env).require_auth();
        let reporter_key = DataKey::Reporter(reporter.clone());
        if !env.storage().persistent().has(&reporter_key) {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        let key = DataKey::ReporterGraceLedgers(reporter.clone());
        env.storage().persistent().set(&key, &grace_ledgers);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        env.storage().persistent().extend_ttl(
            &reporter_key,
            PERSISTENT_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        bump_instance(&env);
        ReporterGraceLedgersSet {
            reporter,
            grace_ledgers,
        }
        .publish(&env);
    }

    /// The grace window, in ledgers, that `reporter` keeps after its
    /// registration expires. Zero when none was set.
    pub fn reporter_grace_ledgers(env: Env, reporter: Address) -> u32 {
        grace_ledgers_of(&env, &reporter)
    }

    /// Configure the inactivity lifecycle. `threshold_secs` is the idle time
    /// after which `check_reporter_inactivity` suspends a reporter; `0`
    /// disables inactivity tracking. `warning_secs` is how long before that
    /// threshold the warning event fires; `0` disables the warning.
    pub fn set_inactivity_policy(env: Env, threshold_secs: u64, warning_secs: u64) {
        admin(&env).require_auth();
        if warning_secs > threshold_secs {
            panic_with_error!(&env, RegistryError::InvalidInactivityPolicy);
        }
        env.storage()
            .instance()
            .set(&DataKey::InactivityThreshold, &threshold_secs);
        env.storage()
            .instance()
            .set(&DataKey::InactivityWarning, &warning_secs);
        bump_instance(&env);
        InactivityPolicySet {
            threshold_secs,
            warning_secs,
        }
        .publish(&env);
    }

    /// The configured inactivity threshold in seconds. `0` means disabled.
    pub fn inactivity_threshold(env: Env) -> u64 {
        inactivity_threshold_secs(&env)
    }

    /// The configured warning lead time in seconds. `0` means no warning
    /// event before suspension.
    pub fn inactivity_warning_secs(env: Env) -> u64 {
        inactivity_warning_secs(&env)
    }

    /// Record the caller as active now, refreshing the inactivity clock and
    /// lifting any warning or inactivity suspension. The reporter must still
    /// be registered.
    pub fn record_reporter_activity(env: Env, reporter: Address) {
        reporter.require_auth();
        require_registered(&env, &reporter);
        touch_reporter_activity(&env, &reporter);
        bump_instance(&env);
        ReporterActivityRecorded {
            reporter,
            last_active_at: env.ledger().timestamp(),
        }
        .publish(&env);
    }

    /// The reporter's last recorded activity timestamp, or the registration
    /// timestamp for a reporter first registered before activity tracking.
    /// `None` when the reporter is not registered.
    pub fn reporter_last_active(env: Env, reporter: Address) -> Option<u64> {
        if !env
            .storage()
            .persistent()
            .has(&DataKey::Reporter(reporter.clone()))
        {
            return None;
        }
        Some(last_activity_for(&env, &reporter))
    }

    /// Whether inactivity tracking has suspended `reporter`. This is separate
    /// from a trial expiry set with `set_expiry`; a suspended reporter is
    /// inactive until it records activity or the admin renews its expiry.
    pub fn is_inactivity_suspended(env: Env, reporter: Address) -> bool {
        env.storage()
            .persistent()
            .get::<_, bool>(&DataKey::InactivitySuspended(reporter))
            .unwrap_or(false)
    }

    /// Check a registered reporter for inactivity and advance its lifecycle.
    /// Permissionless: keepers may call it periodically. Returns `Active`
    /// when idle time is below the warning threshold, `Warning` inside the
    /// warning window before suspension, and `Suspended` once the threshold is
    /// reached. Each event fires once per idle period: repeated checks do not
    /// repeat a warning or suspension, and recorded activity starts a fresh
    /// period.
    pub fn check_reporter_inactivity(env: Env, reporter: Address) -> InactivityStatus {
        require_registered(&env, &reporter);
        let threshold = inactivity_threshold_secs(&env);
        if threshold == 0 {
            return InactivityStatus::Active;
        }
        let warning = inactivity_warning_secs(&env);
        let last_active_at = last_activity_for(&env, &reporter);
        let now = env.ledger().timestamp();
        let idle = now.saturating_sub(last_active_at);
        let suspend_key = DataKey::InactivitySuspended(reporter.clone());
        let warned_key = DataKey::InactivityWarned(reporter.clone());

        if idle >= threshold {
            if env
                .storage()
                .persistent()
                .get::<_, bool>(&suspend_key)
                .unwrap_or(false)
            {
                return InactivityStatus::Suspended;
            }
            env.storage().persistent().set(&suspend_key, &true);
            env.storage().persistent().extend_ttl(
                &suspend_key,
                PERSISTENT_THRESHOLD,
                PERSISTENT_EXTEND_TO,
            );
            env.storage().persistent().remove(&warned_key);
            bump_instance(&env);
            ReporterInactivitySuspended {
                reporter,
                last_active_at,
                suspended_at: now,
            }
            .publish(&env);
            return InactivityStatus::Suspended;
        }

        if warning > 0 {
            let warning_at = threshold.saturating_sub(warning);
            if idle >= warning_at {
                if !env
                    .storage()
                    .persistent()
                    .get::<_, bool>(&warned_key)
                    .unwrap_or(false)
                {
                    env.storage().persistent().set(&warned_key, &true);
                    env.storage().persistent().extend_ttl(
                        &warned_key,
                        PERSISTENT_THRESHOLD,
                        PERSISTENT_EXTEND_TO,
                    );
                    bump_instance(&env);
                    ReporterInactivityWarning {
                        reporter,
                        last_active_at,
                        suspend_at: last_active_at.saturating_add(threshold),
                    }
                    .publish(&env);
                }
                return InactivityStatus::Warning;
            }
        }

        if env.storage().persistent().has(&warned_key) {
            env.storage().persistent().remove(&warned_key);
        }
        InactivityStatus::Active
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
    ///
    /// # Arguments
    /// * `wasm_hash` - hash of the new wasm to install
    ///
    /// # Events
    /// * [`UpgradeProposed`] on success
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
    ///
    /// # Errors
    /// * [`RegistryError::UpgradeNotProposed`] when no upgrade has been proposed
    /// * [`RegistryError::UpgradeDelayNotElapsed`] when the delay has not yet passed
    ///
    /// # Events
    /// * [`UpgradeExecuted`] on success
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

    /// Cancel the pending upgrade.
    ///
    /// # Errors
    /// * [`RegistryError::UpgradeNotProposed`] when no upgrade has been proposed
    ///
    /// # Events
    /// * [`UpgradeCancelled`] on success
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

    /// Assign an explicit access tier to `assignee`. Requires admin auth.
    ///
    /// An explicit tier overrides the implicit `Reporter` tier that any address
    /// registered via `set_reporter` would otherwise have. Existing reporter
    /// records are unaffected.
    ///
    /// # Arguments
    /// * `assignee` - the address receiving the tier
    /// * `tier` - the `RegistryRole` tier to assign
    ///
    /// # Events
    /// * [`RoleAssigned`] on success
    pub fn assign_role(env: Env, assignee: Address, tier: RegistryRole) {
        admin(&env).require_auth();
        let key = DataKey::AccessRole(assignee.clone());
        env.storage().persistent().set(&key, &tier);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        RoleAssigned { assignee, tier }.publish(&env);
    }

    /// Set the number of distinct watchers that must dispute a report within the
    /// holding period to automatically reject it. Must be at least 1.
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

    /// Current dispute quorum (defaults to 1).
    pub fn dispute_quorum(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::DisputeQuorum)
            .unwrap_or(1)
    }

    /// Record a watcher's dispute against `report_id`. When `dispute_quorum`
    /// distinct watchers have disputed the same report within the holding
    /// period, the report is automatically rejected and `ReportRejected` is
    /// emitted.
    pub fn dispute_report(env: Env, watcher: Address, report_id: BytesN<32>) -> DisputeStatus {
        watcher.require_auth();
        let now = env.ledger().timestamp();
        let key = DataKey::Dispute(report_id.clone());
        let mut record = match env.storage().persistent().get::<_, DisputeRecord>(&key) {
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
        let quorum = Self::dispute_quorum(env.clone());
        if dispute_count >= quorum {
            record.status = DisputeStatus::Rejected;
        }

        env.storage().persistent().set(&key, &record);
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

    /// Name the coverage-ledger contract trusted to report post/retract
    /// outcomes via `record_report_outcome`. One ledger at a time; setting a
    /// new one replaces it. Admin-gated, since this grants that contract
    /// write access to every reporter's reputation score.
    pub fn set_ledger(env: Env, ledger: Address) {
        admin(&env).require_auth();
        env.storage().instance().set(&DataKey::Ledger, &ledger);
        bump_instance(&env);
        LedgerSet { ledger }.publish(&env);
    }

    /// The coverage-ledger contract trusted for reputation reporting, if set.
    pub fn ledger(env: Env) -> Option<Address> {
        env.storage().instance().get(&DataKey::Ledger)
    }

    /// Adjust a reporter's reputation score: `+1` for an accepted report
    /// (a successful `post_reserve`), `-1` for a disputed or retracted one
    /// (`retract_reserve`). Callable only by the trusted coverage-ledger
    /// contract, which authorises itself as the direct caller — a contract
    /// has no keypair to sign with, so this is the host's proof that the
    /// call genuinely came from that contract's own code and not a forged
    /// argument. `ledger` must match the address configured via
    /// `set_ledger`.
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
        let key = DataKey::Score(reporter.clone());
        env.storage().persistent().set(&key, &new_score);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        if accepted {
            // Decay runs from the last report the ledger accepted, so only a
            // successful post restarts the clock.
            let seen = DataKey::LastReportLedger(reporter.clone());
            env.storage()
                .persistent()
                .set(&seen, &env.ledger().sequence());
            env.storage().persistent().extend_ttl(
                &seen,
                PERSISTENT_THRESHOLD,
                PERSISTENT_EXTEND_TO,
            );
        }
        bump_instance(&env);
        ReputationChanged {
            reporter,
            old_score,
            new_score,
        }
        .publish(&env);
    }

    /// Remove the explicit access tier of `assignee`. Requires admin auth.
    ///
    /// If `assignee` is also a registered reporter, they revert to the implicit
    /// `Reporter` tier returned by `access_tier`. If not registered, their tier
    /// becomes `None`.
    ///
    /// This is a no-op when `assignee` has no explicit tier.
    ///
    /// # Arguments
    /// * `assignee` - the address whose explicit tier is removed
    ///
    /// # Events
    /// * [`RoleRevoked`] on success
    pub fn revoke_role(env: Env, assignee: Address) {
        admin(&env).require_auth();
        env.storage()
            .persistent()
            .remove(&DataKey::AccessRole(assignee.clone()));
        bump_instance(&env);
        RoleRevoked { assignee }.publish(&env);
    }

    /// Return the access tier of `address`.
    ///
    /// An explicit tier set via `assign_role` takes precedence. If none is set,
    /// any address registered via `set_reporter` is treated as `Reporter` tier.
    /// Returns `None` for addresses with neither.
    ///
    /// # Arguments
    /// * `address` - the address to query
    pub fn access_tier(env: Env, address: Address) -> Option<RegistryRole> {
        let key = DataKey::AccessRole(address.clone());
        if let Some(tier) = env.storage().persistent().get::<_, RegistryRole>(&key) {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
            return Some(tier);
        }
        if env.storage().persistent().has(&DataKey::Reporter(address)) {
            return Some(RegistryRole::Reporter);
        }
        None
    }

    /// Return the dispute record for `report_id`, if any.
    pub fn get_dispute(env: Env, report_id: BytesN<32>) -> Option<DisputeRecord> {
        let key = DataKey::Dispute(report_id);
        let record = env.storage().persistent().get::<_, DisputeRecord>(&key);
        if record.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        record
    }

    /// A reporter's reputation score, or `0` when no outcome has ever been
    /// recorded for them. Stored independently of `ReporterInfo`, so every
    /// existing reporter entry reads as score `0` with no migration needed.
    pub fn get_reporter_score(env: Env, reporter: Address) -> i32 {
        effective_score(&env, &reporter)
    }

    /// The reporter's score as stored, before any decay. `get_reporter_score`
    /// is what callers should judge a reporter by; this is here to show where
    /// a decayed figure came from.
    pub fn stored_reporter_score(env: Env, reporter: Address) -> i32 {
        read_score(&env, &reporter)
    }

    /// The ledger at which the reporter's last report was accepted, if the
    /// registry has seen one.
    pub fn last_report_ledger(env: Env, reporter: Address) -> Option<u32> {
        read_last_report_ledger(&env, &reporter)
    }

    /// Set how many ledgers of inactivity cost a reporter one point of
    /// reputation. Zero disables decay. Stored scores are untouched: the
    /// window only changes what `get_reporter_score` computes.
    pub fn set_score_decay_ledgers(env: Env, decay_ledgers: u32) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::ScoreDecayLedgers, &decay_ledgers);
        bump_instance(&env);
        ScoreDecayUpdated { decay_ledgers }.publish(&env);
    }

    /// The configured decay window in ledgers. Zero means decay is off.
    pub fn score_decay_ledgers(env: Env) -> u32 {
        configured_score_decay(&env)
    }
}

#[cfg(test)]
mod test;
