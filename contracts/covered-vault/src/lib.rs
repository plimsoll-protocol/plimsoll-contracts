//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger. Large
//! withdrawals require a secondary approver, regardless of coverage status.
#![no_std]
// The deployment ABI and its generated Soroban wrapper take seven arguments plus Env.
#![allow(clippy::too_many_arguments)]

mod audit;
mod health;

pub use audit::{AuditAction, AuditEntry};

use plimsoll_types::{
    coverage_bps, CoverageLedgerClient, Tier, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD,
    PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token, Address, Env,
};

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultConfig {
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
    Config,
    Balance(Address),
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
    /// Minimum coverage ratio (bps) the asset must keep to stay healthy.
    /// Absent means `VaultConfig::min_bps`.
    CoverageFloor,
    /// Whether the asset is currently marked at-risk. Absent means healthy.
    AtRisk,
    /// Timestamp until which an account's stake is locked from withdrawal.
    Lock(Address),
    /// Fee taken from each deposit, in basis points. Absent means none.
    FeeBps,
    /// The address a deposit fee is paid to.
    FeeRecipient,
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
    NoPendingWithdrawal = 5,
    WithdrawalDelayNotElapsed = 6,
    NoPendingAdmin = 7,
    InvalidDelay = 8,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deposited {
    #[topic]
    pub from: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeSet {
    #[topic]
    pub recipient: Address,
    pub fee_bps: u32,
}

/// The part of a deposit the vault kept for the fee recipient.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeCharged {
    #[topic]
    pub from: Address,
    #[topic]
    pub recipient: Address,
    pub fee: i128,
    pub net: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Withdrawn {
    #[topic]
    pub to: Address,
    pub amount: i128,
}

/// The vault admin froze this vault. Deposits and withdrawals are rejected
/// while paused; only `unpause` (also admin-gated) restores them.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Paused {
    #[topic]
    pub by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unpaused {
    #[topic]
    pub by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyWithdrawalProposed {
    #[topic]
    pub owner: Address,
    #[topic]
    pub to: Address,
    pub amount: i128,
    pub unlock_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyWithdrawalExecuted {
    #[topic]
    pub owner: Address,
    #[topic]
    pub to: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyWithdrawalCancelled {
    #[topic]
    pub owner: Address,
}

/// The asset is not covered by the vault's config after a deposit that
/// succeeded, so a keeper watching this vault can restate reserves.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverageDropped {
    #[topic]
    pub asset: Address,
}

/// Coverage is below the vault's configured alert threshold. A keeper can watch
/// for this event to restate reserves before deposits start failing.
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

#[contract]
pub struct CoveredVault;

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn paused_flag(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

/// Reject every fund-moving call while this vault is paused. Checked after
/// caller authentication and before any other validation or storage write, so
/// callers see `Paused` as the reason.
fn require_not_paused(env: &Env) {
    if paused_flag(env) {
        panic_with_error!(env, VaultError::Paused);
    }
}

fn config(env: &Env) -> VaultConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .unwrap_or_else(|| unreachable!("config is set in the constructor"))
}

fn admin(env: &Env) -> Address {
    config(env).admin
}

fn pending_admin(env: &Env) -> Option<Address> {
    env.storage().instance().get(&DataKey::PendingAdmin)
}

fn pending_admin(env: &Env) -> Option<Address> {
    env.storage().instance().get(&DataKey::PendingAdmin)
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

fn read_bond(env: &Env, reporter: &Address) -> Option<BondRecord> {
    let key = DataKey::Bond(reporter.clone());
    let bond = env.storage().persistent().get::<_, BondRecord>(&key);
    if bond.is_some() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    bond
}

fn write_bond(env: &Env, reporter: &Address, bond: Option<&BondRecord>) {
    let key = DataKey::Bond(reporter.clone());
    match bond {
        Some(record) => {
            env.storage().persistent().set(&key, record);
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        None => env.storage().persistent().remove(&key),
    }
}

/// A reporter is dark when their latest reserve report for the vault asset is
/// older than `max_age` seconds. A reporter who has never posted gets the same
/// grace window measured from when the bond was locked. A paused ledger freezes
/// the test, because no reporter can post while posting is paused.
fn reporter_is_dark(env: &Env, cfg: &VaultConfig, reporter: &Address, bond: &BondRecord) -> bool {
    let ledger = CoverageLedgerClient::new(env, &cfg.ledger);
    if ledger.is_paused() {
        return false;
    }
    let now = env.ledger().timestamp();
    let last_active = match ledger.reporter_last_post(reporter, &cfg.asset) {
        Some(posted_at) => posted_at.max(bond.locked_at),
        None => bond.locked_at,
    };
    now.saturating_sub(last_active) > cfg.max_age
}

#[contractimpl]
#[allow(clippy::too_many_arguments)]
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
    /// * `admin` - the vault administrator
    /// * `ledger` - the coverage-ledger contract used as the deposit gate
    /// * `asset` - the token this vault accepts
    /// * `min_bps` - minimum coverage ratio in basis points to open the gate
    /// * `max_age` - maximum age of supply and reserve data in seconds
    /// * `min_tier` - minimum report tier required to open the gate
    /// * `approver` - the address that must approve large withdrawals
    /// * `large_withdrawal_threshold` - withdrawals above this need `approver`
    pub fn __constructor(
        env: Env,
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
        let cfg = VaultConfig {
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
        env.storage()
            .instance()
            .set(&DataKey::WithdrawalDelay, &0u64);
        bump_instance(&env);
    }

    pub fn admin(env: Env) -> Address {
        admin(&env)
    }

    /// Replace `min_bps`, `max_age`, and `min_tier` atomically. Only the
    /// stored admin may call this.
    pub fn update_thresholds(env: Env, min_bps: u32, max_age: u64, min_tier: Tier) {
        admin(&env).require_auth();
        let mut cfg = config(&env);
        let old_min_bps = cfg.min_bps;
        let old_max_age = cfg.max_age;
        let old_min_tier = cfg.min_tier;
        cfg.min_bps = min_bps;
        cfg.max_age = max_age;
        cfg.min_tier = min_tier;
        env.storage().instance().set(&DataKey::Config, &cfg);
        bump_instance(&env);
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

    /// Set the fee taken from each deposit, in basis points, and the address
    /// that receives it. Admin-gated; at most `MAX_FEE_BPS = 1_000` (10%).
    ///
    /// # Errors
    /// * [`VaultError::InvalidFee`] when `fee_bps` is above `MAX_FEE_BPS`
    pub fn set_fee(env: Env, fee_bps: u32, recipient: Address) {
        config(&env).admin.require_auth();
        if fee_bps > MAX_FEE_BPS {
            panic_with_error!(&env, VaultError::InvalidFee);
        }
        env.storage().instance().set(&DataKey::FeeBps, &fee_bps);
        env.storage()
            .instance()
            .set(&DataKey::FeeRecipient, &recipient);
        bump_instance(&env);
        FeeSet { recipient, fee_bps }.publish(&env);
    }

    /// The fee taken from each deposit, in basis points; `0` when it was never
    /// set.
    pub fn fee_bps(env: Env) -> u32 {
        stored_fee_bps(&env)
    }

    /// The address that receives the fee, or `None` when it was never set.
    pub fn fee_recipient(env: Env) -> Option<Address> {
        stored_fee_recipient(&env)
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
        require_not_paused(&env);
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
        // The fee is rounded down, so the depositor is never charged more than
        // the stated rate, and a fee of zero keeps the pre-fee behaviour.
        let rate = stored_fee_bps(&env);
        let fee = if rate == 0 {
            0
        } else {
            amount
                .checked_mul(rate as i128)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidAmount))
                / 10_000
        };
        let recipient = stored_fee_recipient(&env);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &from,
            env.current_contract_address(),
            &amount,
        );
        if fee > 0 {
            let recipient = recipient
                .clone()
                .unwrap_or_else(|| unreachable!("a fee rate implies a recipient"));
            token::TokenClient::new(&env, &cfg.asset).transfer(
                &env.current_contract_address(),
                &recipient,
                &fee,
            );
        }
        let net = amount - fee;
        let new_balance = balance_of(&env, &from)
            .checked_add(net)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidAmount));
        set_balance(&env, &from, new_balance);
        bump_instance(&env);
        Deposited {
            from: from.clone(),
            amount,
            balance_after,
        }
        .publish(&env);
        record_reserve_snapshot(&env, &cfg);
        if let (true, Some(recipient)) = (fee > 0, recipient) {
            FeeCharged {
                from: from.clone(),
                recipient,
                fee,
                net,
            }
            .publish(&env);
        }
        // Ask again now that the deposit is in the books. A deposit writes no
        // figure `is_covered` reads, so a ledger that behaves as SPEC.md says
        // answers as it did at the gate; this fires only when the answer moves
        // between the two reads, which is what a keeper needs to hear about.
        if !is_open(&env, &cfg) {
            CoverageDropped { asset: cfg.asset }.publish(&env);
        }
        // Keep the floor marker current when a deposit can move it: either
        // the floor is stricter than the gate just passed, or the asset was
        // already marked at-risk. The default floor equals `min_bps`, so a
        // healthy vault costs no extra ledger call here.
        if marked_at_risk(&env) || coverage_floor(&env, &cfg) > cfg.min_bps {
            refresh_at_risk(&env, &cfg);
        }
        let threshold = alert_threshold(&env);
        if threshold > 0 {
            let bps = current_coverage_bps(&env, &cfg).unwrap_or(0);
            if bps < threshold {
                CoverageAlert {
                    asset: cfg.asset.clone(),
                    bps,
                    threshold_bps: threshold,
                }
                .publish(&env);
            }
        }
        new_balance
    }

    /// Withdraw `amount` from the caller's vault balance. Never blocked by
    /// coverage; an amount above `large_withdrawal_threshold` also needs the
    /// approver's auth.
    pub fn withdraw(env: Env, to: Address, amount: i128) -> i128 {
        to.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        if amount > cfg.large_withdrawal_threshold {
            cfg.approver.require_auth();
        }
        let current = balance_of(&env, &to);
        if amount > current {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let new_balance = current - amount;
        set_balance(&env, &to, new_balance);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &amount,
        );
        Withdrawn {
            to,
            amount,
            balance_after: new_balance,
        }
        .publish(&env);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        new_balance
    }

    /// Queue a withdrawal of `amount` for the caller, to be released after the
    /// configured delay by `execute_withdraw`.
    pub fn request_withdraw(env: Env, to: Address, amount: i128) -> u64 {
        to.require_auth();
        require_not_paused(&env);
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        if amount > cfg.large_withdrawal_threshold {
            cfg.approver.require_auth();
        }
        let current = balance_of(&env, &to);
        if amount > current {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        if amount > cfg.large_withdrawal_threshold {
            cfg.approver.require_auth();
        }
        // The balance only moves in `execute_withdraw`, so a queued withdrawal
        // that is never executed cannot strand funds.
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
        bump_instance(&env);
        WithdrawalQueued {
            to,
            amount,
            available_at,
        }
        .publish(&env);
        available_at
    }

    /// Execute a queued withdrawal once its delay has elapsed.
    pub fn execute_withdraw(env: Env, to: Address) -> i128 {
        to.require_auth();
        require_not_paused(&env);
        require_not_locked(&env, &to);
        let pending = match pending_withdrawal(&env, &to) {
            Some(pending) => pending,
            None => panic_with_error!(&env, VaultError::NoPendingWithdrawal),
        };
        if env.ledger().timestamp() < pending.available_at {
            panic_with_error!(&env, VaultError::WithdrawalDelayNotElapsed);
        }
        let balance = balance_of(&env, &to);
        if pending.amount > balance {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let balance_after = balance - pending.amount;
        env.storage()
            .persistent()
            .remove(&DataKey::PendingWithdrawal(to.clone()));
        set_balance(&env, &to, balance_after);
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &pending.amount,
        );
        bump_instance(&env);
        Withdrawn {
            to,
            amount: pending.amount,
            balance_after,
        }
        .publish(&env);
        new_balance
    }

    /// Set the delay applied to queued withdrawals. Only the stored admin may
    /// call this.
    pub fn set_withdrawal_delay(env: Env, delay_seconds: u64) {
        admin(&env).require_auth();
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
        bump_instance(&env);
    }

    pub fn withdrawal_delay_seconds(env: Env) -> u64 {
        withdrawal_delay(&env)
    }

    /// The vault balance of `of`.
    pub fn balance(env: Env, of: Address) -> i128 {
        balance_of(&env, &of)
    }

    /// The vault's actual on-chain token balance, read from the asset's SAC
    /// rather than the internally tracked per-depositor sum.
    pub fn get_balance(env: Env) -> i128 {
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).balance(&env.current_contract_address())
    }

    /// Return the vault's immutable configuration.
    pub fn config(env: Env) -> VaultConfig {
        config(&env)
    }

    /// Return `true` when a positive deposit would pass the coverage gate now.
    pub fn can_deposit(env: Env) -> bool {
        let cfg = config(&env);
        cfg.approver.require_auth();
        let old_threshold_bps = alert_threshold(&env);
        env.storage()
            .instance()
            .set(&DataKey::AlertThreshold, &threshold_bps);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        AlertThresholdUpdated {
            old_threshold_bps,
            new_threshold_bps: threshold_bps,
        }
        .publish(&env);
    }

    /// The configured alert threshold in basis points, or `0` when disabled.
    pub fn alert_threshold(env: Env) -> u32 {
        alert_threshold(&env)
    }

    /// Whether current coverage is below the configured alert threshold.
    pub fn is_coverage_below_threshold(env: Env) -> bool {
        let threshold = alert_threshold(&env);
        if threshold == 0 {
            return false;
        }
        let cfg = config(&env);
        current_coverage_bps(&env, &cfg).unwrap_or(0) < threshold
    }

    /// The coverage floor in bps. Defaults to the deposit gate's `min_bps`
    /// until an admin sets a separate floor.
    pub fn coverage_floor_bps(env: Env) -> u32 {
        coverage_floor(&env, &config(&env))
    }

    /// Whether the asset is currently marked at-risk. The marker changes only
    /// through `sync_at_risk`, so it is an on-chain state a keeper or UI can
    /// read without calling the ledger.
    pub fn is_at_risk(env: Env) -> bool {
        marked_at_risk(&env)
    }

    /// Permissionless keeper hook: evaluate the asset's current coverage
    /// against the configured floor, mark it at-risk when coverage is below
    /// the floor (or missing), and clear the marker when coverage recovers.
    /// Returns the resulting at-risk state. Emits `asset_at_risk` or
    /// `asset_recovered` only on a change of state.
    pub fn sync_at_risk(env: Env) -> bool {
        let cfg = config(&env);
        bump_instance(&env);
        refresh_at_risk(&env, &cfg)
    }

    /// Whether the vault records its reserves in native XLM or in its token.
    pub fn reserve_denomination(env: Env) -> ReserveDenomination {
        if let Some(denomination) = env
            .storage()
            .instance()
            .get::<_, ReserveDenomination>(&DataKey::ReserveDenomination)
        {
            return denomination;
        }
        let cfg = config(&env);
        let name = token::TokenClient::new(&env, &cfg.asset).name();
        if name == String::from_str(&env, "native") {
            ReserveDenomination::Xlm
        } else {
            ReserveDenomination::Token
        }
    }

    /// Add a pending delayed withdrawal request. The caller must authorise it.
    pub fn add_withdrawal_request(env: Env, requester: Address, amount: i128, unlock_ledger: u32) {
        requester.require_auth();
        audit::record(&env, AuditAction::WithdrawalQueued, &requester, amount);
        add_withdrawal_request(&env, requester, amount, unlock_ledger);
    }

    /// Return all pending withdrawal requests, paginated by cursor and limit.
    pub fn get_withdrawal_queue(
        env: Env,
        cursor: Option<u32>,
        limit: u32,
    ) -> Vec<(Address, i128, u32)> {
        get_withdrawal_queue(&env, cursor, limit)
    }

    /// The pending admin proposal, if any.
    pub fn pending_admin(env: Env) -> Option<Address> {
        pending_admin(&env)
    }

    /// Lock `account`'s stake for `duration_secs`, starting now. Withdrawals
    /// from the account fail with `StakeLocked` until the lock expires.
    pub fn lock_stake(env: Env, account: Address, duration_secs: u64) {
        require_ledger_admin(&env);
        if duration_secs == 0 {
            panic_with_error!(&env, VaultError::InvalidLockDuration);
        }
        let until = env.ledger().timestamp().saturating_add(duration_secs);
        let key = DataKey::Lock(account.clone());
        env.storage().persistent().set(&key, &until);
        env.storage()
            .instance()
            .set(&DataKey::PendingAdmin, &new_admin);
        bump_instance(&env);
        VaultAdminProposed { new_admin }.publish(&env);
    }

    /// Accept a pending admin proposal. Must be called by the proposed admin.
    pub fn accept_vault_admin(env: Env) {
        let new_admin = match pending_admin(&env) {
            Some(new_admin) => new_admin,
            None => panic_with_error!(&env, VaultError::NoPendingAdmin),
        };
        new_admin.require_auth();
        let old_admin = config(&env).admin;
        let mut cfg = config(&env);
        cfg.admin = new_admin.clone();
        env.storage().instance().set(&DataKey::Config, &cfg);
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        bump_instance(&env);
        VaultAdminTransferred {
            old_admin,
            new_admin,
        }
        .publish(&env);
    }

    /// Alias of `propose_vault_admin`.
    pub fn propose_admin(env: Env, new_admin: Address) {
        Self::propose_vault_admin(env, new_admin)
    }

    /// Alias of `accept_vault_admin`.
    pub fn accept_admin(env: Env) {
        Self::accept_vault_admin(env)
    }

    /// The timestamp at which `account`'s stake lock expires, if one is stored.
    pub fn stake_lock_until(env: Env, account: Address) -> Option<u64> {
        lock_until(&env, &account)
    }

    /// Whether `account` is locked from withdrawing right now.
    pub fn is_stake_locked(env: Env, account: Address) -> bool {
        match lock_until(&env, &account) {
            Some(until) => env.ledger().timestamp() < until,
            None => false,
        }
    }
}

#[cfg(test)]
mod test;
