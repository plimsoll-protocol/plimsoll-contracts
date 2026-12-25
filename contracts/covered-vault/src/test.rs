extern crate std;

use super::*;
use coverage_ledger::{CoverageLedger, CoverageLedgerClient as LedgerClient, LedgerError};
use plimsoll_types::Role;
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _, MockAuth, MockAuthInvoke},
    token::{StellarAssetClient, TokenClient},
    xdr::{ContractEvent, ContractEventBody},
    Address, BytesN, Env, IntoVal, Map, String, Symbol, TryFromVal, Val, Vec,
};

const T0: u64 = 1_700_000_000;
const DAY: u64 = 86_400;
const UNIT: i128 = 10_000_000;

struct Fixture {
    env: Env,
    vault: CoveredVaultClient<'static>,
    ledger: LedgerClient<'static>,
    token: TokenClient<'static>,
    sac: Address,
    issuer: Address,
    poster: Address,
    auditor: Address,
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
    ledger.list_asset(&sac);

    let poster = Address::generate(&env);
    registry.set_reporter(
        &poster,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );
    let auditor = Address::generate(&env);
    registry.set_reporter(&auditor, &Role::Auditor, &String::from_str(&env, "auditor"));

    let approver = Address::generate(&env);
    let vault_id = env.register(
        CoveredVault,
        (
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
        sac,
        issuer,
        poster,
        auditor,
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
    let bal = f.vault.withdraw(&f.user, &(40 * UNIT));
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
    let res = f.vault.try_withdraw(&f.user, &(11 * UNIT));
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
    let ledger = env.register(FlakyLedger, ());
    let vault_id = env.register(
        CoveredVault,
        (
            ledger,
            sac.clone(),
            10_000u32,
            DAY,
            Tier::IssuerSigned,
            Address::generate(&env),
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
    assert_eq!(events.len(), 2);
    let (topics, data) = decode_event(&env, events.last().unwrap());
    let expected: Vec<Val> = (Symbol::new(&env, "coverage_dropped"), sac.clone()).into_val(&env);
    assert_eq!(topics, expected);
    let data = Map::<Symbol, Val>::try_from_val(&env, &data).unwrap();
    assert!(data.is_empty());

    assert_eq!(vault.balance(&user), 40 * UNIT);
    assert_eq!(TokenClient::new(&env, &sac).balance(&vault_id), 40 * UNIT);
}

#[test]
fn a_covered_deposit_publishes_only_deposited() {
    let f = setup();
    report(&f, 1_000 * UNIT, 1_000 * UNIT);
    f.vault.deposit(&f.user, &(100 * UNIT));

    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let events = events.events();
    assert_eq!(events.len(), 1);
    let (topics, _) = decode_event(&f.env, events.last().unwrap());
    let expected: Vec<Val> = (Symbol::new(&f.env, "deposited"), f.user.clone()).into_val(&f.env);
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

// ---- coverage bond (#268) -------------------------------------------------

fn mint(f: &Fixture, to: &Address, amount: i128) {
    StellarAssetClient::new(&f.env, &f.sac).mint(to, &amount);
}

fn report_bond(f: &Fixture) {
    report(f, 1_000 * UNIT, 1_000 * UNIT);
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(1_000 * UNIT),
        &T0,
        &BytesN::from_array(&f.env, &[3; 32]),
        &String::from_str(&f.env, "https://auditor.example/bond.pdf"),
    );
}

#[test]
fn lock_bond_transfers_tokens_and_records_the_bond() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);

    let bond = f.vault.lock_bond(&f.auditor, &(30 * UNIT));
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, data) = decode_event(&f.env, events.events().last().unwrap());

    assert_eq!(bond, 30 * UNIT);
    assert_eq!(f.vault.bond_of(&f.auditor), 30 * UNIT);
    assert_eq!(f.token.balance(&f.auditor), 70 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 30 * UNIT);

    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "bond_locked"), f.auditor.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let expected_data = Map::from_array(
        &f.env,
        [
            (Symbol::new(&f.env, "amount"), (30 * UNIT).into_val(&f.env)),
            (
                Symbol::new(&f.env, "bond_after"),
                (30 * UNIT).into_val(&f.env),
            ),
        ],
    );
    assert_eq!(
        Map::<Symbol, Val>::try_from_val(&f.env, &data).unwrap(),
        expected_data
    );
}

#[test]
fn lock_bond_adds_to_the_existing_bond() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);

    f.vault.lock_bond(&f.auditor, &(20 * UNIT));
    f.env.ledger().set_timestamp(T0 + 60);
    let bond = f.vault.lock_bond(&f.auditor, &(15 * UNIT));

    assert_eq!(bond, 35 * UNIT);
    assert_eq!(f.vault.bond_of(&f.auditor), 35 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 35 * UNIT);
}

#[test]
fn lock_bond_rejects_non_positive_and_unauthorised_calls() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);

    assert_eq!(
        f.vault.try_lock_bond(&f.auditor, &0),
        Err(Ok(VaultError::InvalidAmount.into()))
    );
    assert_eq!(
        f.vault.try_lock_bond(&f.auditor, &-1),
        Err(Ok(VaultError::InvalidAmount.into()))
    );

    f.env.mock_auths(&[]);
    assert!(f.vault.try_lock_bond(&f.auditor, &UNIT).is_err());
    assert_eq!(f.vault.bond_of(&f.auditor), 0);
}

