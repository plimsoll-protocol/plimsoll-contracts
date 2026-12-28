extern crate std;

use super::*;
use coverage_ledger::{CoverageLedger, CoverageLedgerClient as LedgerClient};
use plimsoll_types::Role;
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    Address, BytesN, Env, String, Vec,
};

const T0: u64 = 1_700_000_000;
const DAY: u64 = 86_400;
const UNIT: i128 = 10_000_000;

struct Fixture {
    env: Env,
    vault: CoveredVaultClient<'static>,
    ledger: LedgerClient<'static>,
    registry: ReporterRegistryClient<'static>,
    token: TokenClient<'static>,
    sac: Address,
    issuer: Address,
    poster: Address,
    auditor: Address,
    user: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);
    let admin = Address::generate(&env);
    let vault_admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin.clone(), registry_id.clone()));
    let ledger = LedgerClient::new(&env, &ledger_id);

    // The SAC admin is a contract address; the asset's issuer is the G-account
    // the test host creates, which is what `name()` reports.
    let sac_admin = Address::generate(&env);
    let handle = env.register_stellar_asset_contract_v2(sac_admin);
    let sac = handle.address();
    let issuer = handle.issuer().address();
    ledger.list_asset(&sac);

    let poster = Address::generate(&env);
    registry.set_reporter(
        &poster,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );

    let vault_id = env.register(
        CoveredVault,
        (ledger_id, sac.clone(), 10_000u32, DAY, Tier::IssuerSigned),
    );
    registry.set_slash_authority(&vault_id);
    let vault = CoveredVaultClient::new(&env, &vault_id);
    let user = Address::generate(&env);
    StellarAssetClient::new(&env, &sac).mint(&user, &(1_000 * UNIT));
    let token = TokenClient::new(&env, &sac);
    Fixture {
        env,
        vault,
        ledger,
        registry,
        token,
        sac,
        issuer,
        poster,
        auditor,
        user,
    }
}

fn open_gate(f: &Fixture) {
    f.ledger.post_supply(
        &f.poster,
        &f.token.address,
        &(100 * UNIT),
        &f.env.ledger().sequence(),
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.token.address,
        &(100 * UNIT),
        &T0,
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://example.org/reserve.pdf"),
    );
}

#[test]
fn deposit_allowed_when_covered() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    let bal = f.vault.deposit(&f.user, &(100 * UNIT));
    assert_eq!(bal, 100 * UNIT);
    assert_eq!(f.vault.balance(&f.user), 100 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 100 * UNIT);
    assert_eq!(f.token.balance(&f.user), 900 * UNIT);
}

#[test]
fn deposit_refused_when_under_backed() {
    let f = setup();
    report(&f, 1_000 * UNIT, 999 * UNIT);
    let res = f.vault.try_deposit(&f.user, &(100 * UNIT));
    assert_eq!(res, Err(Ok(VaultError::NotCovered.into())));
    assert_eq!(f.token.balance(&f.user), 1_000 * UNIT);
}

#[test]
fn deposit_refused_without_any_report() {
    let f = setup();
    let res = f.vault.try_deposit(&f.user, &UNIT);
    assert_eq!(res, Err(Ok(VaultError::NotCovered.into())));
}

#[test]
fn deposit_refused_when_stale() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.env.ledger().set_timestamp(T0 + DAY + 1);
    let res = f.vault.try_deposit(&f.user, &UNIT);
    assert_eq!(res, Err(Ok(VaultError::NotCovered.into())));
}

#[test]
fn withdraw_works_even_when_not_covered() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    // Coverage lapses; the user can still get out.
    f.env.ledger().set_timestamp(T0 + 10 * DAY);
    let bal = f.vault.withdraw(&f.user, &(40 * UNIT));
    assert_eq!(bal, 60 * UNIT);
    assert_eq!(f.token.balance(&f.user), 940 * UNIT);
}

#[test]
fn withdraw_more_than_balance_fails() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(10 * UNIT));
    let res = f.vault.try_withdraw(&f.user, &(11 * UNIT));
    assert_eq!(res, Err(Ok(VaultError::InsufficientBalance.into())));
}

