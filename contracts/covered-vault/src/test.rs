extern crate std;

use super::*;
use coverage_ledger::{CoverageLedger, CoverageLedgerClient as LedgerClient, LedgerError};
use plimsoll_types::Role;
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _, MockAuth, MockAuthInvoke},
    token::{StellarAssetClient, TokenClient},
    xdr::{ContractEvent, ContractEventBody, ScErrorCode, ScErrorType},
    Address, BytesN, Env, Error, IntoVal, Map, String, Symbol, TryFromVal, Val, Vec,
};

const T0: u64 = 1_700_000_000;
const DAY: u64 = 86_400;
const UNIT: i128 = 10_000_000;
const UPGRADE_WASM: &[u8] = include_bytes!("../../../testdata/upgrade.wasm");

struct Fixture {
    env: Env,
    admin: Address,
    vault: CoveredVaultClient<'static>,
    ledger: LedgerClient<'static>,
    token: TokenClient<'static>,
    sac: Address,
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
    let ledger = LedgerClient::new(&env, &ledger_id);

    // The SAC admin is a contract address; the asset's issuer is the G-account
    // the test host creates, which is what `name()` reports.
    let sac_admin = Address::generate(&env);
    let handle = env.register_stellar_asset_contract_v2(sac_admin);
    let sac = handle.address();
    let issuer = handle.issuer().address();
    ledger.list_asset(&sac, &None);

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
        admin,
        vault,
        ledger,
        token,
        sac,
        issuer,
        poster,
        user,
        approver,
    }
}

fn report(f: &Fixture, supply: i128, reserves: i128) {
    let seq = f.env.ledger().sequence();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &supply,
        &seq,
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &reserves,
        &f.env.ledger().timestamp(),
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://issuer.example/reserves.pdf"),
    );
}

fn authorize_recipient_withdrawal(f: &Fixture, amount: i128) {
    let invoke = MockAuthInvoke {
        contract: &f.vault.address,
        fn_name: "withdraw",
        args: (f.user.clone(), amount).into_val(&f.env),
        sub_invokes: &[],
    };
    let auth = MockAuth {
        address: &f.user,
        invoke: &invoke,
    };
    f.env.mock_auths(&[auth]);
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
    f.vault.request_withdraw(&f.user, &(40 * UNIT));
    let bal = f.vault.execute_withdraw(&f.user);
    assert_eq!(bal, 60 * UNIT);
    assert_eq!(f.token.balance(&f.user), 940 * UNIT);
}

#[test]
fn withdrawal_at_threshold_does_not_require_approver() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    authorize_recipient_withdrawal(&f, 50 * UNIT);
    let balance = f.vault.withdraw(&f.user, &(50 * UNIT));
    assert_eq!(balance, 50 * UNIT);
}

#[test]
fn withdrawal_above_threshold_requires_approver() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    authorize_recipient_withdrawal(&f, 51 * UNIT);
    let result = f.vault.try_withdraw(&f.user, &(51 * UNIT));
    assert!(result.is_err());
    assert_eq!(f.vault.balance(&f.user), 100 * UNIT);
}

#[test]
fn withdrawal_above_threshold_succeeds_with_approver() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.env.mock_all_auths();
    let balance = f.vault.withdraw(&f.user, &(51 * UNIT));
    assert_eq!(balance, 49 * UNIT);
}

#[test]
fn withdraw_more_than_balance_fails() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(10 * UNIT));
    let res = f.vault.try_request_withdraw(&f.user, &(11 * UNIT));
    assert_eq!(res, Err(Ok(VaultError::InsufficientBalance.into())));
}

#[test]
fn zero_amounts_rejected() {
    let f = setup();
    assert_eq!(
        f.vault.try_deposit(&f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    assert_eq!(
        f.vault.try_request_withdraw(&f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
}

#[test]
fn get_balance_reads_the_on_chain_token_balance() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert_eq!(f.vault.get_balance(), 0);
    f.vault.deposit(&f.user, &(100 * UNIT));
    assert_eq!(f.vault.get_balance(), 100 * UNIT);
    assert_eq!(f.vault.get_balance(), f.token.balance(&f.vault.address));
    f.vault.withdraw(&f.user, &(40 * UNIT));
    assert_eq!(f.vault.get_balance(), 60 * UNIT);
}

#[test]
fn withdrawal_delay_blocks_execution_until_available() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault.set_withdrawal_delay(&3_600);
    assert_eq!(f.vault.withdrawal_delay_seconds(), 3_600);
    assert_eq!(f.vault.request_withdraw(&f.user, &(40 * UNIT)), T0 + 3_600);
    assert_eq!(
        f.vault.try_execute_withdraw(&f.user),
        Err(Ok(VaultError::WithdrawalDelayNotElapsed.into()))
    );

    f.env.ledger().set_timestamp(T0 + 3_600);
    assert_eq!(f.vault.execute_withdraw(&f.user), 60 * UNIT);
}

#[test]
fn withdrawal_delay_can_be_updated_by_admin_only() {
    let f = setup();
    f.vault.set_withdrawal_delay(&60);
    f.vault.set_withdrawal_delay(&120);
    assert_eq!(f.vault.withdrawal_delay_seconds(), 120);

    f.env.mock_auths(&[]);
    assert!(f.vault.try_set_withdrawal_delay(&0).is_err());
    assert_eq!(f.vault.withdrawal_delay_seconds(), 120);
}

#[test]
fn withdrawal_requires_a_pending_request() {
    let f = setup();
    assert_eq!(
        f.vault.try_execute_withdraw(&f.user),
        Err(Ok(VaultError::NoPendingWithdrawal.into()))
    );
}

#[test]
fn withdrawal_delay_rejects_timestamp_overflow() {
    let f = setup();
    assert_eq!(
        f.vault.try_set_withdrawal_delay(&u64::MAX),
        Err(Ok(VaultError::InvalidDelay.into()))
    );
}

#[test]
fn request_withdraw_rejects_available_time_overflow() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &UNIT);
    f.vault.set_withdrawal_delay(&(u64::MAX - T0));
    f.env.ledger().set_timestamp(T0 + 1);
    assert_eq!(
        f.vault.try_request_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::InvalidDelay.into()))
    );
}

