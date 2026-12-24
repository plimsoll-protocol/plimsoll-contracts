extern crate std;

use super::*;
#[allow(unused_imports)]
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _, MockAuth, MockAuthInvoke},
    Address, Bytes, BytesN, Env, IntoVal, String,
};

#[allow(dead_code)]
fn upgrade_fixture_wasm() -> std::vec::Vec<u8> {
    const VENDORED: &[u8] =
        include_bytes!("../../upgrade-fixture-registry/testdata/upgrade_fixture_registry.wasm");
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target/wasm32v1-none/release/upgrade_fixture_registry.wasm");
    std::fs::read(built).unwrap_or_else(|_| VENDORED.to_vec())
}

#[allow(dead_code)]
fn upload_upgrade_fixture(env: &Env) -> BytesN<32> {
    env.deployer()
        .upload_contract_wasm(Bytes::from_slice(env, &upgrade_fixture_wasm()))
}

fn setup() -> (Env, Address, ReporterRegistryClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_700_000_000);
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);
    (env, admin, client)
}

#[test]
fn constructor_sets_admin() {
    let (_env, admin, client) = setup();
    assert_eq!(client.admin(), admin);
}

#[test]
fn set_reporter_stores_role_and_name() {
    let (env, admin, client) = setup();
    let auditor = Address::generate(&env);
    client.set_reporter(
        &auditor,
        &Role::Auditor,
        &String::from_str(&env, "Acme Audit LLP"),
    );

    assert_eq!(env.auths()[0].0, admin);
    let info = client.get_reporter(&auditor).unwrap();
    assert_eq!(info.role, Role::Auditor);
    assert_eq!(info.name, String::from_str(&env, "Acme Audit LLP"));
    assert_eq!(info.added_at, 1_700_000_000);
    assert_eq!(client.role_of(&auditor), Some(Role::Auditor));
}

#[test]
fn set_reporter_emits_event() {
    let (env, _admin, client) = setup();
    let poster = Address::generate(&env);
    client.set_reporter(
        &poster,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn changing_role_keeps_added_at() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "vol"));
    env.ledger().set_timestamp(1_800_000_000);
    client.set_reporter(
        &who,
        &Role::Auditor,
        &String::from_str(&env, "vol, now audit"),
    );
    let info = client.get_reporter(&who).unwrap();
    assert_eq!(info.role, Role::Auditor);
    assert_eq!(info.added_at, 1_700_000_000);
}

#[test]
fn empty_name_rejected() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let res = client.try_set_reporter(&who, &Role::Auditor, &String::from_str(&env, ""));
    assert_eq!(res, Err(Ok(RegistryError::InvalidName.into())));
}

#[test]
fn long_name_rejected() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let long = String::from_str(&env, &"x".repeat(65));
    let res = client.try_set_reporter(&who, &Role::Auditor, &long);
    assert_eq!(res, Err(Ok(RegistryError::InvalidName.into())));
}

#[test]
fn revoke_removes_reporter() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.revoke(&who);
    assert_eq!(client.role_of(&who), None);
}

#[test]
fn revoke_unknown_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let res = client.try_revoke(&who);
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
}

#[test]
fn unknown_reporter_has_no_role() {
    let (env, _admin, client) = setup();
    assert_eq!(client.role_of(&Address::generate(&env)), None);
}

#[test]
fn transfer_admin_requires_both() {
    let (env, admin, client) = setup();
    let next = Address::generate(&env);
    client.transfer_admin(&next);
    let auths = env.auths();
    assert!(auths.iter().any(|(a, _)| *a == admin));
    assert!(auths.iter().any(|(a, _)| *a == next));
    assert_eq!(client.admin(), next);
}

#[test]
#[should_panic]
fn set_reporter_without_auth_panics() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    client.set_reporter(
        &Address::generate(&env),
        &Role::Auditor,
        &String::from_str(&env, "x"),
    );
}

#[test]
fn revoke_then_re_add_resets_added_at() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "first"));
    let first_added = client.get_reporter(&who).unwrap().added_at;
    env.ledger().set_timestamp(1_800_000_000);
    client.revoke(&who);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "second"));
    let second_added = client.get_reporter(&who).unwrap().added_at;
    assert_eq!(second_added, 1_800_000_000);
    assert_ne!(second_added, first_added);
}

#[test]
fn name_exactly_64_bytes_accepted() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let name_64 = String::from_str(&env, &"x".repeat(64));
    client.set_reporter(&who, &Role::Auditor, &name_64);
    assert_eq!(client.get_reporter(&who).unwrap().name, name_64);
}

#[test]
fn name_65_bytes_rejected() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let name_65 = String::from_str(&env, &"x".repeat(65));
    let res = client.try_set_reporter(&who, &Role::Auditor, &name_65);
    assert_eq!(res, Err(Ok(RegistryError::InvalidName.into())));
}

#[test]
fn revoke_without_admin_auth_fails() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    // Clear mocked auths for the next call
    env.mock_auths(&[]);
    let res = client.try_revoke(&who);
    assert!(res.is_err());
    // Reporter should still exist
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
}

#[test]
fn transfer_admin_without_new_admin_auth_fails() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);
    let next = Address::generate(&env);
    let res = client.try_transfer_admin(&next);
    assert!(res.is_err());
    assert_eq!(client.admin(), admin);
}

// ---- whitelist mode (#246) -------------------------------------------------

#[test]
fn whitelist_mode_defaults_off_and_admin_can_toggle() {
    let (_env, _admin, client) = setup();
    assert!(!client.whitelist_mode());
    client.set_whitelist_mode(&true);
    assert!(client.whitelist_mode());
    client.set_whitelist_mode(&false);
    assert!(!client.whitelist_mode());
}

