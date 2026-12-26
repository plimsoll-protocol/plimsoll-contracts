//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger. Large
//! withdrawals require a secondary approver, regardless of coverage status.
#![no_std]

mod audit;
mod health;

pub use audit::{AuditAction, AuditEntry};

use plimsoll_types::{
    coverage_bps, CoverageLedgerClient, Tier, WithdrawalRequest, INSTANCE_EXTEND_TO,
    INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token, Address, Env, Vec,
};

/// Contract version. Increment on every behavioural change.
const VERSION: u32 = 2;

/// Most reserve snapshots kept on-chain. The ring is deliberately small:
/// events carry the full history, snapshots are an auditor convenience for
/// recent ledgers only.
pub const MAX_RESERVE_SNAPSHOTS: u32 = 32;

// Contract metadata for `stellar contract info meta`
contractmeta!(key = "description", val = "Plimsoll Covered Vault");
contractmeta!(
    key = "repository",
    val = "https://github.com/plimsoll-protocol/plimsoll-contracts"
);

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultConfig {
    pub admin: Address,
    pub ledger: Address,
    pub asset: Address,
    pub min_bps: u32,
    pub max_age: u64,
    pub min_tier: Tier,
    pub approver: Address,
    pub large_withdrawal_threshold: i128,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    Config,
    Balance(Address),
    WithdrawalQueue,
    PendingAdmin,
    WithdrawalDelay,
    PendingWithdrawal(Address),
    /// Whether the reserve denomination whitelist gates deposits. Absent
    /// means disabled, so vaults deployed before the whitelist keep
    /// accepting their configured asset until an admin opts in.
    ReserveWhitelistEnabled,
    /// One approved reserve denomination.
    ApprovedReserve(Address),
    /// Bounded ring of recent reserve snapshots, oldest first.
    ReserveSnapshots,
}