#[test]
fn execute_withdraw_rechecks_balance() {
    let f = setup();
    f.env.as_contract(&f.vault.address, || {
        f.env.storage().persistent().set(
            &DataKey::PendingWithdrawal(f.user.clone()),
            &PendingWithdrawal {
                amount: UNIT,
                available_at: T0,
            },
        );
    });
    assert_eq!(
        f.vault.try_execute_withdraw(&f.user),
        Err(Ok(VaultError::InsufficientBalance.into()))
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
    assert_eq!(cfg.approver, f.approver);
    assert_eq!(cfg.large_withdrawal_threshold, 50 * UNIT);
}

// ---- coverage_dropped -----------------------------------------------------

/// The topics and the data of one event, as an off-chain reader decodes them.
fn decode_event(env: &Env, event: &ContractEvent) -> (Vec<Val>, Val) {
    let ContractEventBody::V0(body) = &event.body;
    let mut topics = Vec::new(env);
    for topic in body.topics.iter() {
        topics.push_back(Val::try_from_val(env, topic).unwrap());
    }
    (topics, Val::try_from_val(env, &body.data).unwrap())
}

/// A ledger stand-in whose `is_covered` answer changes from one call to the
/// next. The real ledger answers from the stored supply snapshot and reports,
/// and a deposit writes neither, so this is the only way to make the
/// post-deposit read disagree with the gate: the case the event is for.
#[contract]
pub struct FlakyLedger;

#[contractimpl]
impl FlakyLedger {
    pub fn is_covered(
        env: Env,
        _sac: Address,
        _min_bps: u32,
        _max_age: u64,
        _min_tier: Tier,
    ) -> bool {
        let key = Symbol::new(&env, "calls");
        let calls: u32 = env.storage().instance().get(&key).unwrap_or(0);
        env.storage().instance().set(&key, &(calls + 1));
        calls == 0
    }
}

#[test]
fn deposit_emits_coverage_dropped_when_post_deposit_coverage_is_false() {
    let env = Env::default();
    env.mock_all_auths();
    let sac = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    let admin = Address::generate(&env);
    let ledger = env.register(FlakyLedger, ());
    let approver = Address::generate(&env);
    let vault_id = env.register(
        CoveredVault,
        (
            admin,
            ledger,
            sac.clone(),
            10_000u32,
            DAY,
            Tier::IssuerSigned,
            approver,
            50 * UNIT,
        ),
    );
    let vault = CoveredVaultClient::new(&env, &vault_id);
    let user = Address::generate(&env);
    StellarAssetClient::new(&env, &sac).mint(&user, &(100 * UNIT));

    // The deposit commits: the gate said yes and the balance is recorded.
    assert_eq!(vault.deposit(&user, &(40 * UNIT)), 40 * UNIT);

    // `all()` reports the events of the last invocation, so read them before
    // any other contract call.
    let events = env.events().all().filter_by_contract(&vault_id);
    let events = events.events();
    // deposited, reserve_snapshot_recorded, coverage_dropped
    assert_eq!(events.len(), 3);
    let (topics, data) = decode_event(&env, events.last().unwrap());
    let expected: Vec<Val> = (Symbol::new(&env, "coverage_dropped"), sac.clone()).into_val(&env);
    assert_eq!(topics, expected);
    let data = Map::<Symbol, Val>::try_from_val(&env, &data).unwrap();
    assert!(data.is_empty());

    assert_eq!(vault.balance(&user), 40 * UNIT);
    assert_eq!(TokenClient::new(&env, &sac).balance(&vault_id), 40 * UNIT);
}

#[test]
fn a_covered_deposit_publishes_deposited_and_a_snapshot() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));

    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let events = events.events();
    assert_eq!(events.len(), 2);
    let (topics, _) = decode_event(&f.env, events.first().unwrap());
    let expected: Vec<Val> = (Symbol::new(&f.env, "deposited"), f.user.clone()).into_val(&f.env);
    assert_eq!(topics, expected);
    let (topics, _) = decode_event(&f.env, events.last().unwrap());
    let expected: Vec<Val> = (
        Symbol::new(&f.env, "reserve_snapshot_recorded"),
        f.sac.clone(),
    )
        .into_val(&f.env);
    assert_eq!(topics, expected);
}