#[test]
fn whitelist_reporter_approves_and_unwhitelists() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    assert!(!client.is_whitelisted(&who));
    client.whitelist_reporter(&who);
    assert!(client.is_whitelisted(&who));
    // Approving is not registering.
    assert_eq!(client.role_of(&who), None);
    client.unwhitelist_reporter(&who);
    assert!(!client.is_whitelisted(&who));
}

#[test]
fn unwhitelist_unknown_reporter_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let res = client.try_unwhitelist_reporter(&who);
    assert_eq!(res, Err(Ok(RegistryError::NotWhitelisted.into())));
}

#[test]
fn whitelist_mode_rejects_unapproved_new_reporter() {
    let (env, _admin, client) = setup();
    client.set_whitelist_mode(&true);
    let who = Address::generate(&env);
    let res = client.try_set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    assert_eq!(res, Err(Ok(RegistryError::NotWhitelisted.into())));
    assert_eq!(client.role_of(&who), None);
}

#[test]
fn whitelist_mode_allows_approved_new_reporter() {
    let (env, _admin, client) = setup();
    client.set_whitelist_mode(&true);
    let who = Address::generate(&env);
    client.whitelist_reporter(&who);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
}

#[test]
fn whitelist_mode_still_updates_existing_reporter() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "vol"));
    client.set_whitelist_mode(&true);
    // Existing reporter is not whitelisted, but a role change is not a new
    // registration.
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "auditor"));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
}

#[test]
fn unwhitelisting_does_not_revoke_existing_reporter() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.whitelist_reporter(&who);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.unwhitelist_reporter(&who);
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
    assert!(!client.is_whitelisted(&who));
}

// ---- delegated staking (#243) ----------------------------------------------

#[test]
fn delegate_stake_locks_for_reporter() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    let new_stake = client.delegate_stake(&delegator, &reporter, &1_000);
    assert_eq!(new_stake, 1_000);
    assert_eq!(env.auths()[0].0, delegator);
    assert_eq!(client.stake_of(&reporter), 1_000);
    assert_eq!(client.delegated_stake_of(&reporter, &delegator), 1_000);
}

#[test]
fn delegate_stake_accumulates_from_multiple_delegators() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&first, &reporter, &700);
    client.delegate_stake(&second, &reporter, &300);
    client.delegate_stake(&first, &reporter, &200);
    assert_eq!(client.stake_of(&reporter), 1_200);
    assert_eq!(client.delegated_stake_of(&reporter, &first), 900);
    assert_eq!(client.delegated_stake_of(&reporter, &second), 300);
}

#[test]
fn delegate_stake_requires_registered_reporter() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    let res = client.try_delegate_stake(&delegator, &reporter, &100);
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
    assert_eq!(client.stake_of(&reporter), 0);
}

#[test]
fn delegate_stake_rejects_non_positive_amount() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    assert_eq!(
        client.try_delegate_stake(&delegator, &reporter, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_delegate_stake(&delegator, &reporter, &-1),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
}

#[test]
fn delegate_stake_rejects_overflow() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&delegator, &reporter, &i128::MAX);
    let res = client.try_delegate_stake(&delegator, &reporter, &1);
    assert_eq!(res, Err(Ok(RegistryError::InvalidStakeAmount.into())));
    assert_eq!(client.stake_of(&reporter), i128::MAX);
}

#[test]
fn withdraw_delegated_stake_returns_only_own_amount() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&first, &reporter, &700);
    client.delegate_stake(&second, &reporter, &300);
    let remaining = client.withdraw_delegated_stake(&first, &reporter, &500);
    assert_eq!(remaining, 500);
    assert_eq!(env.auths()[0].0, first);
    assert_eq!(client.stake_of(&reporter), 500);
    assert_eq!(client.delegated_stake_of(&reporter, &first), 200);
    assert_eq!(client.delegated_stake_of(&reporter, &second), 300);
}

#[test]
fn withdraw_delegated_stake_rejects_more_than_delegated() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&delegator, &reporter, &100);
    let res = client.try_withdraw_delegated_stake(&delegator, &reporter, &101);
    assert_eq!(res, Err(Ok(RegistryError::InsufficientStake.into())));
    // Nothing delegated at all also lands here.
    let stranger = Address::generate(&env);
    let res = client.try_withdraw_delegated_stake(&stranger, &reporter, &1);
    assert_eq!(res, Err(Ok(RegistryError::InsufficientStake.into())));
    assert_eq!(client.stake_of(&reporter), 100);
}

#[test]
fn withdraw_delegated_stake_rejects_non_positive_amount() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&delegator, &reporter, &100);
    assert_eq!(
        client.try_withdraw_delegated_stake(&delegator, &reporter, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_withdraw_delegated_stake(&delegator, &reporter, &-1),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
}

#[test]
fn delegation_survives_revoke_so_delegator_can_withdraw() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&delegator, &reporter, &100);
    client.revoke(&reporter);
    assert_eq!(client.role_of(&reporter), None);
    assert_eq!(client.stake_of(&reporter), 100);
    assert_eq!(
        client.withdraw_delegated_stake(&delegator, &reporter, &100),
        0
    );
    assert_eq!(client.stake_of(&reporter), 0);
}

#[test]
fn delegate_stake_requires_delegator_auth() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    env.mock_auths(&[]);
    assert!(client
        .try_delegate_stake(&delegator, &reporter, &100)
        .is_err());
    assert_eq!(client.stake_of(&reporter), 0);
}

#[test]
fn withdraw_delegated_stake_requires_delegator_auth() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let delegator = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.delegate_stake(&delegator, &reporter, &100);
    env.mock_auths(&[]);
    assert!(client
        .try_withdraw_delegated_stake(&delegator, &reporter, &10)
        .is_err());
    assert_eq!(client.stake_of(&reporter), 100);
}
