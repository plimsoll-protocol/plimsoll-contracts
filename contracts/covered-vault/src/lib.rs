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
    CoverageLedgerClient, ReserveDenomination, Tier, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD,
    PERSISTENT_EXTEND_TO, PERSISTENT_THRESHOLD,
};
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    Address, Env, String,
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
    ReserveDenomination,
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

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveDenominationSet {
    pub denomination: ReserveDenomination,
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
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        Deposited { from, amount }.publish(&env);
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
        new_balance
    }

    pub fn withdraw(env: Env, to: Address, amount: i128) -> i128 {
        to.require_auth();
        require_not_paused(&env);
        if amount <= 0 {
            panic_with_error!(&env, VaultError::InvalidAmount);
        }
        require_not_locked(&env, &to);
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

    /// Set the minimum coverage ratio (bps) the asset must maintain to stay
    /// healthy. A value of zero is rejected; the floor is always positive.
    /// Changing the floor affects the next `sync_at_risk` call, not past
    /// events or deposit results.
    pub fn set_coverage_floor(env: Env, floor_bps: u32) {
        admin(&env).require_auth();
        if floor_bps == 0 {
            panic_with_error!(&env, VaultError::InvalidCoverageFloor);
        }
        let cfg = config(&env);
        let old_floor_bps = coverage_floor(&env, &cfg);
        env.storage()
            .instance()
            .set(&DataKey::CoverageFloor, &floor_bps);
        bump_instance(&env);
        CoverageFloorUpdated {
            old_floor_bps,
            new_floor_bps: floor_bps,
        }
        .publish(&env);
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

    /// Record the reserve currency denomination. The approver authorises the
    /// same way it authorises large withdrawals.
    pub fn set_reserve_denomination(env: Env, denomination: ReserveDenomination) {
        let cfg = config(&env);
        cfg.approver.require_auth();
        env.storage()
            .instance()
            .set(&DataKey::ReserveDenomination, &denomination);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
        ReserveDenominationSet { denomination }.publish(&env);
    }
}

#[cfg(test)]
mod test;