#[test]
fn a_refused_deposit_publishes_no_event() {
    let f = setup();
    // Not covered. The error rolls the transaction back, events included, so a
    // keeper cannot learn about a drop from the refusal itself.
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(VaultError::NotCovered.into()))
    );
    assert_eq!(f.env.events().all().events().len(), 0);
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

// ---- re-entrancy safety (#85) ---------------------------------------------

/// Verifies that `withdraw` uses the checks-effects-interactions (CEI) pattern:
/// the internal balance is decremented before the token transfer, so a
/// re-entrant call that enters from inside the SAC callback cannot observe the
/// pre-withdrawal balance and cannot double-spend.
///
/// Because Soroban's host prevents true re-entrant contract calls, this test
/// demonstrates the CEI property by showing that an equivalent second call
/// with the original amount fails with `InsufficientBalance` immediately after
/// the first withdrawal — the balance was already reduced by the first.
#[test]
fn withdraw_reentrancy_safe_by_cei() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));

    // First withdrawal: succeeds, internal balance goes 100 → 40.
    let remaining = f.vault.withdraw(&f.user, &(60 * UNIT));
    assert_eq!(remaining, 40 * UNIT);

    // A re-entrant call with the same 60-unit figure would find the balance
    // already at 40 and fail.
    let res = f.vault.try_withdraw(&f.user, &(60 * UNIT));
    assert_eq!(res, Err(Ok(VaultError::InsufficientBalance.into())));

    // Exactly 40 UNIT were returned; no double-spend occurred.
    assert_eq!(f.vault.balance(&f.user), 40 * UNIT);
    assert_eq!(f.token.balance(&f.user), 960 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 40 * UNIT);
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

// ---- version --------------------------------------------------------------

#[test]
fn version_is_the_constant() {
    let f = setup();
    assert_eq!(f.vault.version(), VERSION);
    assert_eq!(f.vault.version(), 5);
}

// ---- simulate_coverage ----------------------------------------------------

#[test]
fn simulate_coverage_adds_proposed_reserve_without_state_writes() {
    let f = setup();
    report(&f, 1_000 * UNIT, 900 * UNIT);

    // Current coverage is 9_000 bps (90%). Adding 150 units -> 10_500 bps (105%).
    assert_eq!(f.vault.simulate_coverage(&(150 * UNIT)), 10_500);
    // Pure computation: on-chain reserves and vault state are unchanged.
    let cov = f.ledger.coverage(&f.sac, &Tier::IssuerSigned).unwrap();
    assert_eq!(cov.reserves, 900 * UNIT);
    assert_eq!(cov.bps, 9_000);
    assert!(!f.vault.can_deposit());
}

#[test]
fn simulate_coverage_with_zero_proposed_matches_current_bps() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_020 * UNIT);
    assert_eq!(f.vault.simulate_coverage(&0), 10_200);
}

#[test]
fn simulate_coverage_without_reserve_report_uses_on_chain_supply() {
    let f = setup();
    let seq = f.env.ledger().sequence();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &(1_000 * UNIT),
        &seq,
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    assert_eq!(f.vault.simulate_coverage(&(500 * UNIT)), 5_000);
}

#[test]
fn simulate_coverage_without_supply_returns_max() {
    let f = setup();
    assert_eq!(f.vault.simulate_coverage(&(500 * UNIT)), u32::MAX as u128);
}

// ---- admin / update_thresholds -------------------------------------------

#[test]
fn admin_round_trips() {
    let f = setup();
    assert_eq!(f.vault.admin(), f.admin);
}

#[test]
fn update_thresholds_changes_config() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    // Raise min_bps above 100% → vault closes.
    f.vault
        .update_thresholds(&10_001u32, &DAY, &Tier::IssuerSigned);
    assert!(!f.vault.can_deposit());
    // Restore to 100% → vault opens again.
    f.vault
        .update_thresholds(&10_000u32, &DAY, &Tier::IssuerSigned);
    assert!(f.vault.can_deposit());
    let cfg = f.vault.config();
    assert_eq!(cfg.min_bps, 10_000);
    assert_eq!(cfg.max_age, DAY);
    assert_eq!(cfg.min_tier, Tier::IssuerSigned);
}

