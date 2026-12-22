//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger. Large
//! withdrawals require a secondary approver, regardless of coverage status.
//! The vault also exposes a stake-slashing path for reports whose disputes
//! have been confirmed by the reporter registry.
#![no_std]
#![allow(clippy::too_many_arguments)]

use plimsoll_types::{
    coverage_bps, CoverageLedgerClient, RegistryClient, Tier, INSTANCE_EXTEND_TO,
    INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contractmeta, contracttype,
    panic_with_error, token, Address, BytesN, Env,
};

/// Contract version. Increment on every behavioural change.
const VERSION: u32 = 2;
/// Denominator for basis-point calculations.
const BPS_DENOMINATOR: i128 = 10_000;

// Contract metadata for `stellar contract info meta`
contractmeta!(key = "description", val = "Plimsoll Covered Vault");
contractmeta!(
    key = "repository",
    val = "https://github.com/plimsoll-protocol/plimsoll-contracts"
);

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
    Admin,
    Config,
    Balance(Address),
    PendingAdmin,
    WithdrawalDelay,
    PendingWithdrawal(Address),
    SlashBps,
    Slashed(BytesN<32>),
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
    Unauthorized = 9,
    InvalidSlashConfig = 10,
    DisputeNotConfirmed = 11,
    InvalidSlashAmount = 12,
    AlreadySlashed = 13,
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
pub struct SlashConfigSet {
    pub slash_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterSlashed {
    #[topic]
    pub reporter: Address,
    #[topic]
    pub report_id: BytesN<32>,
    pub amount: i128,
    pub remaining_stake: i128,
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
        .expect("config is set in the constructor")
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

fn require_admin(env: &Env, candidate: &Address) {
    candidate.require_auth();
    if candidate != &admin(env) {
        panic_with_error!(env, VaultError::Unauthorized);
    }
}

fn slash_bps(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::SlashBps)
        .unwrap_or(0)
}

#[contractimpl]
impl CoveredVault {
    /// Initialises the vault.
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
    pub fn update_thresholds(
        env: Env,
        caller: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
    ) {
        require_admin(&env, &caller);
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
        let new_balance = balance_of(&env, &from)
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidAmount));
        set_balance(&env, &from, new_balance);
        bump_instance(&env);
        Deposited {
            from,
            amount,
            balance_after: new_balance,
        }
        .publish(&env);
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

    /// Withdraw `amount` from the caller's vault balance immediately. Never
    /// blocked by coverage — users can always exit regardless of status.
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
        let new_balance = current - amount;
        set_balance(&env, &to, new_balance);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &amount,
        );
        bump_instance(&env);
        Withdrawn {
            to,
            amount,
            balance_after: new_balance,
        }
        .publish(&env);
        new_balance
    }

    /// Queue a withdrawal for execution after the configured delay.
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
        bump_instance(&env);
        Withdrawn {
            to,
            amount: pending.amount,
            balance_after: new_balance,
        }
        .publish(&env);
        new_balance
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

    /// The vault's actual on-chain token balance, read straight from the
    /// asset's SAC rather than the internally tracked per-depositor sum.
    pub fn get_balance(env: Env) -> i128 {
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).balance(&env.current_contract_address())
    }

    pub fn config(env: Env) -> VaultConfig {
        config(&env)
    }

    /// Return `true` when a positive deposit would pass the coverage gate right now.
    pub fn can_deposit(env: Env) -> bool {
        is_open(&env, &config(&env))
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

    pub fn pending_admin(env: Env) -> Option<Address> {
        pending_admin(&env)
    }

    /// Propose a new admin for the vault's two-step admin transfer.
    pub fn propose_admin(env: Env, new_admin: Address) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::PendingAdmin, &new_admin);
        bump_instance(&env);
        VaultAdminProposed { new_admin }.publish(&env);
    }

    /// Accept a pending admin proposal, transferring admin control.
    pub fn accept_admin(env: Env) {
        let new_admin = match pending_admin(&env) {
            Some(new_admin) => new_admin,
            None => panic_with_error!(&env, VaultError::NoPendingAdmin),
        };
        new_admin.require_auth();
        let old_admin = admin(&env);
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        bump_instance(&env);
        VaultAdminTransferred {
            old_admin,
            new_admin,
        }
        .publish(&env);
    }

    /// Alias of `propose_admin` kept for clients that use the vault-qualified name.
    pub fn propose_vault_admin(env: Env, new_admin: Address) {
        Self::propose_admin(env, new_admin);
    }

    /// Alias of `accept_admin` kept for clients that use the vault-qualified name.
    pub fn accept_vault_admin(env: Env) {
        Self::accept_admin(env);
    }

    /// Alias of `pending_admin` kept for clients that use the vault-qualified name.
    pub fn pending_vault_admin(env: Env) -> Option<Address> {
        pending_admin(&env)
    }

    /// Configure the fraction of a reporter's tracked stake slashed after a
    /// confirmed dispute, in basis points (1..=10_000).
    pub fn set_slash_config(env: Env, slash_bps: u32) {
        admin(&env).require_auth();
        if slash_bps == 0 || slash_bps > BPS_DENOMINATOR as u32 {
            panic_with_error!(&env, VaultError::InvalidSlashConfig);
        }
        env.storage().instance().set(&DataKey::SlashBps, &slash_bps);
        bump_instance(&env);
        SlashConfigSet { slash_bps }.publish(&env);
    }

    /// The configured slash fraction in basis points, or `0` when unset.
    pub fn get_slash_bps(env: Env) -> u32 {
        slash_bps(&env)
    }

    /// Slash a reporter's registry-tracked stake after their report's dispute
    /// has reached the registry's rejection quorum. Only the vault admin may
    /// call this, and each report id can be slashed once.
    pub fn slash_reporter(env: Env, reporter: Address, report_id: BytesN<32>) -> i128 {
        admin(&env).require_auth();
        let bps = slash_bps(&env);
        if bps == 0 {
            panic_with_error!(&env, VaultError::InvalidSlashConfig);
        }
        let slashed_key = DataKey::Slashed(report_id.clone());
        if env.storage().persistent().has(&slashed_key) {
            panic_with_error!(&env, VaultError::AlreadySlashed);
        }
        let cfg = config(&env);
        let registry_id = CoverageLedgerClient::new(&env, &cfg.ledger).registry();
        let registry = RegistryClient::new(&env, &registry_id);
        if !registry.dispute_confirmed(&report_id) {
            panic_with_error!(&env, VaultError::DisputeNotConfirmed);
        }
        let stake = registry.stake_of(&reporter);
        let amount = stake
            .checked_mul(bps as i128)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidSlashAmount))
            / BPS_DENOMINATOR;
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidSlashAmount);
        }
        let remaining_stake =
            registry.slash_stake(&env.current_contract_address(), &reporter, &amount);
        env.storage().persistent().set(&slashed_key, &true);
        env.storage().persistent().extend_ttl(
            &slashed_key,
            PERSISTENT_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        bump_instance(&env);
        ReporterSlashed {
            reporter,
            report_id,
            amount,
            remaining_stake,
        }
        .publish(&env);
        remaining_stake
    }
}

#[cfg(test)]
mod test;