#[test]
fn zero_amounts_rejected() {
    let f = setup();
    assert!(!f.vault.can_deposit());
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::NotCovered.into()))
    );
    open_gate(&f);
    assert!(f.vault.can_deposit());
    assert_eq!(f.vault.deposit(&f.user, &(40 * UNIT)), 40 * UNIT);
    assert_eq!(f.vault.balance(&f.user), 40 * UNIT);
    assert_eq!(f.vault.get_balance(), 40 * UNIT);
    assert_eq!(f.vault.withdraw(&f.user, &(10 * UNIT)), 30 * UNIT);
    // Large withdrawal needs the approver's auth (mock_all_auths allows it).
    assert_eq!(f.vault.withdraw(&f.user, &(30 * UNIT)), 0);
    assert_eq!(
        f.vault.try_withdraw(&f.user, &1),
        Err(Ok(VaultError::InsufficientBalance.into()))
    );
    assert_eq!(
        f.vault.try_deposit(&f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    assert_eq!(
        f.vault.try_withdraw(&f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
}

#[test]
fn config_round_trips() {
    let f = setup();
    let cfg = f.vault.config();
    assert_eq!(cfg.asset, f.sac);
    assert_eq!(cfg.min_bps, 10_000);
    assert_eq!(cfg.max_age, DAY);
    assert_eq!(cfg.min_tier, Tier::IssuerSigned);
}

// ---- can_deposit ----------------------------------------------------------

#[test]
fn can_deposit_true_when_covered() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert!(f.vault.can_deposit());
    // ...and a deposit does go through.
    f.vault.deposit(&f.user, &UNIT);
}

#[test]
fn can_deposit_false_when_under_backed() {
    let f = setup();
    report(&f, 1_000 * UNIT, 999 * UNIT);
    assert!(!f.vault.can_deposit());
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::NotCovered.into()))
    );
}

#[test]
fn can_deposit_false_when_stale() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    // Exactly max_age old is still fresh.
    f.env.ledger().set_timestamp(T0 + DAY);
    assert!(f.vault.can_deposit());
    f.env.ledger().set_timestamp(T0 + DAY + 1);
    assert!(!f.vault.can_deposit());
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::NotCovered.into()))
    );
}

#[test]
fn can_deposit_false_without_any_report() {
    let f = setup();
    assert!(!f.vault.can_deposit());
    // Supply alone is not enough either.
    let seq = f.env.ledger().sequence();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &(1_000 * UNIT),
        &seq,
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    assert!(!f.vault.can_deposit());
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::NotCovered.into()))
    );
}

#[test]
fn can_deposit_uses_the_stored_min_tier() {
    let f = setup();
    // A transcriber's figure is below the vault's IssuerSigned floor, so it
    // does not open the vault even though the ratio is fine.
    let transcriber = Address::generate(&f.env);
    ReporterRegistryClient::new(&f.env, &f.ledger.registry()).set_reporter(
        &transcriber,
        &Role::Transcriber,
        &String::from_str(&f.env, "volunteer"),
    );
    let seq = f.env.ledger().sequence();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &(1_000 * UNIT),
        &seq,
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    f.ledger.post_reserve(
        &transcriber,
        &f.sac,
        &(1_000 * UNIT),
        &T0,
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://example.org/report.pdf"),
    );
    assert!(!f.vault.can_deposit());
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::NotCovered.into()))
    );
}

// ---- migration (#304) ------------------------------------------------------

fn fresh_vault(f: &Fixture, min_bps: u32) -> CoveredVaultClient<'static> {
    let id = f.env.register(
        CoveredVault,
        (
            f.ledger.address.clone(),
            f.sac.clone(),
            min_bps,
            DAY,
            Tier::IssuerSigned,
        ),
    );
    CoveredVaultClient::new(&f.env, &id)
}

fn migration_from(f: &Fixture, balances: Vec<VaultBalance>) -> VaultMigration {
    let cfg = f.vault.config();
    VaultMigration {
        from: f.vault.address.clone(),
        ledger: cfg.ledger,
        asset: cfg.asset,
        min_bps: cfg.min_bps,
        max_age: cfg.max_age,
        min_tier: cfg.min_tier,
        balances,
        locked: Vec::new(&f.env),
    }
}

#[test]
fn migration_moves_balances_and_tokens_to_new_vault() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    let new_vault = fresh_vault(&f, 10_000);
    let holders = Vec::from_array(&f.env, [f.user.clone()]);

    f.vault.migrate(&new_vault.address, &holders);

    assert_eq!(f.vault.balance(&f.user), 0);
    assert_eq!(new_vault.balance(&f.user), 100 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 0);
    assert_eq!(f.token.balance(&new_vault.address), 100 * UNIT);
    // The destination vault opens normally and keeps the migrated balance.
    assert_eq!(new_vault.deposit(&f.user, &UNIT), 101 * UNIT);
    // The old vault is closed to deposits and withdrawals.
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::Migrated.into()))
    );
    assert_eq!(
        f.vault.try_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::Migrated.into()))
    );
    assert_eq!(
        f.vault.try_migrate(&new_vault.address, &holders),
        Err(Ok(VaultError::Migrated.into()))
    );
}