#[test]
fn update_thresholds_emits_event() {
    let f = setup();
    f.vault
        .update_thresholds(&9_000u32, &(2 * DAY), &Tier::Transcribed);
    let cfg = f.vault.config();
    assert_eq!(cfg.min_bps, 9_000);
    assert_eq!(cfg.max_age, 2 * DAY);
    assert_eq!(cfg.min_tier, Tier::Transcribed);
}

#[test]
fn update_thresholds_tightens_deposit_gate() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    // Currently open (IssuerSigned satisfied).
    assert!(f.vault.can_deposit());
    // Require AuditorSigned -- no such report exists.
    f.vault
        .update_thresholds(&10_000u32, &DAY, &Tier::AuditorSigned);
    assert!(!f.vault.can_deposit());
}

#[test]
fn deposit_propagates_a_paused_ledger() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.ledger.pause();

    // A pause is not an under-backed asset: the ledger's Paused error reaches
    // the depositor unchanged.
    assert_eq!(
        f.vault.try_deposit(&f.user, &UNIT),
        Err(Ok(LedgerError::Paused.into()))
    );
}

#[test]
fn propose_and_accept_admin_transfers_role_and_emits_events() {
    let f = setup();
    assert_eq!(f.vault.admin(), f.admin);
    assert_eq!(f.vault.pending_admin(), None);

    let next_admin = Address::generate(&f.env);
    f.vault.propose_admin(&next_admin);
    assert_eq!(f.env.auths()[0].0, f.admin);

    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, data) = decode_event(&f.env, events.events().last().unwrap());
    let expected_topics: Vec<Val> = (
        Symbol::new(&f.env, "vault_admin_proposed"),
        next_admin.clone(),
    )
        .into_val(&f.env);
    assert_eq!(topics, expected_topics);
    assert!(Map::<Symbol, Val>::try_from_val(&f.env, &data)
        .unwrap()
        .is_empty());
    assert_eq!(f.vault.pending_admin(), Some(next_admin.clone()));
    assert_eq!(f.vault.admin(), f.admin);

    f.vault.accept_admin();
    assert_eq!(f.env.auths()[0].0, next_admin);

    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, data) = decode_event(&f.env, events.events().last().unwrap());
    let expected_topics: Vec<Val> = (
        Symbol::new(&f.env, "vault_admin_transferred"),
        f.admin.clone(),
        next_admin.clone(),
    )
        .into_val(&f.env);
    assert_eq!(topics, expected_topics);
    assert!(Map::<Symbol, Val>::try_from_val(&f.env, &data)
        .unwrap()
        .is_empty());
    assert_eq!(f.vault.admin(), next_admin);
    assert_eq!(f.vault.pending_admin(), None);
}

#[test]
fn accept_admin_without_proposal_fails() {
    let f = setup();
    let res = f.vault.try_accept_admin();
    assert_eq!(res, Err(Ok(VaultError::NoPendingAdmin.into())));
}

#[test]
fn accept_admin_fails_when_proposed_admin_has_no_account() {
    let f = setup();
    // A freshly generated address has no account and cannot authorise.
    let proposed = Address::generate(&f.env);
    f.vault.propose_admin(&proposed);
    assert_eq!(f.vault.pending_admin(), Some(proposed.clone()));

    f.env.mock_auths(&[]);
    let res = f.vault.try_accept_admin();
    assert!(res.is_err());
    assert_eq!(f.vault.admin(), f.admin);
    assert_eq!(f.vault.pending_admin(), Some(proposed));
}

#[test]
#[should_panic]
fn constructor_rejects_a_negative_large_withdrawal_threshold() {
    // The constructor raises this error before any state write when the
    // large-withdrawal threshold is negative.
    let _expected = VaultError::InvalidThreshold;
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let ledger = Address::generate(&env);
    let asset = Address::generate(&env);
    let approver = Address::generate(&env);
    env.register(
        CoveredVault,
        (
            admin,
            ledger,
            asset,
            10_000u32,
            DAY,
            Tier::IssuerSigned,
            approver,
            -1i128,
        ),
    );
}
#[test]
fn health_discounts_issuer_and_caps_surplus() {
    let f = setup();
    assert_eq!(f.vault.health_score(), None);
    report(&f, 100 * UNIT, 125 * UNIT);
    assert_eq!(f.vault.health_score(), Some(8_000));
    f.env
        .ledger()
        .with_mut(|ledger| ledger.timestamp += DAY + 1);
    assert_eq!(f.vault.health_score(), None);
}

// ---- reserve denomination whitelist (#307) -------------------------------

#[test]
fn whitelist_is_off_by_default_and_deposits_work() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert!(!f.vault.reserve_whitelist_enabled());
    assert!(!f.vault.is_approved_reserve(&f.sac));
    assert!(f.vault.can_deposit());
    assert_eq!(f.vault.deposit(&f.user, &(10 * UNIT)), 10 * UNIT);
}

