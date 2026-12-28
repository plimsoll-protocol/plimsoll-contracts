//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger.
//! Withdrawals are never blocked.
#![no_std]
// The deployment ABI and its generated Soroban wrapper take seven arguments plus Env.
#![allow(clippy::too_many_arguments)]

mod audit;
mod health;

pub use audit::{AuditAction, AuditEntry};

use plimsoll_types::{
    CoverageLedgerClient, Tier, VaultBalance, VaultMigration, VaultMigrationClient,
    INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    Address, Env, Executable, Vec,
};

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultConfig {
    pub ledger: Address,
    pub asset: Address,
    pub min_bps: u32,
    pub max_age: u64,
    pub min_tier: Tier,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Config,
    MigratedTo,
    MigratedFrom,
    Balance(Address),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum VaultError {
    InvalidAmount = 1,
    NotCovered = 2,
    InsufficientBalance = 3,
    Migrated = 4,
    InvalidMigration = 5,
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

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultMigrated {
    #[topic]
    pub new_vault: Address,
    pub total: i128,
    pub accounts: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigrationImported {
    #[topic]
    pub from_vault: Address,
    pub total: i128,
    pub accounts: u32,
}

#[contract]
pub struct CoveredVault;

fn config(env: &Env) -> VaultConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .expect("config is set in the constructor")
}

/// The coverage gate `deposit` applies, with the stored config.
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
    pub fn __constructor(
        env: Env,
        ledger: Address,
        asset: Address,
        min_bps: u32,
        max_age: u64,
        min_tier: Tier,
    ) {
        let cfg = VaultConfig {
            ledger,
            asset,
            min_bps,
            max_age,
            min_tier,
        };
        env.storage().instance().set(&DataKey::Config, &cfg);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
    }

    pub fn deposit(env: Env, from: Address, amount: i128) -> i128 {
        from.require_auth();
        if env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::MigratedTo)
            .is_some()
        {
            panic_with_error!(&env, VaultError::Migrated);
        }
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
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        Deposited { from, amount }.publish(&env);
        new_balance
    }

    pub fn withdraw(env: Env, to: Address, amount: i128) -> i128 {
        to.require_auth();
        if env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::MigratedTo)
            .is_some()
        {
            panic_with_error!(&env, VaultError::Migrated);
        }
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let current = balance_of(&env, &to);
        if amount > current {
            panic_with_error!(&env, VaultError::InsufficientBalance);
        }
        let new_balance = current - amount;
        set_balance(&env, &to, new_balance);
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &to,
            &amount,
        );
        Withdrawn { to, amount }.publish(&env);
        new_balance
    }

    pub fn balance(env: Env, of: Address) -> i128 {
        balance_of(&env, &of)
    }

    pub fn config(env: Env) -> VaultConfig {
        config(&env)
    }

    /// Whether a positive deposit would pass the coverage gate right now.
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

    /// Move all accounting and tokens for `holders` to a newly deployed vault.
    /// Authorised by the coverage ledger's admin. Fails unless the listed
    /// holders' balances sum to the vault's token balance.
    pub fn migrate(env: Env, new_vault: Address, holders: Vec<Address>) {
        let cfg = config(&env);
        CoverageLedgerClient::new(&env, &cfg.ledger)
            .admin()
            .require_auth();
        if env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::MigratedTo)
            .is_some()
        {
            panic_with_error!(&env, VaultError::Migrated);
        }
        if new_vault == env.current_contract_address()
            || !matches!(new_vault.executable(), Some(Executable::Wasm(_)))
        {
            panic_with_error!(&env, VaultError::InvalidMigration);
        }

        let mut balances = Vec::new(&env);
        let mut total: i128 = 0;
        let mut accounts: u32 = 0;
        for holder in holders.iter() {
            let amount = balance_of(&env, &holder);
            if amount > 0 {
                total = total
                    .checked_add(amount)
                    .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
                balances.push_back(VaultBalance {
                    holder: holder.clone(),
                    amount,
                });
                accounts = accounts.saturating_add(1);
            }
        }
        let token_client = token::TokenClient::new(&env, &cfg.asset);
        if token_client.balance(&env.current_contract_address()) != total {
            panic_with_error!(&env, VaultError::InvalidMigration);
        }

        env.storage()
            .instance()
            .set(&DataKey::MigratedTo, &new_vault);
        for entry in balances.iter() {
            set_balance(&env, &entry.holder, 0);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        if total > 0 {
            token_client.transfer(&env.current_contract_address(), &new_vault, &total);
        }
        let migration = VaultMigration {
            from: env.current_contract_address(),
            ledger: cfg.ledger,
            asset: cfg.asset,
            min_bps: cfg.min_bps,
            max_age: cfg.max_age,
            min_tier: cfg.min_tier,
            balances,
        };
        VaultMigrationClient::new(&env, &new_vault)
            .import_migration(&env.current_contract_address(), &migration);
        VaultMigrated {
            new_vault,
            total,
            accounts,
        }
        .publish(&env);
    }

    /// Accept a migration from `from_vault`. Authorised by the ledger admin
    /// and by the calling vault, and only once per destination vault.
    pub fn import_migration(env: Env, from_vault: Address, migration: VaultMigration) {
        let cfg = config(&env);
        CoverageLedgerClient::new(&env, &cfg.ledger)
            .admin()
            .require_auth();
        from_vault.require_auth();
        if env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::MigratedFrom)
            .is_some()
        {
            panic_with_error!(&env, VaultError::Migrated);
        }
        if from_vault == env.current_contract_address()
            || migration.from != from_vault
            || migration.ledger != cfg.ledger
            || migration.asset != cfg.asset
            || migration.min_bps != cfg.min_bps
            || migration.max_age != cfg.max_age
            || migration.min_tier != cfg.min_tier
        {
            panic_with_error!(&env, VaultError::InvalidMigration);
        }
        let mut total: i128 = 0;
        let mut accounts: u32 = 0;
        for entry in migration.balances.iter() {
            if entry.amount <= 0 {
                panic_with_error!(&env, VaultError::InvalidMigration);
            }
            total = total
                .checked_add(entry.amount)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
            accounts = accounts.saturating_add(1);
        }
        let token_client = token::TokenClient::new(&env, &cfg.asset);
        if token_client.balance(&env.current_contract_address()) < total {
            panic_with_error!(&env, VaultError::InvalidMigration);
        }
        env.storage()
            .instance()
            .set(&DataKey::MigratedFrom, &from_vault);
        for entry in migration.balances.iter() {
            let current = balance_of(&env, &entry.holder);
            let new_balance = current
                .checked_add(entry.amount)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
            set_balance(&env, &entry.holder, new_balance);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        MigrationImported {
            from_vault,
            total,
            accounts,
        }
        .publish(&env);
    }
}

#[cfg(test)]
mod test;