#[test]
fn migration_with_a_missing_holder_fails() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    let new_vault = fresh_vault(&f, 10_000);
    let res = f.vault.try_migrate(&new_vault.address, &Vec::new(&f.env));
    assert_eq!(res, Err(Ok(VaultError::InvalidMigration.into())));
    // State is untouched.
    assert_eq!(f.vault.balance(&f.user), 100 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 100 * UNIT);
}

#[test]
fn migration_to_a_non_contract_fails() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &UNIT);
    let holders = Vec::from_array(&f.env, [f.user.clone()]);
    let target = Address::generate(&f.env);
    assert_eq!(
        f.vault.try_migrate(&target, &holders),
        Err(Ok(VaultError::InvalidMigration.into()))
    );
    assert_eq!(
        f.vault.try_migrate(&f.vault.address, &holders),
        Err(Ok(VaultError::InvalidMigration.into()))
    );
}

#[test]
fn destination_vault_rejects_a_mismatched_config() {
    let f = setup();
    let wrong = fresh_vault(&f, 9_000);
    let migration = migration_from(&f, Vec::new(&f.env));
    assert_eq!(
        wrong.try_import_migration(&f.vault.address, &migration),
        Err(Ok(VaultError::InvalidMigration.into()))
    );
}

#[test]
fn destination_vault_imports_only_once() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &UNIT);
    let new_vault = fresh_vault(&f, 10_000);
    let holders = Vec::from_array(&f.env, [f.user.clone()]);
    f.vault.migrate(&new_vault.address, &holders);

    let again = migration_from(&f, Vec::new(&f.env));
    assert_eq!(
        new_vault.try_import_migration(&f.vault.address, &again),
        Err(Ok(VaultError::Migrated.into()))
    );
}

// ---- configurable minimum deposit -----------------------------------------

#[test]
fn min_deposit_defaults_to_zero() {
    let f = setup();
    assert_eq!(f.vault.min_deposit(), 0);
}

#[test]
fn set_min_deposit_blocks_smaller_deposits_and_allows_equal_ones() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert_eq!(f.vault.min_deposit(), 0);
    f.vault.set_min_deposit(&(10 * UNIT));
    assert_eq!(f.vault.min_deposit(), 10 * UNIT);

    let res = f.vault.try_deposit(&f.user, &(5 * UNIT));
    assert_eq!(res, Err(Ok(VaultError::BelowMinimumDeposit.into())));
    assert_eq!(f.vault.balance(&f.user), 0);

    let bal = f.vault.deposit(&f.user, &(10 * UNIT));
    assert_eq!(bal, 10 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 10 * UNIT);
}

#[test]
fn set_min_deposit_rejects_negative_amount() {
    let f = setup();
    let res = f.vault.try_set_min_deposit(&-1);
    assert_eq!(res, Err(Ok(VaultError::InvalidAmount.into())));
    assert_eq!(f.vault.min_deposit(), 0);
}

#[test]
fn set_min_deposit_without_ledger_admin_auth_fails() {
    let f = setup();
    f.env.mock_auths(&[]);
    let res = f.vault.try_set_min_deposit(&(10 * UNIT));
    assert!(res.is_err());
    assert_eq!(f.vault.min_deposit(), 0);
}

// ---- reserve maturity tracking --------------------------------------------

#[test]
fn deposit_locked_separates_liquid_and_locked_balances() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    let unlock_at = T0 + DAY;
    let total = f.vault.deposit_locked(&f.user, &(40 * UNIT), &unlock_at);
    assert_eq!(total, 40 * UNIT);
    assert_eq!(f.vault.liquid_balance(&f.user), 0);
    assert_eq!(f.vault.balance(&f.user), 0);
    assert_eq!(f.vault.locked_balance(&f.user), 40 * UNIT);
    assert_eq!(f.vault.total_balance(&f.user), 40 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 40 * UNIT);
}