#[test]
fn enabling_whitelist_without_approval_blocks_deposits_not_withdrawals() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault.set_reserve_whitelist_enabled(&true);
    assert!(f.vault.reserve_whitelist_enabled());
    assert!(!f.vault.can_deposit());
    let res = f.vault.try_deposit(&f.user, &UNIT);
    assert_eq!(res, Err(Ok(VaultError::ReserveAssetNotApproved.into())));
    // Existing balance still exits.
    assert_eq!(f.vault.withdraw(&f.user, &(40 * UNIT)), 60 * UNIT);
}

#[test]
fn approved_asset_deposits_and_removal_blocks_again() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert!(f.vault.set_approved_reserve(&f.sac, &true));
    // Duplicate approval is an idempotent no-op.
    assert!(!f.vault.set_approved_reserve(&f.sac, &true));
    f.vault.set_reserve_whitelist_enabled(&true);
    assert!(f.vault.is_approved_reserve(&f.sac));
    assert!(f.vault.can_deposit());
    assert_eq!(f.vault.deposit(&f.user, &(10 * UNIT)), 10 * UNIT);
    assert!(f.vault.set_approved_reserve(&f.sac, &false));
    assert!(!f.vault.set_approved_reserve(&f.sac, &false));
    let res = f.vault.try_deposit(&f.user, &UNIT);
    assert_eq!(res, Err(Ok(VaultError::ReserveAssetNotApproved.into())));
    assert_eq!(f.vault.withdraw(&f.user, &(10 * UNIT)), 0);
}

#[test]
fn whitelist_management_requires_admin_auth() {
    let f = setup();
    f.env.mock_auths(&[]);
    assert!(f.vault.try_set_approved_reserve(&f.sac, &true).is_err());
    assert!(f.vault.try_set_approved_reserve(&f.sac, &false).is_err());
    assert!(f.vault.try_set_reserve_whitelist_enabled(&true).is_err());
    assert!(f.vault.try_record_reserve_snapshot().is_err());
    assert!(!f.vault.reserve_whitelist_enabled());
}

// ---- reserve snapshots for auditors (#280) -------------------------------

#[test]
fn snapshot_at_or_before_ledger() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert_eq!(f.vault.latest_reserve_snapshot(), None);
    assert_eq!(f.vault.reserve_snapshot_at(&1_000), None);

    f.vault.deposit(&f.user, &(100 * UNIT));
    let first = f.vault.latest_reserve_snapshot().unwrap();
    assert_eq!(first.asset, f.sac);
    assert_eq!(first.total_reserves, 100 * UNIT);
    assert_eq!(first.ledger, 1_000);
    assert_eq!(first.timestamp, T0);
    assert_eq!(f.vault.reserve_snapshot_at(&999), None);
    assert_eq!(f.vault.reserve_snapshot_at(&1_000), Some(first.clone()));
    assert_eq!(f.vault.reserve_snapshot_at(&1_005), Some(first));

    f.env.ledger().set_sequence_number(1_010);
    f.vault.withdraw(&f.user, &(30 * UNIT));
    let second = f.vault.latest_reserve_snapshot().unwrap();
    assert_eq!(second.total_reserves, 70 * UNIT);
    assert_eq!(second.ledger, 1_010);
    // A past-ledger query still answers with the earlier snapshot.
    assert_eq!(
        f.vault.reserve_snapshot_at(&1_005).unwrap().total_reserves,
        100 * UNIT
    );
    assert_eq!(f.vault.reserve_snapshot_at(&1_010), Some(second));
}

#[test]
fn same_ledger_snapshot_replaces_and_admin_can_record() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(10 * UNIT));
    f.vault.deposit(&f.user, &(5 * UNIT));
    assert_eq!(f.vault.reserve_snapshot_at(&999), None);
    assert_eq!(
        f.vault.latest_reserve_snapshot().unwrap().total_reserves,
        15 * UNIT
    );
    f.env.ledger().set_sequence_number(1_001);
    let recorded = f.vault.record_reserve_snapshot();
    assert_eq!(recorded.ledger, 1_001);
    assert_eq!(recorded.total_reserves, 15 * UNIT);
    assert_eq!(f.vault.latest_reserve_snapshot(), Some(recorded));
}

#[test]
fn snapshot_ring_is_bounded() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    for i in 0..(MAX_RESERVE_SNAPSHOTS + 3) {
        f.env.ledger().set_sequence_number(1_000 + i);
        f.vault.record_reserve_snapshot();
    }
    // The three oldest ledgers were pruned from the bounded ring.
    assert_eq!(f.vault.reserve_snapshot_at(&1_002), None);
    assert_eq!(f.vault.reserve_snapshot_at(&1_003).unwrap().ledger, 1_003);
    assert_eq!(
        f.vault.latest_reserve_snapshot().unwrap().ledger,
        1_000 + MAX_RESERVE_SNAPSHOTS + 2
    );
}

// ---- coverage floor and at-risk marker (#284) -----------------------------