#[test]
fn withdraw_bond_returns_an_active_reporters_bond() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(30 * UNIT));

    let returned = f.vault.withdraw_bond(&f.auditor);
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, _) = decode_event(&f.env, events.events().last().unwrap());

    assert_eq!(returned, 30 * UNIT);
    assert_eq!(f.vault.bond_of(&f.auditor), 0);
    assert_eq!(f.token.balance(&f.auditor), 100 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 0);

    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "bond_withdrawn"), f.auditor.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
}

#[test]
fn withdraw_bond_fails_once_the_reporter_is_dark() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(30 * UNIT));
    f.env.ledger().set_timestamp(T0 + DAY + 1);

    assert!(f.vault.is_reporter_dark(&f.auditor));
    assert_eq!(
        f.vault.try_withdraw_bond(&f.auditor),
        Err(Ok(VaultError::ReporterDark.into()))
    );
    assert_eq!(f.vault.bond_of(&f.auditor), 30 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 30 * UNIT);
}

#[test]
fn forfeit_bond_slashes_a_dark_reporter_to_the_approver() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(30 * UNIT));
    f.env.ledger().set_timestamp(T0 + DAY + 1);

    let forfeited = f.vault.forfeit_bond(&f.auditor);
    let events = f.env.events().all().filter_by_contract(&f.vault.address);
    let (topics, data) = decode_event(&f.env, events.events().last().unwrap());

    assert_eq!(forfeited, 30 * UNIT);
    assert_eq!(f.vault.bond_of(&f.auditor), 0);
    assert!(!f.vault.is_reporter_dark(&f.auditor));
    assert_eq!(f.token.balance(&f.approver), 30 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 0);

    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "bond_forfeited"), f.auditor.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let expected_data = Map::from_array(
        &f.env,
        [
            (Symbol::new(&f.env, "amount"), (30 * UNIT).into_val(&f.env)),
            (
                Symbol::new(&f.env, "recipient"),
                f.approver.clone().into_val(&f.env),
            ),
        ],
    );
    assert_eq!(
        Map::<Symbol, Val>::try_from_val(&f.env, &data).unwrap(),
        expected_data
    );
}

#[test]
fn forfeit_bond_refuses_while_the_reporter_is_active() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(30 * UNIT));

    assert!(!f.vault.is_reporter_dark(&f.auditor));
    assert_eq!(
        f.vault.try_forfeit_bond(&f.auditor),
        Err(Ok(VaultError::ReporterNotDark.into()))
    );
    assert_eq!(f.vault.bond_of(&f.auditor), 30 * UNIT);
}

#[test]
fn bond_functions_without_a_bond_fail_with_no_bond() {
    let f = setup();
    assert_eq!(f.vault.bond_of(&f.auditor), 0);
    assert!(!f.vault.is_reporter_dark(&f.auditor));
    assert_eq!(
        f.vault.try_withdraw_bond(&f.auditor),
        Err(Ok(VaultError::NoBond.into()))
    );
    assert_eq!(
        f.vault.try_forfeit_bond(&f.auditor),
        Err(Ok(VaultError::NoBond.into()))
    );
}

#[test]
fn reporter_is_not_dark_at_the_max_age_boundary() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(30 * UNIT));

    f.env.ledger().set_timestamp(T0 + DAY);
    assert!(!f.vault.is_reporter_dark(&f.auditor));
    assert_eq!(
        f.vault.try_forfeit_bond(&f.auditor),
        Err(Ok(VaultError::ReporterNotDark.into()))
    );

    f.env.ledger().set_timestamp(T0 + DAY + 1);
    assert!(f.vault.is_reporter_dark(&f.auditor));
}

#[test]
fn a_reporter_without_a_post_gets_a_grace_window_from_the_lock() {
    let f = setup();
    f.vault.lock_bond(&f.user, &(10 * UNIT));

    f.env.ledger().set_timestamp(T0 + DAY);
    assert!(!f.vault.is_reporter_dark(&f.user));
    f.env.ledger().set_timestamp(T0 + DAY + 1);
    assert!(f.vault.is_reporter_dark(&f.user));
    assert_eq!(f.vault.forfeit_bond(&f.user), 10 * UNIT);
    assert_eq!(f.token.balance(&f.approver), 10 * UNIT);
}

#[test]
fn a_paused_ledger_freezes_bond_forfeiture() {
    let f = setup();
    report_bond(&f);
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(30 * UNIT));
    f.env.ledger().set_timestamp(T0 + DAY + 1);
    f.ledger.pause();

    assert!(!f.vault.is_reporter_dark(&f.auditor));
    assert_eq!(
        f.vault.try_forfeit_bond(&f.auditor),
        Err(Ok(VaultError::ReporterNotDark.into()))
    );
    assert_eq!(f.vault.bond_of(&f.auditor), 30 * UNIT);
}

#[test]
fn bonds_are_separate_from_deposit_balances() {
    let f = setup();
    report_bond(&f);
    f.vault.deposit(&f.user, &(100 * UNIT));
    mint(&f, &f.auditor, 100 * UNIT);
    f.vault.lock_bond(&f.auditor, &(40 * UNIT));

    assert_eq!(f.vault.withdraw(&f.user, &(100 * UNIT)), 0);
    assert_eq!(f.vault.bond_of(&f.auditor), 40 * UNIT);
    assert_eq!(f.token.balance(&f.vault.address), 40 * UNIT);
    assert_eq!(f.vault.balance(&f.user), 0);
}
