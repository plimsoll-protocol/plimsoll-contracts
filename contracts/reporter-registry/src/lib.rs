//! Reporter registry: decides which addresses may post reserve reports and
//! supply snapshots to the coverage ledger, and in which role.
//!
//! Read-only entry points live in [`views`]; shared validation rules live in
//! the `plimsoll-validation` crate.
#![no_std]

use plimsoll_types::{
    PendingUpgrade, ReporterInfo, Role, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD,
    PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD, RE_REGISTER_COOLDOWN_LEDGERS,
    UPGRADE_DELAY_LEDGERS,
};
use plimsoll_validation::{
    validate_metadata, validate_name, validate_positive_amount, ValidationError,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, Address,
    Bytes, BytesN, ContractExecutable, Env, String,
};

const MAX_NAME_LEN: u32 = 64;

#[contracttype]
#[derive(Clone)]
pub(crate) enum DataKey {
    Admin,
    Reporter(Address),
    Revoked(Address),
    PendingUpgrade,
    /// SHA-256 of an optional API key for automated posting.
    ApiKeyHash(Address),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum RegistryError {
    ReporterNotFound = 1,
    InvalidName = 2,
    UpgradeNotProposed = 3,
    UpgradeDelayNotElapsed = 4,
    // Retained for wire compatibility; these are no longer raised.
    InvalidMetadata = 5,
    InvalidStakeAmount = 6,
    InsufficientStake = 7,
    TooManyTags = 8,
    UntrustedLedger = 9,
    CooldownActive = 10,
    InvalidApiKeyHash = 11,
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
pub struct ReporterRevoked {
    #[topic]
    pub reporter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterApiKeySet {
    #[topic]
    pub reporter: Address,
    pub api_key_hash: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterApiKeyCleared {
    #[topic]
    pub reporter: Address,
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

#[contract]
pub struct ReporterRegistry;

pub(crate) fn admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .expect("admin is set in the constructor")
}

pub(crate) fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

fn pending(env: &Env) -> Option<PendingUpgrade> {
    env.storage().instance().get(&DataKey::PendingUpgrade)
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

    /// Add a reporter, or change an existing reporter's role and name.
    pub fn set_reporter(env: Env, reporter: Address, role: Role, name: String) {
        admin(&env).require_auth();
        if name.is_empty() || name.len() > MAX_NAME_LEN {
            panic_with_error!(&env, RegistryError::InvalidName);
        }
        let key = DataKey::Reporter(reporter.clone());
        let added_at = match env.storage().persistent().get::<_, ReporterInfo>(&key) {
            Some(existing) => existing.added_at,
            None => {
                let revoked_key = DataKey::Revoked(reporter.clone());
                if let Some(revoked_at) = env.storage().persistent().get::<_, u32>(&revoked_key) {
                    env.storage().persistent().extend_ttl(
                        &revoked_key,
                        PERSISTENT_THRESHOLD,
                        PERSISTENT_EXTEND_TO,
                    );
                    let ready_at = revoked_at.saturating_add(RE_REGISTER_COOLDOWN_LEDGERS);
                    if env.ledger().sequence() < ready_at {
                        panic_with_error!(&env, RegistryError::CooldownActive);
                    }
                    env.storage().persistent().remove(&revoked_key);
                }
                env.ledger().timestamp()
            }
        };
        let info = ReporterInfo {
            role,
            name: name.clone(),
            added_at,
        };
        env.storage().persistent().set(&key, &info);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterRegistrationConfirmed {
            reporter,
            role: pending.role,
            name: pending.name,
        }
        .publish(&env);
    }

    pub fn revoke(env: Env, reporter: Address) {
        admin(&env).require_auth();
        let key = DataKey::Reporter(reporter.clone());
        if !env.storage().persistent().has(&key) {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        env.storage().persistent().remove(&key);
        let revoked_key = DataKey::Revoked(reporter.clone());
        env.storage()
            .persistent()
            .set(&revoked_key, &env.ledger().sequence());
        env.storage().persistent().extend_ttl(
            &revoked_key,
            PERSISTENT_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        bump_instance(&env);
        ReporterRevoked { reporter }.publish(&env);
    }

    pub fn role_of(env: Env, reporter: Address) -> Option<Role> {
        if Self::is_reporter_suspended(env.clone(), reporter.clone()) {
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

    /// Store or replace the SHA-256 hash of a reporter's optional API key.
    pub fn set_reporter_api_key(env: Env, reporter: Address, api_key_hash: BytesN<32>) {
        admin(&env).require_auth();
        let reporter_key = DataKey::Reporter(reporter.clone());
        if !env.storage().persistent().has(&reporter_key) {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        env.storage().persistent().extend_ttl(
            &reporter_key,
            PERSISTENT_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        if api_key_hash == BytesN::from_array(&env, &[0u8; 32]) {
            panic_with_error!(&env, RegistryError::InvalidApiKeyHash);
        }
        let key = DataKey::ApiKeyHash(reporter.clone());
        env.storage().persistent().set(&key, &api_key_hash);
        env.storage()
            .persistent()
            .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        bump_instance(&env);
        ReporterApiKeySet {
            reporter,
            api_key_hash,
        }
        .publish(&env);
    }

    /// Remove a reporter's API key hash. Clearing an absent hash is a no-op.
    pub fn clear_reporter_api_key(env: Env, reporter: Address) {
        admin(&env).require_auth();
        let reporter_key = DataKey::Reporter(reporter.clone());
        if !env.storage().persistent().has(&reporter_key) {
            panic_with_error!(&env, RegistryError::ReporterNotFound);
        }
        env.storage().persistent().extend_ttl(
            &reporter_key,
            PERSISTENT_THRESHOLD,
            PERSISTENT_EXTEND_TO,
        );
        env.storage()
            .persistent()
            .remove(&DataKey::ApiKeyHash(reporter.clone()));
        bump_instance(&env);
        ReporterApiKeyCleared { reporter }.publish(&env);
    }

    /// The stored API key hash for `reporter`, if one is set.
    pub fn reporter_api_key_hash(env: Env, reporter: Address) -> Option<BytesN<32>> {
        let key = DataKey::ApiKeyHash(reporter);
        let hash = env.storage().persistent().get::<_, BytesN<32>>(&key);
        if hash.is_some() {
            env.storage()
                .persistent()
                .extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
        }
        hash
    }

    /// True when SHA-256 of `api_key` equals the reporter's stored hash.
    /// Returns false when the reporter has no hash set.
    pub fn verify_reporter_api_key(env: Env, reporter: Address, api_key: Bytes) -> bool {
        match Self::reporter_api_key_hash(env.clone(), reporter) {
            Some(stored) => env.crypto().sha256(&api_key).to_bytes() == stored,
            None => false,
        }
    }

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
mod slash_test;
#[cfg(test)]
mod suspension_test;
#[cfg(test)]
mod test;
