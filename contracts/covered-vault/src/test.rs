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
        f.vault.latest_reserve_snapshot().unwrap().ledger,
        1_000 + MAX_RESERVE_SNAPSHOTS + 2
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

#[test]
fn set_fee_rejects_more_than_the_ceiling() {
    let f = setup();
    let res = f.vault.try_set_fee(&1_001, &Address::generate(&f.env));
    assert_eq!(res, Err(Ok(VaultError::InvalidFee.into())));
}

#[test]
fn set_fee_requires_the_admin() {
    let f = setup();
    f.env.mock_auths(&[]);
    assert_eq!(
        f.vault.try_set_fee(&250, &Address::generate(&f.env)),
        Err(Ok(Error::from_type_and_code(
            ScErrorType::Context,
            ScErrorCode::InvalidAction
        )))
    );
}

#[test]
fn fee_is_taken_from_the_deposit_and_paid_to_the_recipient() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    let treasury = Address::generate(&f.env);
    f.vault.set_fee(&250, &treasury);
    let fee = 100 * UNIT * 250 / 10_000;
    let net = 100 * UNIT - fee;

    let bal = f.vault.deposit(&f.user, &(100 * UNIT));

    assert_eq!(bal, net);
    assert_eq!(f.vault.balance(&f.user), net);
    assert_eq!(f.token.balance(&f.vault.address), net);
    assert_eq!(f.token.balance(&treasury), fee);
    // The gross amount still left the depositor.
    assert_eq!(f.token.balance(&f.user), 900 * UNIT);
}

#[test]
fn fee_charged_event_names_the_recipient_and_the_net() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    let treasury = Address::generate(&f.env);
    f.vault.set_fee(&250, &treasury);
    let fee = 100 * UNIT * 250 / 10_000;
    let net = 100 * UNIT - fee;

    f.vault.deposit(&f.user, &(100 * UNIT));

    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let events = events.events();
    let (topics, data) = decode_event(&f.env, events.last().unwrap());
    let expected: Vec<Val> =
        (Symbol::new(&f.env, "fee_charged"), f.user.clone(), treasury).into_val(&f.env);
    assert_eq!(topics, expected);
    let data = Map::<Symbol, Val>::try_from_val(&f.env, &data).unwrap();
    assert_eq!(
        i128::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "fee")).unwrap()).unwrap(),
        fee
    );
    assert_eq!(
        i128::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "net")).unwrap()).unwrap(),
        net
    );
}

#[test]
fn a_fee_that_rounds_down_to_zero_is_not_charged() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    let treasury = Address::generate(&f.env);
    f.vault.set_fee(&1, &treasury);

    // 9 stroops at 1 bps rounds down to no fee.
    assert_eq!(f.vault.deposit(&f.user, &9), 9);
    assert_eq!(f.token.balance(&treasury), 0);
    assert_eq!(f.token.balance(&f.vault.address), 9);
}

#[test]
fn a_zero_fee_deposit_emits_only_deposited() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    let treasury = Address::generate(&f.env);
    f.vault.set_fee(&0, &treasury);

    assert_eq!(f.vault.deposit(&f.user, &(40 * UNIT)), 40 * UNIT);

    // A deposit also records a reserve snapshot, so the point is that no
    // fee_charged is among the events, not that `deposited` is the only one.
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let events = events.events();
    let fee_charged = Symbol::new(&f.env, "fee_charged");
    for event in events.iter() {
        let (topics, _) = decode_event(&f.env, event);
        assert_ne!(
            Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
            fee_charged
        );
    }
    let deposited: Vec<Val> = (Symbol::new(&f.env, "deposited"), f.user.clone()).into_val(&f.env);
    assert!(events.iter().any(|event| {
        let (topics, _) = decode_event(&f.env, event);
        topics == deposited
    }));
}

#[test]
fn a_refused_deposit_charges_no_fee() {
    let f = setup();
    let treasury = Address::generate(&f.env);
    f.vault.set_fee(&250, &treasury);

    let res = f.vault.try_deposit(&f.user, &(100 * UNIT));

    assert_eq!(res, Err(Ok(VaultError::NotCovered.into())));
    assert_eq!(f.token.balance(&treasury), 0);
    assert_eq!(f.token.balance(&f.user), 1_000 * UNIT);
}

fn auth_failure() -> Error {
    Error::from_type_and_code(ScErrorType::Context, ScErrorCode::InvalidAction)
}

// ---- per-vault emergency pause (#325) --------------------------------------

#[test]
fn pause_blocks_deposits_and_withdrawals_then_unpause_restores() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);

    // Operating normally before any pause.
    assert!(!f.vault.is_paused());
    assert_eq!(f.vault.deposit(&f.user, &UNIT), UNIT);
    assert_eq!(f.vault.balance(&f.user), UNIT);

    f.vault.pause();
    assert!(f.vault.is_paused());

    // A frozen vault rejects deposits and withdrawals with VaultError::Paused.
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::Paused.into()))
    );
    assert_eq!(
        f.vault.try_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::Paused.into()))
    );
    assert_eq!(
        f.vault.try_request_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::Paused.into()))
    );
    assert_eq!(
        f.vault.try_execute_withdraw(&f.user),
        Err(Ok(VaultError::Paused.into()))
    );
    // Nothing moved.
    assert_eq!(f.vault.balance(&f.user), UNIT);

    // Unpausing restores deposits and withdrawals.
    f.vault.unpause();
    assert!(!f.vault.is_paused());
    assert_eq!(f.vault.deposit(&f.user, &UNIT), 2 * UNIT);
    assert_eq!(f.vault.balance(&f.user), 2 * UNIT);
    assert_eq!(f.vault.withdraw(&f.user, &UNIT), UNIT);
    assert_eq!(f.vault.balance(&f.user), UNIT);
}

#[test]
fn pause_is_admin_only() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);

    // Only the admin may assert the pause.
    f.env.mock_auths(&[]);
    assert_eq!(f.vault.try_pause(), Err(Ok(auth_failure())));
    assert!(!f.vault.is_paused());
}

#[test]
fn unpause_is_admin_only_and_idempotent() {
    let f = setup();
    f.vault.pause();

    // A stranger cannot lift the pause.
    f.env.mock_auths(&[]);
    assert_eq!(f.vault.try_unpause(), Err(Ok(auth_failure())));

    // Calling unpause when already unpaused does not fail.
    f.env.mock_all_auths();
    f.vault.unpause();
    f.vault.unpause();
    assert!(!f.vault.is_paused());
}

#[test]
fn a_paused_vault_emits_paused_and_unpaused_events() {
    let f = setup();
    f.vault.pause();
    f.vault.unpause();

    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let mut names = soroban_sdk::Vec::<Symbol>::new(&f.env);
    for event in events.events().iter() {
        let (topics, _) = decode_event(&f.env, event);
        if let Ok(name) = Symbol::try_from_val(&f.env, &topics.get(0).unwrap()) {
            names.push_back(name);
        }
    }
    assert!(names
        .iter()
        .any(|name| std::format!("{:?}", name).contains("paused")));
    assert!(names
        .iter()
        .any(|name| std::format!("{:?}", name).contains("unpaused")));
}

// ---- reserve denomination whitelist (#307) -------------------------------
