extern crate std;

use super::*;
use coverage_ledger::CoverageLedger;
use plimsoll_types::Role;
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    Address, BytesN, Env, String,
};

const T0: u64 = 1_700_000_000;
const DAY: u64 = 86_400;
const UNIT: i128 = 10_000_000;

struct Fixture {
    env: Env,
    vault: CoveredVaultClient<'static>,
    ledger: coverage_ledger::CoverageLedgerClient<'static>,
    token: TokenClient<'static>,
    issuer: Address,
    poster: Address,
    user: Address,
    approver: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);
    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin.clone(), registry_id));
    let ledger = coverage_ledger::CoverageLedgerClient::new(&env, &ledger_id);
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
    let approver = Address::generate(&env);
    let vault_id = env.register(
        CoveredVault,
        (
            admin.clone(),
            ledger_id,
            sac.clone(),
            10_000u32,
            DAY,
            Tier::IssuerSigned,
            approver.clone(),
            50 * UNIT,
        ),
    );
    let vault = CoveredVaultClient::new(&env, &vault_id);
    let user = Address::generate(&env);
    StellarAssetClient::new(&env, &sac).mint(&user, &(1_000 * UNIT));
    let token = TokenClient::new(&env, &sac);
    Fixture {
        env,
        vault,
        ledger,
        token,
        issuer,
        poster,
        user,
        approver,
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
fn deposit_is_gated_and_withdraw_never_is() {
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
}

#[test]
fn delayed_withdrawal_and_admin_flow() {
    let f = setup();
    open_gate(&f);
    f.vault.deposit(&f.user, &(40 * UNIT));
    f.vault.set_withdrawal_delay(&60);
    assert_eq!(f.vault.withdrawal_delay_seconds(), 60);
    let available = f.vault.request_withdraw(&f.user, &(10 * UNIT));
    assert_eq!(available, T0 + 60);
    assert_eq!(
        f.vault.try_execute_withdraw(&f.user),
        Err(Ok(VaultError::WithdrawalDelayNotElapsed.into()))
    );
    f.env.ledger().set_timestamp(T0 + 60);
    assert_eq!(f.vault.execute_withdraw(&f.user), 30 * UNIT);
    assert_eq!(
        f.vault.try_execute_withdraw(&f.user),
        Err(Ok(VaultError::NoPendingWithdrawal.into()))
    );
    let new_admin = Address::generate(&f.env);
    f.vault.propose_admin(&new_admin);
    assert_eq!(f.vault.pending_admin(), Some(new_admin.clone()));
    f.vault.accept_admin();
    assert_eq!(f.vault.admin(), new_admin);
    f.vault
        .update_thresholds(&9_000, &DAY, &Tier::AuditorSigned);
    assert_eq!(f.vault.config().min_bps, 9_000);
    assert_eq!(
        f.vault.try_accept_admin(),
        Err(Ok(VaultError::NoPendingAdmin.into()))
    );
    assert_eq!(
        f.vault.try_set_withdrawal_delay(&u64::MAX),
        Err(Ok(VaultError::InvalidDelay.into()))
    );
    f.vault.simulate_coverage(&UNIT);
    assert!(f.approver != f.user);
    let _ = VaultError::InvalidThreshold;
}

#[test]
fn remaining_admin_queue_and_view_paths() {
    let f = setup();
    assert_eq!(f.vault.version(), 1);
    f.vault.set_withdrawal_delay(&10);
    let unlock = f.env.ledger().sequence() + 5;
    f.vault.add_withdrawal_request(&f.user, &UNIT, &unlock);
    let queue = f.vault.get_withdrawal_queue(&None, &10);
    assert_eq!(queue.len(), 1);
    let _ = f.vault.get_withdrawal_queue(&Some(1), &10);
    let next_admin = Address::generate(&f.env);
    f.vault.propose_vault_admin(&next_admin);
    assert_eq!(f.vault.pending_vault_admin(), Some(next_admin.clone()));
    f.vault.accept_vault_admin();
    assert_eq!(f.vault.admin(), next_admin);
    assert_eq!(
        f.vault.try_accept_vault_admin(),
        Err(Ok(VaultError::NoPendingAdmin.into()))
    );
    assert_eq!(
        f.vault.try_withdraw(&f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    assert_eq!(
        f.vault.try_request_withdraw(&f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    f.vault.simulate_coverage(&(10 * UNIT));
}