#[test]
fn locked_reserves_cannot_be_withdrawn_before_unlock() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit_locked(&f.user, &(40 * UNIT), &(T0 + DAY));
    let res = f.vault.try_withdraw(&f.user, &UNIT);
    assert_eq!(res, Err(Ok(VaultError::InsufficientBalance.into())));
    assert_eq!(f.vault.locked_balance(&f.user), 40 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 40 * UNIT);
}

#[test]
fn locked_reserves_become_liquid_at_unlock() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit_locked(&f.user, &(40 * UNIT), &(T0 + DAY));
    f.env.ledger().set_timestamp(T0 + DAY);
    assert_eq!(f.vault.locked_balance(&f.user), 0);
    assert_eq!(f.vault.liquid_balance(&f.user), 40 * UNIT);
    assert_eq!(f.vault.balance(&f.user), 40 * UNIT);
    assert_eq!(f.vault.total_balance(&f.user), 40 * UNIT);

    let bal = f.vault.withdraw(&f.user, &(40 * UNIT));
    assert_eq!(bal, 0);
    assert_eq!(f.vault.total_balance(&f.user), 0);
    assert_eq!(f.token.balance(&f.user), 1_000 * UNIT);
}

#[test]
fn locked_lots_mature_independently() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit_locked(&f.user, &(10 * UNIT), &(T0 + 100));
    f.vault.deposit_locked(&f.user, &(20 * UNIT), &(T0 + 200));
    assert_eq!(f.vault.locked_balance(&f.user), 30 * UNIT);

    f.env.ledger().set_timestamp(T0 + 100);
    assert_eq!(f.vault.liquid_balance(&f.user), 10 * UNIT);
    assert_eq!(f.vault.locked_balance(&f.user), 20 * UNIT);
    assert_eq!(f.vault.total_balance(&f.user), 30 * UNIT);
    assert_eq!(f.vault.withdraw(&f.user, &(10 * UNIT)), 0);
    assert_eq!(f.vault.locked_balance(&f.user), 20 * UNIT);
    assert_eq!(
        f.vault.try_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::InsufficientBalance.into()))
    );
}

#[test]
fn deposit_locked_rejects_a_non_future_unlock_time() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert_eq!(
        f.vault.try_deposit_locked(&f.user, &UNIT, &T0),
        Err(Ok(VaultError::InvalidMaturity.into()))
    );
    assert_eq!(
        f.vault.try_deposit_locked(&f.user, &UNIT, &(T0 - 1)),
        Err(Ok(VaultError::InvalidMaturity.into()))
    );
    assert_eq!(f.vault.total_balance(&f.user), 0);
}

#[test]
fn deposit_locked_applies_amount_minimum_and_coverage_checks() {
    let f = setup();
    let unlock_at = T0 + DAY;
    // No coverage yet: a valid amount is refused by the coverage gate.
    assert_eq!(
        f.vault.try_deposit_locked(&f.user, &UNIT, &unlock_at),
        Err(Ok(VaultError::NotCovered.into()))
    );
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert_eq!(
        f.vault.try_deposit_locked(&f.user, &0, &unlock_at),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    f.vault.set_min_deposit(&(10 * UNIT));
    assert_eq!(
        f.vault.try_deposit_locked(&f.user, &(5 * UNIT), &unlock_at),
        Err(Ok(VaultError::BelowMinimumDeposit.into()))
    );
    let total = f.vault.deposit_locked(&f.user, &(10 * UNIT), &unlock_at);
    assert_eq!(total, 10 * UNIT);
}

#[test]
fn migration_moves_liquid_and_locked_reserves() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(50 * UNIT));
    f.vault.deposit_locked(&f.user, &(30 * UNIT), &(T0 + DAY));
    let new_vault = fresh_vault(&f, 10_000);
    let holders = Vec::from_array(&f.env, [f.user.clone()]);

    f.vault.migrate(&new_vault.address, &holders);

    assert_eq!(f.vault.total_balance(&f.user), 0);
    assert_eq!(new_vault.liquid_balance(&f.user), 50 * UNIT);
    assert_eq!(new_vault.locked_balance(&f.user), 30 * UNIT);
    assert_eq!(new_vault.total_balance(&f.user), 80 * UNIT);
    assert_eq!(f.token.balance(&new_vault.address), 80 * UNIT);
    f.env.ledger().set_timestamp(T0 + DAY);
    assert_eq!(new_vault.withdraw(&f.user, &(80 * UNIT)), 0);
    assert_eq!(f.token.balance(&f.user), 1_000 * UNIT);
}