/// The vault's reserve position as recorded at one ledger: the configured
/// asset and the vault's whole token balance at that moment.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveSnapshot {
    pub asset: Address,
    pub total_reserves: i128,
    pub ledger: u32,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingWithdrawal {
    amount: i128,
    available_at: u64,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum VaultError {
    InvalidAmount = 1,
    NotCovered = 2,
    InsufficientBalance = 3,
    InvalidThreshold = 4,
    NoPendingAdmin = 5,
    InvalidDelay = 6,
    NoPendingWithdrawal = 7,
    WithdrawalDelayNotElapsed = 8,
    ReserveAssetNotApproved = 9,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deposited {
    #[topic]
    pub from: Address,
    pub amount: i128,
    pub balance_after: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Withdrawn {
    #[topic]
    pub to: Address,
    pub amount: i128,
    pub balance_after: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawalQueued {
    #[topic]
    pub to: Address,
    pub amount: i128,
    pub available_at: u64,
}

/// The asset is not covered by the vault's config after a deposit that
/// succeeded, so a keeper watching this vault can restate reserves.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverageDropped {
    #[topic]
    pub asset: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultAdminProposed {
    #[topic]
    pub new_admin: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultAdminTransferred {
    #[topic]
    pub old_admin: Address,
    #[topic]
    pub new_admin: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThresholdsUpdated {
    pub old_min_bps: u32,
    pub old_max_age: u64,
    pub old_min_tier: Tier,
    pub new_min_bps: u32,
    pub new_max_age: u64,
    pub new_min_tier: Tier,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveApprovalChanged {
    #[topic]
    pub asset: Address,
    pub approved: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveWhitelistToggled {
    pub enabled: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveSnapshotRecorded {
    #[topic]
    pub asset: Address,
    pub total_reserves: i128,
    pub ledger: u32,
}

#[contract]
pub struct CoveredVault;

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

fn config(env: &Env) -> VaultConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .unwrap_or_else(|| unreachable!("config is set in the constructor"))
}

fn read_withdrawal_queue(env: &Env) -> Vec<WithdrawalRequest> {
    env.storage()
        .persistent()
        .get::<_, Vec<WithdrawalRequest>>(&DataKey::WithdrawalQueue)
        .unwrap_or_else(|| Vec::new(env))
}

fn write_withdrawal_queue(env: &Env, queue: &Vec<WithdrawalRequest>) {
    env.storage()
        .persistent()
        .set(&DataKey::WithdrawalQueue, queue);
    env.storage().persistent().extend_ttl(
        &DataKey::WithdrawalQueue,
        PERSISTENT_THRESHOLD,
        PERSISTENT_EXTEND_TO,
    );
}

/// Admin-gated: add a pending delayed withdrawal request.
fn add_withdrawal_request(env: &Env, requester: Address, amount: i128, unlock_ledger: u32) {
    let mut queue = read_withdrawal_queue(env);
    queue.push_back(WithdrawalRequest {
        requester,
        amount,
        unlock_ledger,
    });
    write_withdrawal_queue(env, &queue);
}

/// Return all pending withdrawal requests (paginated via cursor/limit).
fn get_withdrawal_queue(env: &Env, cursor: Option<u32>, limit: u32) -> Vec<(Address, i128, u32)> {
    let queue = read_withdrawal_queue(env);
    let start = cursor.unwrap_or(0);
    let page = limit.min(50u32); // max 50 per call
    let mut out: Vec<(Address, i128, u32)> = Vec::new(env);
    for (i, req) in queue.iter().enumerate() {
        if (i as u32) < start {
            continue;
        }
        if out.len() >= page {
            break;
        }
        out.push_back((req.requester.clone(), req.amount, req.unlock_ledger));
    }
    out
}

/// The coverage check `deposit` makes, with the stored config.
fn is_open(env: &Env, cfg: &VaultConfig) -> bool {
    CoverageLedgerClient::new(env, &cfg.ledger).is_covered(
        &cfg.asset,
        &cfg.min_bps,
        &cfg.max_age,
        &cfg.min_tier,
    )
}

fn balance_of(env: &Env, who: &Address) -> i128 {
    let key = DataKey::Balance(who.clone());
    let balance = env.storage().persistent().get::<_, i128>(&key);
    if balance.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    balance.unwrap_or(0)
}

fn withdrawal_delay(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::WithdrawalDelay)
        .unwrap_or(0)
}

fn pending_withdrawal(env: &Env, who: &Address) -> Option<PendingWithdrawal> {
    let key = DataKey::PendingWithdrawal(who.clone());
    let pending = env.storage().persistent().get(&key);
    if pending.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    pending
}

fn set_balance(env: &Env, who: &Address, amount: i128) {
    let key = DataKey::Balance(who.clone());
    if amount == 0 {
        env.storage().persistent().remove(&key);
        return;
    }
    env.storage().persistent().set(&key, &amount);
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}

fn reserve_whitelist_enabled(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::ReserveWhitelistEnabled)
        .unwrap_or(false)
}

fn is_approved_reserve(env: &Env, asset: &Address) -> bool {
    let key = DataKey::ApprovedReserve(asset.clone());
    let approved = env.storage().persistent().get::<_, bool>(&key);
    if approved.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    approved.unwrap_or(false)
}

/// Whether a deposit of the configured asset passes the denomination
/// whitelist: always while it is disabled (the pre-whitelist behaviour),
/// only for an approved asset once an admin enables it.
fn reserve_asset_accepted(env: &Env, cfg: &VaultConfig) -> bool {
    !reserve_whitelist_enabled(env) || is_approved_reserve(env, &cfg.asset)
}

fn read_reserve_snapshots(env: &Env) -> Vec<ReserveSnapshot> {
    let key = DataKey::ReserveSnapshots;
    let snapshots = env
        .storage()
        .persistent()
        .get::<_, Vec<ReserveSnapshot>>(&key);
    if snapshots.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    snapshots.unwrap_or_else(|| Vec::new(env))
}

/// Record the vault's current token balance as a reserve snapshot. A second
/// record in the same ledger replaces the first, so the ring holds the last
/// state of each of the most recent `MAX_RESERVE_SNAPSHOTS` ledgers that saw
/// a balance change or an admin record.
fn record_reserve_snapshot(env: &Env, cfg: &VaultConfig) -> ReserveSnapshot {
    let snapshot = ReserveSnapshot {
        asset: cfg.asset.clone(),
        total_reserves: token::TokenClient::new(env, &cfg.asset)
            .balance(&env.current_contract_address()),
        ledger: env.ledger().sequence(),
        timestamp: env.ledger().timestamp(),
    };
    let existing = read_reserve_snapshots(env);
    let mut snapshots = Vec::new(env);
    for entry in existing.iter() {
        if entry.ledger != snapshot.ledger {
            snapshots.push_back(entry);
        }
    }
    snapshots.push_back(snapshot.clone());
    while snapshots.len() > MAX_RESERVE_SNAPSHOTS {
        snapshots.remove(0);
    }
    env.storage()
        .persistent()
        .set(&DataKey::ReserveSnapshots, &snapshots);
    env.storage().persistent().extend_ttl(
        &DataKey::ReserveSnapshots,
        PERSISTENT_THRESHOLD,
        PERSISTENT_EXTEND_TO,
    );
    ReserveSnapshotRecorded {
        asset: snapshot.asset.clone(),
        total_reserves: snapshot.total_reserves,
        ledger: snapshot.ledger,
    }
    .publish(env);
    snapshot
}

#[contractimpl]
impl CoveredVault {
    /// Informational only. The gate still evaluates its own policy.
    pub fn health_score(env: Env) -> Option<u32> {
        let cfg = config(&env);
        let coverage =
            CoverageLedgerClient::new(&env, &cfg.ledger).coverage(&cfg.asset, &cfg.min_tier)?;
        if coverage.supply <= 0 || coverage.reserves < 0 {
            return None;
        }
        let quality = match coverage.tier {
            Tier::AuditorSigned => 100,
            Tier::IssuerSigned => 80,
            Tier::Transcribed => 60,
        };
        health::score(
            env.ledger().timestamp(),
            cfg.max_age,
            coverage.supply_timestamp,
            coverage.report_as_of,
            coverage.bps,
            quality,
        )
    }

    /// Initialises the vault.
    ///
    /// # Arguments
    /// * `ledger` - address of the coverage-ledger contract used as the deposit gate
    /// * `asset` - the token this vault accepts
    /// * `min_bps` - minimum coverage ratio in basis points required to open the gate (10 000 = 100%)
    /// * `max_age` - maximum age of supply and reserve data in seconds
    /// * `min_tier` - minimum report tier required to open the deposit gate
    #[allow(clippy::too_many_arguments)]
    pub fn __constructor(
        env: Env,
        admin: Address,
        ledger: Address,
        asset: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
        approver: Address,
        large_withdrawal_threshold: i128,
    ) {
        if large_withdrawal_threshold < 0 {
            panic_with_error!(&env, VaultError::InvalidThreshold);
        }
        env.storage()
            .instance()
            .set(&DataKey::WithdrawalDelay, &0u64);
        let cfg = VaultConfig {
            admin: admin.clone(),
            ledger,
            asset,
            min_bps,
            max_age,
            min_tier,
            approver,
            large_withdrawal_threshold,
        };
        env.storage().instance().set(&DataKey::Config, &cfg);
        env.storage().instance().set(&DataKey::Admin, &admin);
        audit::record(&env, AuditAction::Initialized, &cfg.admin, 0);
        bump_instance(&env);
    }

    pub fn admin(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("admin is set in the constructor")
    }

    /// Replace `min_bps`, `max_age`, and `min_tier` atomically. Only the
    /// stored admin may call this.
    pub fn update_thresholds(env: Env, min_bps: u32, max_age: u64, min_tier: Tier) {
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("admin is set in the constructor");
        stored_admin.require_auth();
        let mut cfg = config(&env);
        let old_min_bps = cfg.min_bps;
        let old_max_age = cfg.max_age;
        let old_min_tier = cfg.min_tier;
        cfg.min_bps = min_bps;
        cfg.max_age = max_age;
        cfg.min_tier = min_tier;
        env.storage().instance().set(&DataKey::Config, &cfg);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        audit::record(&env, AuditAction::ThresholdsUpdated, &stored_admin, 0);
        ThresholdsUpdated {
            old_min_bps,
            old_max_age,
            old_min_tier,
            new_min_bps: min_bps,
            new_max_age: max_age,
            new_min_tier: min_tier,
        }
        .publish(&env);
    }

    /// Accept a deposit from `from` while coverage is open.
    ///
    /// # Arguments
    /// * `from` - the depositor; must authorise this call
    /// * `amount` - asset units to transfer in; must be positive
    ///
    /// # Errors
    /// * [`VaultError::InvalidAmount`] when `amount ≤ 0`
    /// * [`VaultError::NotCovered`] when the coverage gate is closed at call time
    ///
    /// # Events
    /// * [`Deposited`] on success
    pub fn deposit(env: Env, from: Address, amount: i128) -> i128 {
        from.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        if !reserve_asset_accepted(&env, &cfg) {
            panic_with_error!(&env, VaultError::ReserveAssetNotApproved);
        }
        if !is_open(&env, &cfg) {
            panic_with_error!(&env, VaultError::NotCovered);
        }
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &from,
            env.current_contract_address(),
            &amount,
        );
        let new_balance = balance_of(&env, &from)
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidAmount));
        set_balance(&env, &from, new_balance);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        audit::record(&env, AuditAction::Deposit, &from, amount);
        Deposited {
            from,
            amount,
            balance_after: new_balance,
        }
        .publish(&env);
        record_reserve_snapshot(&env, &cfg);
        // Ask again now that the deposit is in the books. A deposit writes no
        // figure `is_covered` reads, so a ledger that behaves as SPEC.md says
        // answers as it did at the gate; this fires only when the answer moves
        // between the two reads, which is what a keeper needs to hear about.
        if !is_open(&env, &cfg) {
            CoverageDropped {
                asset: cfg.asset.clone(),
            }
            .publish(&env);
        }
        new_balance
    }

    /// Withdraw `amount` from the caller's vault balance. Never blocked by
    /// coverage — users can always exit regardless of coverage status.
    ///
    /// Uses the checks-effects-interactions pattern: the internal balance is
    /// decremented before the token transfer, making re-entrancy from the SAC
    /// callback unable to observe the pre-withdrawal balance.
    ///
    /// # Arguments
    /// * `to` - the withdrawer; must authorise this call
    /// * `amount` - asset units to withdraw; must be positive
    ///
    /// # Errors
    /// * [`VaultError::InvalidAmount`] when `amount ≤ 0`
    /// * [`VaultError::InsufficientBalance`] when `amount > current_balance`
    ///
    /// # Events
    /// * [`Withdrawn`] on success
    pub fn withdraw(env: Env, to: Address, amount: i128) -> i128 {
        to.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        let current = balance_of(&env, &to);
        if amount > current {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        if amount > cfg.large_withdrawal_threshold {
            cfg.approver.require_auth();
        }
        // Checks-effects-interactions: decrement the internal balance before
        // the token transfer, so a re-entrant SAC callback cannot observe the
        // pre-withdrawal balance.
        let new_balance = current - amount;
        set_balance(&env, &to, new_balance);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &amount,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        audit::record(&env, AuditAction::WithdrawalExecuted, &to, amount);
        Withdrawn {
            to,
            amount,
            balance_after: new_balance,
        }
        .publish(&env);
        record_reserve_snapshot(&env, &cfg);
        new_balance
    }

    pub fn request_withdraw(env: Env, to: Address, amount: i128) -> u64 {
        to.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        let current = balance_of(&env, &to);
        if amount > current {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        if amount > cfg.large_withdrawal_threshold {
            cfg.approver.require_auth();
        }
        // The balance is not debited here: `request_withdraw` only reads it to
        // validate the request. `execute_withdraw` debits it once the delay has
        // elapsed, re-checking the balance against the pending amount.
        let available_at = match env.ledger().timestamp().checked_add(withdrawal_delay(&env)) {
            Some(available_at) => available_at,
            None => panic_with_error!(&env, VaultError::InvalidDelay),
        };
        let key = DataKey::PendingWithdrawal(to.clone());
        env.storage().persistent().set(
            &key,
            &PendingWithdrawal {
                amount,
                available_at,
            },
        );
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        audit::record(&env, AuditAction::WithdrawalRequested, &to, amount);
        WithdrawalQueued {
            to,
            amount,
            available_at,
        }
        .publish(&env);
        available_at
    }

    pub fn execute_withdraw(env: Env, to: Address) -> i128 {
        to.require_auth();
        let pending = match pending_withdrawal(&env, &to) {
            Some(pending) => pending,
            None => panic_with_error!(&env, VaultError::NoPendingWithdrawal),
        };
        if env.ledger().timestamp() < pending.available_at {
            panic_with_error!(&env, VaultError::WithdrawalDelayNotElapsed);
        }
        let current = balance_of(&env, &to);
        if pending.amount > current {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let new_balance = current - pending.amount;
        set_balance(&env, &to, new_balance);
        env.storage()
            .persistent()
            .remove(&DataKey::PendingWithdrawal(to.clone()));
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &pending.amount,
        );
        audit::record(&env, AuditAction::WithdrawalExecuted, &to, pending.amount);
        Withdrawn {
            to,
            amount: pending.amount,
            balance_after: new_balance,
        }
        .publish(&env);
        record_reserve_snapshot(&env, &cfg);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        new_balance
    }

    /// Return the vault balance of `of`.
    ///
    /// # Arguments
    /// * `of` - the address to query
    pub fn set_withdrawal_delay(env: Env, delay_seconds: u64) {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("admin is set in the constructor");
        admin.require_auth();
        if env
            .ledger()
            .timestamp()
            .checked_add(delay_seconds)
            .is_none()
        {
            panic_with_error!(&env, VaultError::InvalidDelay);
        }
        env.storage()
            .instance()
            .set(&DataKey::WithdrawalDelay, &delay_seconds);
        audit::record(&env, AuditAction::WithdrawalDelaySet, &admin, 0);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
    }

    pub fn withdrawal_delay_seconds(env: Env) -> u64 {
        withdrawal_delay(&env)
    }

    pub fn balance(env: Env, of: Address) -> i128 {
        balance_of(&env, &of)
    }

    /// Return the vault's immutable configuration.
    /// The vault's actual on-chain token balance, read straight from the
    /// asset's SAC rather than the internally tracked per-depositor sum.
    /// A pure read: touches no vault storage, so no TTL is extended.
    pub fn get_balance(env: Env) -> i128 {
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).balance(&env.current_contract_address())
    }

    pub fn config(env: Env) -> VaultConfig {
        config(&env)
    }

    /// Return `true` when a positive deposit would pass the denomination
    /// whitelist and the coverage gate right now.
    pub fn can_deposit(env: Env) -> bool {
        let cfg = config(&env);
        reserve_asset_accepted(&env, &cfg) && is_open(&env, &cfg)
    }

    /// Approve or remove `asset` as a reserve denomination. Admin only.
    /// Setting the state it already has is a no-op; returns whether the
    /// set changed. Approval alone does not gate deposits: see
    /// [`CoveredVault::set_reserve_whitelist_enabled`]. Removal never
    /// affects existing balances or withdrawals.
    pub fn set_approved_reserve(env: Env, asset: Address, approved: bool) -> bool {
        admin(&env).require_auth();
        if is_approved_reserve(&env, &asset) == approved {
            return false;
        }
        let key = DataKey::ApprovedReserve(asset.clone());
        if approved {
            env.storage().persistent().set(&key, &true);
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        } else {
            env.storage().persistent().remove(&key);
        }
        bump_instance(&env);
        ReserveApprovalChanged { asset, approved }.publish(&env);
        true
    }

    /// Whether `asset` is an approved reserve denomination, regardless of
    /// whether the whitelist currently gates deposits.
    pub fn is_approved_reserve(env: Env, asset: Address) -> bool {
        is_approved_reserve(&env, &asset)
    }

    /// Turn the reserve denomination whitelist on or off. Admin only. It is
    /// off by default, including on vaults deployed before it existed, so
    /// enabling it is the deliberate step that starts refusing deposits of
    /// an unapproved configured asset with
    /// [`VaultError::ReserveAssetNotApproved`].
    pub fn set_reserve_whitelist_enabled(env: Env, enabled: bool) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::ReserveWhitelistEnabled, &enabled);
        bump_instance(&env);
        ReserveWhitelistToggled { enabled }.publish(&env);
    }

    pub fn reserve_whitelist_enabled(env: Env) -> bool {
        reserve_whitelist_enabled(&env)
    }

    /// Record a reserve snapshot of the vault's current token balance.
    /// Admin only, so the bounded ring cannot be churned by anyone else;
    /// deposits and withdrawals record one automatically.
    pub fn record_reserve_snapshot(env: Env) -> ReserveSnapshot {
        admin(&env).require_auth();
        let snapshot = record_reserve_snapshot(&env, &config(&env));
        bump_instance(&env);
        snapshot
    }

    /// The reserve snapshot recorded at or before `ledger`, or `None` when
    /// the ring holds nothing that old. Soroban cannot reconstruct state at
    /// a past ledger, so this answers only from snapshots recorded since
    /// this feature was deployed, at most `MAX_RESERVE_SNAPSHOTS` of them;
    /// older history lives in events, off-chain.
    pub fn reserve_snapshot_at(env: Env, ledger: u32) -> Option<ReserveSnapshot> {
        let mut best: Option<ReserveSnapshot> = None;
        for entry in read_reserve_snapshots(&env).iter() {
            if entry.ledger <= ledger
                && best
                    .as_ref()
                    .is_none_or(|current| entry.ledger >= current.ledger)
            {
                best = Some(entry);
            }
        }
        best
    }

    pub fn latest_reserve_snapshot(env: Env) -> Option<ReserveSnapshot> {
        read_reserve_snapshots(&env).last()
    }

    /// Every retained reserve snapshot, oldest first.
    pub fn reserve_snapshots(env: Env) -> Vec<ReserveSnapshot> {
        read_reserve_snapshots(&env)
    }

    /// Audit entries from sequence `start`, oldest first, at most 50 per call.
    pub fn get_audit_log(env: Env, start: u64, limit: u32) -> soroban_sdk::Vec<AuditEntry> {
        audit::page(&env, start, limit)
    }

    /// Number of audit entries written so far.
    pub fn audit_log_count(env: Env) -> u64 {
        audit::count(&env)
    }

    /// The contract version, raised on every behavioural change.
    pub fn version(_env: Env) -> u32 {
        VERSION
    }

    /// Pure view returning the coverage bps if `proposed_reserve` were added
    /// to current reserves against the current on-chain supply, without
    /// modifying vault state.
    pub fn simulate_coverage(env: Env, proposed_reserve: i128) -> u128 {
        let cfg = config(&env);
        let ledger = CoverageLedgerClient::new(&env, &cfg.ledger);
        let supply = ledger.get_supply(&cfg.asset).map(|s| s.amount).unwrap_or(0);
        let current_reserves = ledger
            .coverage(&cfg.asset, &cfg.min_tier)
            .map(|c| c.reserves)
            .unwrap_or(0);
        let new_reserves = current_reserves.saturating_add(proposed_reserve);
        coverage_bps(new_reserves, supply) as u128
    }

    /// Add a pending delayed withdrawal request.
    /// The caller must authorise this action.
    pub fn add_withdrawal_request(env: Env, requester: Address, amount: i128, unlock_ledger: u32) {
        requester.require_auth();
        audit::record(&env, AuditAction::WithdrawalQueued, &requester, amount);
        add_withdrawal_request(&env, requester, amount, unlock_ledger);
    }

    /// Return all pending withdrawal requests (paginated via cursor/limit).
    /// Returns empty vec when no requests pending.
    pub fn get_withdrawal_queue(
        env: Env,
        cursor: Option<u32>,
        limit: u32,
    ) -> Vec<(Address, i128, u32)> {
        get_withdrawal_queue(&env, cursor, limit)
    }

    pub fn pending_admin(env: Env) -> Option<Address> {
        env.storage().instance().get(&DataKey::PendingAdmin)
    }

    /// Propose a new admin for the vault's two-step admin transfer.
    pub fn propose_admin(env: Env, new_admin: Address) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::PendingAdmin, &new_admin);
        bump_instance(&env);
        audit::record(&env, AuditAction::AdminProposed, &admin(&env), 0);
        VaultAdminProposed { new_admin }.publish(&env);
    }

    /// Accept a pending admin proposal, transferring the admin role.
    pub fn accept_admin(env: Env) {
        let new_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NoPendingAdmin));
        new_admin.require_auth();
        let old_admin = admin(&env);
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        bump_instance(&env);
        audit::record(&env, AuditAction::AdminTransferred, &new_admin, 0);
        VaultAdminTransferred {
            old_admin,
            new_admin,
        }
        .publish(&env);
    }
}

#[cfg(test)]
mod test;