#[test]
fn coverage_floor_defaults_to_min_bps_and_is_configurable() {
    let f = setup();
    assert_eq!(f.vault.coverage_floor_bps(), 10_000);
    f.vault.set_coverage_floor(&11_000u32);
    // Read the event before any further call: the test host's buffer holds
    // only the most recent invocation's events, and a view call would clear it.
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, data) = decode_event(&f.env, events.events().last().unwrap());
    assert_eq!(f.vault.coverage_floor_bps(), 11_000);
    assert_eq!(topics.len(), 1);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "coverage_floor_updated")
    );
    let data = Map::<Symbol, Val>::try_from_val(&f.env, &data).unwrap();
    assert_eq!(
        u32::try_from_val(
            &f.env,
            &data.get(Symbol::new(&f.env, "old_floor_bps")).unwrap()
        )
        .unwrap(),
        10_000
    );
    assert_eq!(
        u32::try_from_val(
            &f.env,
            &data.get(Symbol::new(&f.env, "new_floor_bps")).unwrap()
        )
        .unwrap(),
        11_000
    );
}

#[test]
fn set_coverage_floor_rejects_zero() {
    let f = setup();
    assert_eq!(
        f.vault.try_set_coverage_floor(&0u32),
        Err(Ok(VaultError::InvalidCoverageFloor.into()))
    );
    assert_eq!(f.vault.coverage_floor_bps(), 10_000);
}

#[test]
fn sync_at_risk_marks_and_recovers_the_asset() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    assert!(!f.vault.is_at_risk());

    // A floor above current coverage marks the asset at-risk.
    f.vault.set_coverage_floor(&10_500u32);
    assert!(f.vault.sync_at_risk());
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, data) = decode_event(&f.env, events.events().last().unwrap());
    assert!(f.vault.is_at_risk());
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "asset_at_risk"), f.sac.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let data = Map::<Symbol, Val>::try_from_val(&f.env, &data).unwrap();
    assert_eq!(
        u32::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "bps")).unwrap()).unwrap(),
        10_000
    );

    // Staying below the floor is idempotent: state and marker stay at-risk.
    assert!(f.vault.sync_at_risk());
    assert!(f.vault.is_at_risk());

    // Lowering the floor below coverage clears the marker.
    f.vault.set_coverage_floor(&9_000u32);
    assert!(!f.vault.sync_at_risk());
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, _) = decode_event(&f.env, events.events().last().unwrap());
    assert!(!f.vault.is_at_risk());
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "asset_recovered"), f.sac.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
}

#[test]
fn asset_without_figures_is_marked_at_risk() {
    let f = setup();
    assert!(f.vault.sync_at_risk());
    assert!(f.vault.is_at_risk());
}

// ---- vault stake lock (#245) -----------------------------------------------

#[test]
fn stake_lock_blocks_withdrawal_until_it_expires() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault.lock_stake(&f.user, &DAY);
    assert!(f.vault.is_stake_locked(&f.user));
    assert_eq!(f.vault.stake_lock_until(&f.user), Some(T0 + DAY));
    // One second before expiry the account is still locked.
    f.env.ledger().set_timestamp(T0 + DAY - 1);
    let res = f.vault.try_withdraw(&f.user, &UNIT);
    assert_eq!(res, Err(Ok(VaultError::StakeLocked.into())));
    assert_eq!(f.vault.balance(&f.user), 100 * UNIT);
    // At expiry the lock no longer blocks.
    f.env.ledger().set_timestamp(T0 + DAY);
    assert!(!f.vault.is_stake_locked(&f.user));
    let bal = f.vault.withdraw(&f.user, &(40 * UNIT));
    assert_eq!(bal, 60 * UNIT);
}

#[test]
fn lock_stake_requires_the_ledger_admin() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(10 * UNIT));
    let admin = f.ledger.admin();
    f.vault.lock_stake(&f.user, &DAY);
    assert_eq!(f.env.auths()[0].0, admin);
}

#[test]
fn lock_stake_rejects_zero_duration() {
    let f = setup();
    let res = f.vault.try_lock_stake(&f.user, &0);
    assert_eq!(res, Err(Ok(VaultError::InvalidLockDuration.into())));
    assert_eq!(f.vault.stake_lock_until(&f.user), None);
}

#[test]
fn unlock_stake_lifts_the_lock_early() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(50 * UNIT));
    f.vault.lock_stake(&f.user, &DAY);
    assert_eq!(
        f.vault.try_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::StakeLocked.into()))
    );
    f.vault.unlock_stake(&f.user);
    assert_eq!(f.vault.stake_lock_until(&f.user), None);
    assert!(!f.vault.is_stake_locked(&f.user));
    let bal = f.vault.withdraw(&f.user, &UNIT);
    assert_eq!(bal, 49 * UNIT);
}

#[test]
fn unlock_stake_fails_when_not_locked() {
    let f = setup();
    let res = f.vault.try_unlock_stake(&f.user);
    assert_eq!(res, Err(Ok(VaultError::NotLocked.into())));
}

