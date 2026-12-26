//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger. Large
//! withdrawals require a secondary approver, regardless of coverage status.
#![no_std]

use plimsoll_types::{
    coverage_bps, CoverageLedgerClient, Tier, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD,
    PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token, Address, Env,
};

/// Contract version. Increment on every behavioural change.
const VERSION: u32 = 1;

/// Mandatory time-lock for an emergency withdrawal: 48 hours.
pub const EMERGENCY_WITHDRAWAL_DELAY_SECS: u64 = 48 * 3_600;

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
    PendingAdmin,
    WithdrawalDelay,
    PendingWithdrawal(Address),
    EmergencyWithdrawal,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingWithdrawal {
    amount: i128,
    available_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyWithdrawal {
    pub owner: Address,
    pub to: Address,
    pub amount: i128,
    pub unlock_at: u64,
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
    EmergencyWithdrawalPending = 9,
    NoEmergencyWithdrawal = 10,
    EmergencyLocked = 11,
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
pub struct EmergencyWithdrawalProposed {
    #[topic]
    pub owner: Address,
    #[topic]
    pub to: Address,
    #[topic]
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

#[contractimpl]
#[allow(clippy::too_many_arguments)]
impl CoveredVault {
    /// Initialises the vault.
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
        env.storage()
            .instance()
            .set(&DataKey::WithdrawalDelay, &0u64);
        bump_instance(&env);
    }

    pub fn admin(env: Env) -> Address {
        admin(&env)
    }

    /// Replace `min_bps`, `max_age`, and `min_tier` atomically.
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

    /// Accept a deposit from `from` while coverage is open.
    pub fn deposit(env: Env, from: Address, amount: i128) -> i128 {
        from.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        if !is_open(&env, &cfg) {
            panic_with_error!(&env, VaultError::NotCovered);
        }
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &from,
            env.current_contract_address(),
            &amount,
        );
        let balance_after = balance_of(&env, &from) + amount;
        set_balance(&env, &from, balance_after);
        bump_instance(&env);
        Deposited {
            from,
            amount,
            balance_after,
        }
        .publish(&env);
        if !is_open(&env, &cfg) {
            CoverageDropped { asset: cfg.asset }.publish(&env);
        }
        balance_after
    }

    /// Withdraw `amount` to `to`. Withdrawals above the configured threshold
    /// also require the approver's authorisation.
    pub fn withdraw(env: Env, to: Address, amount: i128) -> i128 {
        to.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        if amount > cfg.large_withdrawal_threshold {
            cfg.approver.require_auth();
        }
        let balance = balance_of(&env, &to);
        if amount > balance {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let balance_after = balance - amount;
        set_balance(&env, &to, balance_after);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &amount,
        );
        bump_instance(&env);
        Withdrawn {
            to,
            amount,
            balance_after,
        }
        .publish(&env);
        balance_after
    }

    /// Request a delayed withdrawal. Returns the timestamp when it can execute.
    pub fn request_withdraw(env: Env, to: Address, amount: i128) -> u64 {
        to.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let balance = balance_of(&env, &to);
        if amount > balance {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let delay = withdrawal_delay(&env);
        let available_at = env
            .ledger()
            .timestamp()
            .checked_add(delay)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidDelay));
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

    /// Execute a previously requested withdrawal.
    pub fn execute_withdraw(env: Env, to: Address) -> i128 {
        to.require_auth();
        let pending = pending_withdrawal(&env, &to)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NoPendingWithdrawal));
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
        balance_after
    }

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

    pub fn balance(env: Env, of: Address) -> i128 {
        balance_of(&env, &of)
    }

    pub fn get_balance(env: Env) -> i128 {
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).balance(&env.current_contract_address())
    }

    pub fn config(env: Env) -> VaultConfig {
        config(&env)
    }

    pub fn can_deposit(env: Env) -> bool {
        let cfg = config(&env);
        is_open(&env, &cfg)
    }

    pub fn version(_env: Env) -> u32 {
        VERSION
    }

    /// Coverage ratio if `proposed_reserve` were added, without writing state.
    pub fn simulate_coverage(env: Env, proposed_reserve: i128) -> u128 {
        let cfg = config(&env);
        let ledger = CoverageLedgerClient::new(&env, &cfg.ledger);
        let supply = match ledger.get_supply(&cfg.asset) {
            Some(supply) => supply.amount,
            None => return u32::MAX as u128,
        };
        let current_reserves = ledger
            .coverage(&cfg.asset, &Tier::Transcribed)
            .map(|c| c.reserves)
            .unwrap_or(0);
        u128::from(coverage_bps(current_reserves + proposed_reserve, supply))
    }

    /// Schedule an emergency withdrawal from `owner` to `to`. Only the stored
    /// admin may propose one, and it cannot run for 48 hours.
    pub fn propose_emergency_withdrawal(
        env: Env,
        owner: Address,
        to: Address,
        amount: i128,
    ) -> u64 {
        admin(&env).require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        if env.storage().instance().has(&DataKey::EmergencyWithdrawal) {
            panic_with_error!(&env, VaultError::EmergencyWithdrawalPending);
        }
        if amount > balance_of(&env, &owner) {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let unlock_at = env
            .ledger()
            .timestamp()
            .checked_add(EMERGENCY_WITHDRAWAL_DELAY_SECS)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidDelay));
        env.storage().instance().set(
            &DataKey::EmergencyWithdrawal,
            &EmergencyWithdrawal {
                owner: owner.clone(),
                to: to.clone(),
                amount,
                unlock_at,
            },
        );
        bump_instance(&env);
        EmergencyWithdrawalProposed {
            owner,
            to,
            amount,
            unlock_at,
        }
        .publish(&env);
        unlock_at
    }

    /// Execute a scheduled emergency withdrawal after its time-lock.
    pub fn execute_emergency_withdrawal(env: Env) -> i128 {
        admin(&env).require_auth();
        let pending: EmergencyWithdrawal = env
            .storage()
            .instance()
            .get(&DataKey::EmergencyWithdrawal)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NoEmergencyWithdrawal));
        if env.ledger().timestamp() < pending.unlock_at {
            panic_with_error!(&env, VaultError::EmergencyLocked);
        }
        let balance = balance_of(&env, &pending.owner);
        if pending.amount > balance {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let balance_after = balance - pending.amount;
        env.storage()
            .instance()
            .remove(&DataKey::EmergencyWithdrawal);
        set_balance(&env, &pending.owner, balance_after);
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &pending.to,
            &pending.amount,
        );
        bump_instance(&env);
        EmergencyWithdrawalExecuted {
            owner: pending.owner,
            to: pending.to,
            amount: pending.amount,
        }
        .publish(&env);
        balance_after
    }

    /// Cancel a pending emergency withdrawal before it executes.
    pub fn cancel_emergency_withdrawal(env: Env) {
        admin(&env).require_auth();
        let pending: EmergencyWithdrawal = env
            .storage()
            .instance()
            .get(&DataKey::EmergencyWithdrawal)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NoEmergencyWithdrawal));
        env.storage()
            .instance()
            .remove(&DataKey::EmergencyWithdrawal);
        bump_instance(&env);
        EmergencyWithdrawalCancelled {
            owner: pending.owner,
        }
        .publish(&env);
    }

    /// The pending emergency withdrawal, if any.
    pub fn pending_emergency_withdrawal(env: Env) -> Option<EmergencyWithdrawal> {
        env.storage().instance().get(&DataKey::EmergencyWithdrawal)
    }

    pub fn pending_admin(env: Env) -> Option<Address> {
        pending_admin(&env)
    }

    pub fn propose_admin(env: Env, new_admin: Address) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::PendingAdmin, &new_admin);
        bump_instance(&env);
        VaultAdminProposed { new_admin }.publish(&env);
    }

    pub fn accept_admin(env: Env) {
        let new_admin = pending_admin(&env)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NoPendingAdmin));
        new_admin.require_auth();
        let old_admin = admin(&env);
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        let mut cfg = config(&env);
        cfg.admin = new_admin.clone();
        env.storage().instance().set(&DataKey::Config, &cfg);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        bump_instance(&env);
        VaultAdminTransferred {
            old_admin,
            new_admin,
        }
        .publish(&env);
    }

    /// Propose a new vault admin (alias for `propose_admin`).
    pub fn propose_vault_admin(env: Env, new_admin: Address) {
        Self::propose_admin(env, new_admin);
    }

    /// Accept a pending vault admin proposal (alias for `accept_admin`).
    pub fn accept_vault_admin(env: Env) {
        Self::accept_admin(env);
    }

    pub fn pending_vault_admin(env: Env) -> Option<Address> {
        pending_admin(&env)
    }
}

#[cfg(test)]
mod test;
