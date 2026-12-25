//! Reference consumer: a single-asset deposit vault that refuses deposits
//! while the asset is not covered according to the coverage ledger. Large
//! withdrawals require a secondary approver, regardless of coverage status.
#![no_std]
// The deployment ABI and its generated Soroban wrapper take seven arguments plus Env.
#![allow(clippy::too_many_arguments)]

use plimsoll_types::{
    CoverageLedgerClient, Tier, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO,
    PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    Address, Env,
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
    Bond(Address),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct BondRecord {
    amount: i128,
    locked_at: u64,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum VaultError {
    InvalidAmount = 1,
    NotCovered = 2,
    InsufficientBalance = 3,
    InvalidThreshold = 4,
    NoBond = 5,
    ReporterNotDark = 6,
    ReporterDark = 7,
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
pub struct BondLocked {
    #[topic]
    pub reporter: Address,
    pub amount: i128,
    pub bond_after: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BondWithdrawn {
    #[topic]
    pub reporter: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BondForfeited {
    #[topic]
    pub reporter: Address,
    pub amount: i128,
    pub recipient: Address,
}

#[contract]
pub struct CoveredVault;

fn config(env: &Env) -> VaultConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .expect("config is set in the constructor")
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
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
    }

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
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        Deposited { from, amount }.publish(&env);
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
        is_open(&env, &config(&env))
    }

    /// Lock `amount` of the vault's asset as a coverage bond for `reporter`.
    /// The tokens move into the vault and stay locked until the reporter
    /// withdraws them while in good standing or a keeper forfeits them after
    /// the reporter goes dark. A second lock adds to the same bond.
    pub fn lock_bond(env: Env, reporter: Address, amount: i128) -> i128 {
        reporter.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        let cfg = config(&env);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &reporter,
            env.current_contract_address(),
            &amount,
        );
        let now = env.ledger().timestamp();
        let mut bond = read_bond(&env, &reporter).unwrap_or(BondRecord {
            amount: 0,
            locked_at: now,
        });
        bond.amount = bond
            .amount
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::InvalidAmount));
        write_bond(&env, &reporter, Some(&bond));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        BondLocked {
            reporter,
            amount,
            bond_after: bond.amount,
        }
        .publish(&env);
        bond.amount
    }

    /// Return a reporter's whole bond to them. Fails with `ReporterDark` once
    /// the reporter has gone dark, so the bond cannot be pulled out from under
    /// a pending forfeiture.
    pub fn withdraw_bond(env: Env, reporter: Address) -> i128 {
        reporter.require_auth();
        let cfg = config(&env);
        let bond = match read_bond(&env, &reporter) {
            Some(bond) => bond,
            None => panic_with_error!(&env, VaultError::NoBond),
        };
        if reporter_is_dark(&env, &cfg, &reporter, &bond) {
            panic_with_error!(&env, VaultError::ReporterDark);
        }
        write_bond(&env, &reporter, None);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &reporter,
            &bond.amount,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        BondWithdrawn {
            reporter,
            amount: bond.amount,
        }
        .publish(&env);
        bond.amount
    }

    /// Forfeit a dark reporter's bond to the vault's approver. Permissionless
    /// once the reporter is dark, so a keeper can enforce it without waiting
    /// for the approver to act.
    pub fn forfeit_bond(env: Env, reporter: Address) -> i128 {
        let cfg = config(&env);
        let bond = match read_bond(&env, &reporter) {
            Some(bond) => bond,
            None => panic_with_error!(&env, VaultError::NoBond),
        };
        if !reporter_is_dark(&env, &cfg, &reporter, &bond) {
            panic_with_error!(&env, VaultError::ReporterNotDark);
        }
        write_bond(&env, &reporter, None);
        token::TokenClient::new(&env, &cfg.asset).transfer(
            &env.current_contract_address(),
            &cfg.approver,
            &bond.amount,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        BondForfeited {
            reporter,
            amount: bond.amount,
            recipient: cfg.approver,
        }
        .publish(&env);
        bond.amount
    }

    /// The bond `reporter` currently has locked in the vault.
    pub fn bond_of(env: Env, reporter: Address) -> i128 {
        read_bond(&env, &reporter)
            .map(|bond| bond.amount)
            .unwrap_or(0)
    }

    /// True when `reporter` has a bond and has gone dark. False without a
    /// bond and always false while the coverage ledger is paused.
    pub fn is_reporter_dark(env: Env, reporter: Address) -> bool {
        let cfg = config(&env);
        match read_bond(&env, &reporter) {
            Some(bond) => reporter_is_dark(&env, &cfg, &reporter, &bond),
            None => false,
        }
    }
}

#[cfg(test)]
mod test;