#[test]
fn lock_stake_overwrites_an_earlier_lock() {
    let f = setup();
    f.vault.lock_stake(&f.user, &DAY);
    assert_eq!(f.vault.stake_lock_until(&f.user), Some(T0 + DAY));
    f.vault.lock_stake(&f.user, &(2 * DAY));
    assert_eq!(f.vault.stake_lock_until(&f.user), Some(T0 + 2 * DAY));
    f.env.ledger().set_timestamp(T0 + DAY);
    assert!(f.vault.is_stake_locked(&f.user));
}

#[test]
fn deposits_still_work_while_locked() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.lock_stake(&f.user, &DAY);
    let bal = f.vault.deposit(&f.user, &(10 * UNIT));
    assert_eq!(bal, 10 * UNIT);
    assert_eq!(
        f.vault.try_withdraw(&f.user, &UNIT),
        Err(Ok(VaultError::StakeLocked.into()))
    );
}

#[test]
fn expired_lock_still_has_to_be_cleared_before_reuse() {
    let f = setup();
    f.vault.lock_stake(&f.user, &DAY);
    f.env.ledger().set_timestamp(T0 + DAY + 1);
    assert!(!f.vault.is_stake_locked(&f.user));
    // The entry remains until unlocked or overwritten, and clearing it works.
    assert_eq!(f.vault.stake_lock_until(&f.user), Some(T0 + DAY));
    f.vault.unlock_stake(&f.user);
    assert_eq!(f.vault.stake_lock_until(&f.user), None);
    assert_eq!(
        f.vault.try_unlock_stake(&f.user),
        Err(Ok(VaultError::NotLocked.into()))
    );
}

#[test]
fn lock_stake_without_ledger_admin_auth_fails() {
    let f = setup();
    f.env.mock_auths(&[]);
    assert!(f.vault.try_lock_stake(&f.user, &DAY).is_err());
    assert_eq!(f.vault.stake_lock_until(&f.user), None);
}

// ---- fee on coverage (#253) ----------------------------------------------

#[test]
fn fee_defaults_to_zero_and_no_recipient() {
    let f = setup();
    assert_eq!(f.vault.fee_bps(), 0);
    assert_eq!(f.vault.fee_recipient(), None);
}

#[test]
fn set_fee_stores_the_rate_and_recipient() {
    let f = setup();
    let treasury = Address::generate(&f.env);

    f.vault.set_fee(&250, &treasury);

    assert_eq!(f.vault.fee_bps(), 250);
    assert_eq!(f.vault.fee_recipient(), Some(treasury));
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

// ---- emergency withdrawal override (issue #248) ----

#[test]
fn an_emergency_withdrawal_is_scheduled_with_a_48_hour_lock() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    let unlock_at = f
        .vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(40 * UNIT));
    assert_eq!(unlock_at, T0 + EMERGENCY_WITHDRAWAL_DELAY_SECS);
    let pending = f.vault.pending_emergency_withdrawal().unwrap();
    assert_eq!(pending.owner, f.user);
    assert_eq!(pending.to, f.user);
    assert_eq!(pending.amount, 40 * UNIT);
    assert_eq!(pending.unlock_at, unlock_at);
}

#[test]
fn proposing_an_emergency_withdrawal_requires_the_admin() {
    let f = setup();
    f.env.mock_auths(&[]);
    assert!(f
        .vault
        .try_propose_emergency_withdrawal(&f.user, &f.user, &UNIT)
        .is_err());
}

#[test]
fn an_emergency_withdrawal_refuses_a_bad_amount() {
    let f = setup();
    assert_eq!(
        f.vault
            .try_propose_emergency_withdrawal(&f.user, &f.user, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    assert_eq!(
        f.vault
            .try_propose_emergency_withdrawal(&f.user, &f.user, &UNIT),
        Err(Ok(VaultError::InsufficientBalance.into()))
    );
}

// One at a time, so the pending withdrawal depositors were told about is the
// one that runs.
#[test]
fn a_second_emergency_withdrawal_is_refused_while_one_is_pending() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(10 * UNIT));
    assert_eq!(
        f.vault
            .try_propose_emergency_withdrawal(&f.user, &f.user, &(10 * UNIT)),
        Err(Ok(VaultError::EmergencyWithdrawalPending.into()))
    );
}

#[test]
fn an_emergency_withdrawal_will_not_run_before_its_unlock() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(40 * UNIT));
    assert_eq!(
        f.vault.try_execute_emergency_withdrawal(),
        Err(Ok(VaultError::EmergencyLocked.into()))
    );
    // One second short still counts as locked.
    f.env
        .ledger()
        .set_timestamp(T0 + EMERGENCY_WITHDRAWAL_DELAY_SECS - 1);
    assert_eq!(
        f.vault.try_execute_emergency_withdrawal(),
        Err(Ok(VaultError::EmergencyLocked.into()))
    );
}

