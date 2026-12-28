//! Reporter registry: decides which addresses may post reserve reports and
//! supply snapshots to the coverage ledger, and in which role.
#![no_std]

use plimsoll_types::{
    AdminAction, PendingAdminAction, PendingUpgrade, ReporterInfo, ReporterMetadata, Role,
    ADMIN_ACTION_DELAY_LEDGERS, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO,
    PERSISTENT_THRESHOLD, UPGRADE_DELAY_LEDGERS,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error,
    token::TokenClient, Address, Bytes, BytesN, ContractExecutable, Env, String, Symbol,
};

const MAX_NAME_LEN: u32 = 64;
const MAX_WEBSITE_URI_LEN: u32 = 256;
const MAX_CONTACT_HASH_LEN: u32 = 64;

const MAX_WEBSITE_URI_LEN: u32 = 256;
const MAX_CONTACT_HASH_LEN: u32 = 64;

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    StakeAsset,
    MinStakeStroops,
    Reporter(Address),
    Metadata(Address),
    /// SHA-256 of the metadata document a reporter pins on IPFS.
    MetadataHash(Address),
    Stake(Address),
    PendingReporter(Address),
    PendingUpgrade,
    PendingAdminAction(u64),
    AdminActionSeq,
}

/// An open governance vote to admit `candidate` as a registry admin.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminProposal {
    pub proposer: Address,
    pub candidate: Address,
    pub votes: Vec<Address>,
    pub created_at_ledger: u32,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum RegistryError {
    ReporterNotFound = 1,
    InvalidName = 2,
    UpgradeNotProposed = 3,
    UpgradeDelayNotElapsed = 4,
    InvalidMetadata = 5,
    InvalidStakeAmount = 6,
    InsufficientStake = 7,
    ReporterAlreadyRegistered = 8,
    AdminActionNotFound = 9,
    AdminActionDelayNotElapsed = 10,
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
pub struct AdminActionProposed {
    #[topic]
    pub action_id: u64,
    pub executable_at_ledger: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminActionExecuted {
    #[topic]
    pub action_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminActionCancelled {
    #[topic]
    pub action_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminProposed {
    #[topic]
    pub proposer: Address,
    #[topic]
    pub candidate: Address,
    pub created_at_ledger: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminVoteCast {
    #[topic]
    pub voter: Address,
    #[topic]
    pub candidate: Address,
    pub votes: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminAdmitted {
    #[topic]
    pub candidate: Address,
    pub votes: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminVoteQuorumSet {
    pub quorum: u32,
}

#[contract]
pub struct ReporterRegistry;

fn admin_vote_quorum(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::AdminVoteQuorum)
        .unwrap_or(1)
}

fn reporter_is_active(env: &Env, reporter: &Address) -> bool {
    if !env
        .storage()
        .persistent()
        .has(&DataKey::Reporter(reporter.clone()))
    {
        return false;
    }
    if let Some(expires_at) = env
        .storage()
        .persistent()
        .get::<_, u64>(&DataKey::Expiry(reporter.clone()))
    {
        return env.ledger().timestamp() < expires_at;
    }
    true
}

fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .expect("admin is set in the constructor")
}

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn pending(env: &Env) -> Option<PendingUpgrade> {
    env.storage().instance().get(&DataKey::PendingUpgrade)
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
}

fn apply_set_stake_requirement(env: &Env, stake_asset: Address, min_stake_stroops: i128) {
    if min_stake_stroops < 0 {
        panic_with_error!(env, RegistryError::InvalidStakeAmount);
    }
    env.storage()
        .instance()
        .set(&DataKey::StakeAsset, &stake_asset);
    env.storage()
        .instance()
        .set(&DataKey::MinStakeStroops, &min_stake_stroops);
    bump_instance(env);
    StakeRequirementSet {
        stake_asset,
        min_stake_stroops,
    }
    .publish(env);
}

fn apply_set_reporter(env: &Env, reporter: Address, role: Role, name: String) {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        panic_with_error!(env, RegistryError::InvalidName);
    }
    let key = DataKey::Reporter(reporter.clone());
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
    bump_instance(env);
    ReporterSet {
        reporter,
        role,
        name,
    }
    .publish(env);
}

fn apply_revoke(env: &Env, reporter: Address) {
    require_registered(env, &reporter);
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

fn apply_top_up_stake(env: &Env, reporter: Address, amount: i128) -> i128 {
    require_registered(env, &reporter);
    if amount <= 0 {
        panic_with_error!(env, RegistryError::InvalidStakeAmount);
    }
    let old_stake = read_stake(env, &reporter);
    let new_stake = old_stake
        .checked_add(amount)
        .unwrap_or_else(|| panic_with_error!(env, RegistryError::InvalidStakeAmount));
    write_stake(env, &reporter, old_stake, new_stake);
    new_stake
}

fn apply_reduce_stake(env: &Env, reporter: Address, amount: i128) -> i128 {
    require_registered(env, &reporter);
    if amount <= 0 {
        panic_with_error!(env, RegistryError::InvalidStakeAmount);
    }
    let old_stake = read_stake(env, &reporter);
    if amount > old_stake {
        panic_with_error!(env, RegistryError::InsufficientStake);
    }
    let new_stake = old_stake - amount;
    write_stake(env, &reporter, old_stake, new_stake);
    new_stake
}

/// Remove one reporter's entries and publish its events. The caller checks
/// the admin authority.
fn deregister_one(env: &Env, reporter: Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::Reporter(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::Metadata(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::Expiry(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::PendingReporter(reporter.clone()));
    env.storage()
        .persistent()
        .remove(&DataKey::ReporterDisplayName(reporter.clone()));

    let tag_key = DataKey::Tags(reporter.clone());
    if let Some(tags) = env.storage().persistent().get::<_, Vec<Symbol>>(&tag_key) {
        for tag in tags.iter() {
            remove_from_category(env, &tag, &reporter);
        }
        env.storage().persistent().remove(&tag_key);
    }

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

    pub fn admin(env: Env) -> Address {
        admin(&env)
    }

    pub fn set_stake_requirement(env: Env, stake_asset: Address, min_stake_stroops: i128) {
        admin(&env).require_auth();
        apply_set_stake_requirement(&env, stake_asset, min_stake_stroops);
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

    pub fn register_reporter(env: Env, reporter: Address, name: String) {
        reporter.require_auth();
        if name.is_empty() || name.len() > MAX_NAME_LEN {
            panic_with_error!(&env, RegistryError::InvalidName);
        }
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
        env.storage().persistent().set(&key, &info);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterSet {
            reporter,
            role: Role::SupplyPoster,
            name,
        }
        .publish(&env);
    }

    /// Add a reporter, or change an existing reporter's role and name.
    pub fn set_reporter(env: Env, reporter: Address, role: Role, name: String) {
        admin(&env).require_auth();
        apply_set_reporter(&env, reporter, role, name);
    }

    pub fn revoke(env: Env, reporter: Address) {
        admin(&env).require_auth();
        apply_revoke(&env, reporter);
    }

    /// Top up a registered reporter's tracked stake by `amount`.
    pub fn top_up_stake(env: Env, reporter: Address, amount: i128) -> i128 {
        admin(&env).require_auth();
        apply_top_up_stake(&env, reporter, amount)
    }

    /// Reduce a registered reporter's tracked stake by `amount`.
    pub fn reduce_stake(env: Env, reporter: Address, amount: i128) -> i128 {
        admin(&env).require_auth();
        apply_reduce_stake(&env, reporter, amount)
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

    /// A reporter's optional metadata, or `None` when none is published.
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

    pub fn role_of(env: Env, reporter: Address) -> Option<Role> {
        if !Self::is_reporter_active(env.clone(), reporter.clone()) {
            return None;
        }
        Self::get_reporter(env, reporter).map(|info| info.role)
    }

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

    /// Queue an administrative write to run after the 24-hour time lock.
    pub fn propose_admin_action(env: Env, action: AdminAction) -> u64 {
        admin(&env).require_auth();
        match &action {
            AdminAction::SetReporter(_, _, name) => {
                if name.is_empty() || name.len() > MAX_NAME_LEN {
                    panic_with_error!(&env, RegistryError::InvalidName);
                }
            }
            AdminAction::SetStakeRequirement(_, min_stake_stroops) => {
                if *min_stake_stroops < 0 {
                    panic_with_error!(&env, RegistryError::InvalidStakeAmount);
                }
            }
            AdminAction::TopUpStake(_, amount) | AdminAction::ReduceStake(_, amount) => {
                if *amount <= 0 {
                    panic_with_error!(&env, RegistryError::InvalidStakeAmount);
                }
            }
            AdminAction::Revoke(_) | AdminAction::TransferAdmin(_) => {}
        }
        let action_id = env
            .storage()
            .instance()
            .get::<_, u64>(&DataKey::AdminActionSeq)
            .unwrap_or(0)
            .checked_add(1)
            .expect("admin action id overflows u64");
        let executable_at_ledger = env
            .ledger()
            .sequence()
            .saturating_add(ADMIN_ACTION_DELAY_LEDGERS);
        env.storage()
            .instance()
            .set(&DataKey::AdminActionSeq, &action_id);
        let key = DataKey::PendingAdminAction(action_id);
        env.storage().persistent().set(
            &key,
            &PendingAdminAction {
                action,
                executable_at_ledger,
            },
        );
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        // Renewal is an explicit reinstatement: clear an inactivity suspension
        // and restart the inactivity clock.
        touch_reporter_activity(&env, &reporter);
        bump_instance(&env);
        AdminActionProposed {
            action_id,
            executable_at_ledger,
        }
        .publish(&env);
        action_id
    }

    /// Apply a queued administrative write once its 24-hour delay has passed.
    pub fn execute_admin_action(env: Env, action_id: u64) {
        admin(&env).require_auth();
        let key = DataKey::PendingAdminAction(action_id);
        let pending = match env
            .storage()
            .persistent()
            .get::<_, PendingAdminAction>(&key)
        {
            Some(pending) => pending,
            None => panic_with_error!(&env, RegistryError::AdminActionNotFound),
        };
        if env.ledger().sequence() < pending.executable_at_ledger {
            panic_with_error!(&env, RegistryError::AdminActionDelayNotElapsed);
        }
        match pending.action.clone() {
            AdminAction::SetReporter(reporter, role, name) => {
                apply_set_reporter(&env, reporter, role, name)
            }
            AdminAction::Revoke(reporter) => apply_revoke(&env, reporter),
            AdminAction::SetStakeRequirement(stake_asset, min_stake_stroops) => {
                apply_set_stake_requirement(&env, stake_asset, min_stake_stroops)
            }
            AdminAction::TopUpStake(reporter, amount) => {
                apply_top_up_stake(&env, reporter, amount);
            }
            AdminAction::ReduceStake(reporter, amount) => {
                apply_reduce_stake(&env, reporter, amount);
            }
            AdminAction::TransferAdmin(new_admin) => {
                new_admin.require_auth();
                env.storage().instance().set(&DataKey::Admin, &new_admin);
                bump_instance(&env);
                AdminTransferred { new_admin }.publish(&env);
            }
        }
        env.storage().persistent().remove(&key);
        bump_instance(&env);
        AdminActionExecuted { action_id }.publish(&env);
    }

    /// Cancel a queued administrative write before it runs.
    pub fn cancel_admin_action(env: Env, action_id: u64) {
        admin(&env).require_auth();
        let key = DataKey::PendingAdminAction(action_id);
        if !env.storage().persistent().has(&key) {
            panic_with_error!(&env, RegistryError::AdminActionNotFound);
        }
        env.storage().persistent().remove(&key);
        bump_instance(&env);
        AdminActionCancelled { action_id }.publish(&env);
    }

    /// Read a queued administrative write by id.
    pub fn get_admin_action(env: Env, action_id: u64) -> Option<PendingAdminAction> {
        let key = DataKey::PendingAdminAction(action_id);
        let pending = env
            .storage()
            .persistent()
            .get::<_, PendingAdminAction>(&key);
        if pending.is_some() {
            env.storage()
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
        pending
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

    /// Install the pending wasm once its delay has elapsed.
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
