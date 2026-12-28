//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger.
//! Withdrawals are never blocked.
#![no_std]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::needless_borrows_for_generic_args)]

use plimsoll_types::{
    CoverageLedgerClient, LockedBalance, Tier, VaultBalance, VaultMigration, VaultMigrationClient,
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
    MinDeposit,
    Locked(Address),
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
    BelowMinimumDeposit = 6,
    InvalidMaturity = 7,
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
pub struct Withdrawn {
    #[topic]
    pub to: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveLocked {
    #[topic]
    pub from: Address,
    pub amount: i128,
    pub unlock_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveMatured {
    #[topic]
    pub holder: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MinDepositUpdated {
    pub old_min_deposit: i128,
    pub new_min_deposit: i128,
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

fn read_locked(env: &Env, who: &Address) -> Vec<LockedBalance> {
    let key = DataKey::Locked(who.clone());
    let lots = env
        .storage()
        .persistent()
        .get::<_, Vec<LockedBalance>>(&key)
        .unwrap_or_else(|| Vec::new(env));
    if !lots.is_empty() {
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    }
    lots
}

fn write_locked(env: &Env, who: &Address, lots: &Vec<LockedBalance>) {
    let key = DataKey::Locked(who.clone());
    if lots.is_empty() {
        env.storage().persistent().remove(&key);
        return;
    }
    env.storage().persistent().set(&key, lots);
    env.storage()
        .persistent()
        .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}

/// Sum the mature and still-locked lots for `who` at the current timestamp.
fn locked_breakdown(env: &Env, who: &Address) -> (i128, i128) {
    let now = env.ledger().timestamp();
    let mut matured: i128 = 0;
    let mut locked: i128 = 0;
    for lot in read_locked(env, who).iter() {
        if lot.unlock_at <= now {
            matured = matured
                .checked_add(lot.amount)
                .unwrap_or_else(|| panic_with_error!(env, VaultError::InvalidAmount));
        } else {
            locked = locked
                .checked_add(lot.amount)
                .unwrap_or_else(|| panic_with_error!(env, VaultError::InvalidAmount));
        }
    }
    (matured, locked)
}

/// Move matured lots into liquid accounting and return the moved amount.
fn release_matured(env: &Env, who: &Address) -> i128 {
    let now = env.ledger().timestamp();
    let lots = read_locked(env, who);
    if lots.is_empty() {
        return 0;
    }
    let mut remaining = Vec::new(env);
    let mut matured: i128 = 0;
    for lot in lots.iter() {
        if lot.unlock_at <= now {
            matured = matured
                .checked_add(lot.amount)
                .unwrap_or_else(|| panic_with_error!(env, VaultError::InvalidAmount));
        } else {
            remaining.push_back(lot);
        }
    }
    if matured > 0 {
        write_locked(env, who, &remaining);
    }
    matured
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
        approver: Address,
        large_withdrawal_threshold: i128,
    ) {
        let cfg = VaultConfig {
            admin: admin.clone(),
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
        if amount < Self::min_deposit(env.clone()) {
            panic_with_error!(&env, VaultError::BelowMinimumDeposit);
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
            &env.current_contract_address(),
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

    /// Deposit `amount` as a locked reserve that becomes liquid at `unlock_at`.
    /// Returns the holder's total balance (liquid plus locked).
    pub fn deposit_locked(env: Env, from: Address, amount: i128, unlock_at: u64) -> i128 {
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
        if amount < Self::min_deposit(env.clone()) {
            panic_with_error!(&env, VaultError::BelowMinimumDeposit);
        }
        if unlock_at <= env.ledger().timestamp() {
            panic_with_error!(&env, VaultError::InvalidMaturity);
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
        let mut lots = read_locked(&env, &from);
        lots.push_back(LockedBalance {
            holder: from.clone(),
            amount,
            unlock_at,
        });
        write_locked(&env, &from, &lots);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        ReserveLocked {
            from: from.clone(),
            amount,
            unlock_at,
        }
        .publish(&env);
        Self::total_balance(env, from)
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
        let matured = release_matured(&env, &to);
        if matured > 0 {
            ReserveMatured {
                holder: to.clone(),
                amount: matured,
            }
            .publish(&env);
        }
        let current = balance_of(&env, &to)
            .checked_add(matured)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidAmount));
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
        Self::liquid_balance(env, of)
    }

    /// Liquid balance: stored liquid funds plus locked lots that have matured.
    pub fn liquid_balance(env: Env, of: Address) -> i128 {
        let (matured, _) = locked_breakdown(&env, &of);
        balance_of(&env, &of)
            .checked_add(matured)
            .unwrap_or(i128::MAX)
    }

    /// Locked balance: only lots whose `unlock_at` is still in the future.
    pub fn locked_balance(env: Env, of: Address) -> i128 {
        locked_breakdown(&env, &of).1
    }

    /// Liquid plus locked balance.
    pub fn total_balance(env: Env, of: Address) -> i128 {
        let (matured, locked) = locked_breakdown(&env, &of);
        balance_of(&env, &of)
            .checked_add(matured)
            .and_then(|value| value.checked_add(locked))
            .unwrap_or(i128::MAX)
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

    /// Set the smallest positive deposit the vault accepts. Authorised by the
    /// admin of the coverage ledger in the vault's config.
    pub fn set_min_deposit(env: Env, min_deposit: i128) {
        let cfg = config(&env);
        CoverageLedgerClient::new(&env, &cfg.ledger)
            .admin()
            .require_auth();
        if min_deposit < 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let old_min_deposit = Self::min_deposit(env.clone());
        env.storage()
            .instance()
            .set(&DataKey::MinDeposit, &min_deposit);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        MinDepositUpdated {
            old_min_deposit,
            new_min_deposit: min_deposit,
        }
        .publish(&env);
    }

    /// The smallest positive deposit the vault accepts; zero when unset.
    pub fn min_deposit(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::MinDeposit)
            .unwrap_or(0)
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
        let mut locked_lots = Vec::new(&env);
        let mut total: i128 = 0;
        let mut accounts: u32 = 0;
        for holder in holders.iter() {
            let amount = balance_of(&env, &holder);
            let mut has_value = false;
            if amount > 0 {
                total = total
                    .checked_add(amount)
                    .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
                balances.push_back(VaultBalance {
                    holder: holder.clone(),
                    amount,
                });
                has_value = true;
            }
            for lot in read_locked(&env, &holder).iter() {
                if lot.amount > 0 {
                    total = total
                        .checked_add(lot.amount)
                        .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
                    locked_lots.push_back(lot);
                    has_value = true;
                }
            }
            if has_value {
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
        let empty = Vec::new(&env);
        for holder in holders.iter() {
            set_balance(&env, &holder, 0);
            write_locked(&env, &holder, &empty);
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
            locked: locked_lots,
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
        let mut seen: Vec<Address> = Vec::new(&env);
        for entry in migration.balances.iter() {
            if entry.amount <= 0 {
                panic_with_error!(&env, VaultError::InvalidMigration);
            }
            total = total
                .checked_add(entry.amount)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
            if !seen.contains(&entry.holder) {
                seen.push_back(entry.holder.clone());
                accounts = accounts.saturating_add(1);
            }
        }
        for entry in migration.locked.iter() {
            if entry.amount <= 0 {
                panic_with_error!(&env, VaultError::InvalidMigration);
            }
            total = total
                .checked_add(entry.amount)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidMigration));
            if !seen.contains(&entry.holder) {
                seen.push_back(entry.holder.clone());
                accounts = accounts.saturating_add(1);
            }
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
        for entry in migration.locked.iter() {
            let mut lots = read_locked(&env, &entry.holder);
            lots.push_back(entry.clone());
            write_locked(&env, &entry.holder, &lots);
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