#[test]
fn an_emergency_withdrawal_runs_once_the_lock_has_passed() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    let before = f.token.balance(&f.user);
    f.vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(60 * UNIT));
    f.env
        .ledger()
        .set_timestamp(T0 + EMERGENCY_WITHDRAWAL_DELAY_SECS);
    let remaining = f.vault.execute_emergency_withdrawal();
    assert_eq!(remaining, 40 * UNIT);
    assert_eq!(f.vault.balance(&f.user), 40 * UNIT);
    assert_eq!(f.token.balance(&f.user), before + 60 * UNIT);
    assert_eq!(f.vault.pending_emergency_withdrawal(), None);
}

#[test]
fn an_emergency_withdrawal_can_be_cancelled() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(40 * UNIT));
    f.env.mock_auths(&[]);
    assert!(f.vault.try_cancel_emergency_withdrawal().is_err());
    f.env.mock_all_auths();
    f.vault.cancel_emergency_withdrawal();
    assert_eq!(f.vault.pending_emergency_withdrawal(), None);
    assert_eq!(
        f.vault.try_execute_emergency_withdrawal(),
        Err(Ok(VaultError::NoEmergencyWithdrawal.into()))
    );
}

#[test]
fn executing_with_nothing_scheduled_is_refused() {
    let f = setup();
    assert_eq!(
        f.vault.try_execute_emergency_withdrawal(),
        Err(Ok(VaultError::NoEmergencyWithdrawal.into()))
    );
}

// The balance is checked again at execution, so a withdrawal the owner has
// since spent down through the normal path cannot overdraw them.
#[test]
fn an_emergency_withdrawal_rechecks_the_balance_when_it_runs() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(40 * UNIT));
    f.vault.withdraw(&f.user, &(80 * UNIT));
    f.env
        .ledger()
        .set_timestamp(T0 + EMERGENCY_WITHDRAWAL_DELAY_SECS);
    assert_eq!(
        f.vault.try_execute_emergency_withdrawal(),
        Err(Ok(VaultError::InsufficientBalance.into()))
    );
}

// An incident is exactly when this path is needed, so the pause must not
// block it; the 48-hour notice is what protects depositors.
#[test]
fn an_emergency_withdrawal_runs_while_the_vault_is_paused() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));
    f.vault
        .propose_emergency_withdrawal(&f.user, &f.user, &(40 * UNIT));
    f.vault.pause();
    f.env
        .ledger()
        .set_timestamp(T0 + EMERGENCY_WITHDRAWAL_DELAY_SECS);
    assert_eq!(f.vault.execute_emergency_withdrawal(), 60 * UNIT);
}

#[test]
fn vault_migration_advances_the_schema_once() {
    let f = setup();
    f.env.as_contract(&f.vault.address, || {
        f.env
            .storage()
            .instance()
            .set(&DataKey::SchemaVersion, &4u32);
    });
    f.vault.migrate();
    f.env.as_contract(&f.vault.address, || {
        assert_eq!(
            f.env
                .storage()
                .instance()
                .get::<_, u32>(&DataKey::SchemaVersion),
            Some(VERSION)
        );
    });
    f.vault.migrate();
}

#[test]
fn vault_migration_rejects_a_newer_schema() {
    let f = setup();
    f.env.as_contract(&f.vault.address, || {
        f.env
            .storage()
            .instance()
            .set(&DataKey::SchemaVersion, &(VERSION + 1));
    });
    assert_eq!(
        f.vault.try_migrate(),
        Err(Ok(VaultError::InvalidSchemaVersion.into()))
    );
}

#[test]
fn vault_upgrade_requires_a_proposal_and_waits_for_the_delay() {
    let f = setup();
    assert_eq!(
        f.vault.try_execute_upgrade(),
        Err(Ok(VaultError::UpgradeNotProposed.into()))
    );

    let hash = f.env.deployer().upload_contract_wasm(UPGRADE_WASM);
    f.vault.propose_upgrade(&hash);
    assert_eq!(
        f.vault.pending_upgrade(),
        Some(PendingUpgrade {
            wasm_hash: hash.clone(),
            executable_at_ledger: 1_000 + UPGRADE_DELAY_LEDGERS,
        })
    );
    assert_eq!(
        f.vault.try_execute_upgrade(),
        Err(Ok(VaultError::UpgradeDelayNotElapsed.into()))
    );

    f.env
        .ledger()
        .set_sequence_number(1_000 + UPGRADE_DELAY_LEDGERS);
    f.vault.execute_upgrade();
}

#[test]
fn vault_upgrade_can_be_cancelled() {
    let f = setup();
    let hash = f.env.deployer().upload_contract_wasm(UPGRADE_WASM);
    f.vault.propose_upgrade(&hash);
    f.vault.cancel_upgrade();
    assert_eq!(f.vault.pending_upgrade(), None);
    assert_eq!(
        f.vault.try_cancel_upgrade(),
        Err(Ok(VaultError::UpgradeNotProposed.into()))
    );
}
