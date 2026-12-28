extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    Address, Env, String,
};

const T0: u64 = 1_700_000_000;

fn setup() -> (Env, Address, ReporterRegistryClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);
    (env, admin, client)
}

fn registered(env: &Env, client: &ReporterRegistryClient<'static>) -> Address {
    let who = Address::generate(env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(env, "Acme Audit"));
    who
}

#[test]
fn suspend_reporter_locks_the_reporter_without_removing_the_registration() {
    let (env, admin, client) = setup();
    let who = registered(&env, &client);
    let duration = 3_600u64;

    client.suspend_reporter(&who, &duration);
    assert_eq!(env.events().all().events().len(), 1);

    assert_eq!(env.auths()[0].0, admin);
    assert!(client.is_reporter_suspended(&who));
    assert!(!client.is_reporter_active(&who));
    assert_eq!(client.role_of(&who), None);
    assert_eq!(client.suspension_until(&who), Some(T0 + duration));
    // The registration itself is still present.
    let info = client.get_reporter(&who).unwrap();
    assert_eq!(info.role, Role::Auditor);
    assert_eq!(info.name, String::from_str(&env, "Acme Audit"));
}

#[test]
fn suspension_expires_without_admin_action() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.suspend_reporter(&who, &60);

    env.ledger().set_timestamp(T0 + 59);
    assert!(client.is_reporter_suspended(&who));
    assert_eq!(client.role_of(&who), None);

    env.ledger().set_timestamp(T0 + 60);
    assert!(!client.is_reporter_suspended(&who));
    assert!(client.is_reporter_active(&who));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
    assert_eq!(client.suspension_until(&who), None);
}

#[test]
fn unsuspend_reporter_lifts_the_lock_early() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.suspend_reporter(&who, &3_600);

    client.unsuspend_reporter(&who);
    assert!(!client.is_reporter_suspended(&who));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
    assert_eq!(client.get_reporter(&who).unwrap().role, Role::Auditor);

    // A second call is a no-op and publishes no extra event.
    let before = env.events().all().events().len();
    client.unsuspend_reporter(&who);
    assert_eq!(env.events().all().events().len(), before);
}

#[test]
fn suspend_rejects_zero_duration_and_unknown_reporter() {
    let (_env, _admin, client) = setup();
    let who = registered(&_env, &client);
    assert_eq!(
        client.try_suspend_reporter(&who, &0),
        Err(Ok(RegistryError::InvalidSuspensionDuration.into()))
    );
    let unknown = Address::generate(&_env);
    assert_eq!(
        client.try_suspend_reporter(&unknown, &60),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
}

#[test]
fn suspend_and_unsuspend_require_admin_auth() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    env.mock_auths(&[]);

    assert!(client.try_suspend_reporter(&who, &60).is_err());
    assert!(!client.is_reporter_suspended(&who));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
}

#[test]
fn revoke_clears_a_suspension() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.suspend_reporter(&who, &3_600);
    client.revoke(&who);

    assert!(!client.is_reporter_suspended(&who));
    assert_eq!(client.suspension_until(&who), None);
    assert_eq!(client.get_reporter(&who), None);
}
