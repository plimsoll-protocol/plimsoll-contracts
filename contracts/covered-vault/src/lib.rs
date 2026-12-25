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
    AlertThreshold,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum VaultError {
    InvalidAmount = 1,
    NotCovered = 2,
    InsufficientBalance = 3,
    InvalidThreshold = 4,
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

/// Coverage is below the vault's configured alert threshold. A keeper can watch
/// for this event to restate reserves before deposits start failing.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverageAlert {
    #[topic]
    pub asset: Address,
    pub bps: u32,
    pub threshold_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AlertThresholdUpdated {
    pub old_threshold_bps: u32,
    pub new_threshold_bps: u32,
}

#[contract]
pub struct CoveredVault;

fn config(env: &Env) -> VaultConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .expect("config is set in the constructor")
}

/// The vault's alert threshold in basis points. Zero disables alerts.
fn alert_threshold(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::AlertThreshold)
        .unwrap_or(0)
}

/// The current coverage ratio, or `None` when the ledger has no figure.
fn current_coverage_bps(env: &Env, cfg: &VaultConfig) -> Option<u32> {
    CoverageLedgerClient::new(env, &cfg.ledger)
        .coverage(&cfg.asset, &cfg.min_tier)
        .map(|coverage| coverage.bps)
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

    /// Configure the coverage alert threshold in basis points. The vault's
    /// approver authorises the change. Zero disables alerts.
    pub fn set_alert_threshold(env: Env, threshold_bps: u32) {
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

    /// Whether a positive deposit would pass the coverage gate right now.
    pub fn can_deposit(env: Env) -> bool {
        is_open(&env, &config(&env))
    }
}

#[cfg(test)]
mod test;
