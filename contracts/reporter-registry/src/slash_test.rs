extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env, String,
};

fn setup() -> (Env, ReporterRegistryClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_700_000_000);
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);
    (env, client, admin)
}

fn register(client: &ReporterRegistryClient<'static>, env: &Env, reporter: &Address) {
    client.set_reporter(reporter, &Role::Auditor, &String::from_str(env, "auditor"));
}

#[test]
fn slash_authority_is_configurable_and_slashes_stake() {
    let (env, client, _admin) = setup();
    let reporter = Address::generate(&env);
    register(&client, &env, &reporter);
    client.top_up_stake(&reporter, &1_000);

    let authority = Address::generate(&env);
    assert_eq!(client.slash_authority(), None);
    client.set_slash_authority(&authority);
    assert_eq!(client.slash_authority(), Some(authority.clone()));

    assert_eq!(client.slash_stake(&authority, &reporter, &400), 600);
    assert_eq!(client.stake_of(&reporter), 600);
}

#[test]
fn slash_stake_rejects_an_unconfigured_authority() {
    let (env, client, _admin) = setup();
    let reporter = Address::generate(&env);
    register(&client, &env, &reporter);
    client.top_up_stake(&reporter, &1_000);
    let caller = Address::generate(&env);

    assert_eq!(
        client.try_slash_stake(&caller, &reporter, &100),
        Err(Ok(RegistryError::NotSlashAuthority.into()))
    );
    assert_eq!(client.stake_of(&reporter), 1_000);
}

#[test]
fn slash_stake_validates_amount_and_registration() {
    let (env, client, _admin) = setup();
    let reporter = Address::generate(&env);
    register(&client, &env, &reporter);
    client.top_up_stake(&reporter, &1_000);
    let authority = Address::generate(&env);
    client.set_slash_authority(&authority);

    assert_eq!(
        client.try_slash_stake(&authority, &reporter, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_slash_stake(&authority, &reporter, &1_001),
        Err(Ok(RegistryError::InsufficientStake.into()))
    );
    let stranger = Address::generate(&env);
    assert_eq!(
        client.try_slash_stake(&authority, &stranger, &1),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
}

#[test]
fn dispute_confirmed_is_true_only_at_quorum() {
    let (env, client, _admin) = setup();
    let report_id = BytesN::from_array(&env, &[3; 32]);
    assert!(!client.dispute_confirmed(&report_id));

    let first = Address::generate(&env);
    client.set_reporter(&first, &Role::Watcher, &String::from_str(&env, "w1"));
    client.set_dispute_quorum(&2);
    client.dispute_report(&first, &report_id);
    assert!(!client.dispute_confirmed(&report_id));

    let second = Address::generate(&env);
    client.set_reporter(&second, &Role::Watcher, &String::from_str(&env, "w2"));
    client.dispute_report(&second, &report_id);
    assert!(client.dispute_confirmed(&report_id));
}
