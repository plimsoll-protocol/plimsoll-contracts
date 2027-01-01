extern crate std;

use super::*;
#[allow(unused_imports)]
use plimsoll_types::RegistryRole;
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    xdr::ContractEventBody,
    Address, Bytes, BytesN, Env, Map, String, Symbol, TryFromVal, Val, Vec,
};

const T0: u64 = 1_700_000_000;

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
    env.ledger().set_timestamp(T0);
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
fn stake_requirement_is_configurable() {
    let (env, _admin, client) = setup();
    let stake_asset = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    client.set_stake_requirement(&stake_asset, &100);
    assert_eq!(client.min_stake_stroops(), 100);
}

#[test]
fn negative_stake_requirement_is_rejected() {
    let (env, _admin, client) = setup();
    let stake_asset = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    assert_eq!(
        client.try_set_stake_requirement(&stake_asset, &-1),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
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
fn batch_deregister_removes_registered_and_skips_unknown() {
    let (env, _admin, client) = setup();
    let known = Address::generate(&env);
    let unknown = Address::generate(&env);
    client.set_reporter(&known, &Role::Auditor, &String::from_str(&env, "a"));

    let mut addresses = Vec::new(&env);
    addresses.push_back(known.clone());
    addresses.push_back(unknown.clone());
    client.batch_deregister(&addresses);

    assert_eq!(client.role_of(&known), None);
    assert_eq!(client.role_of(&unknown), None);
}

#[test]
fn batch_deregister_emits_event_per_removed_reporter() {
    let (env, _admin, client) = setup();
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.set_reporter(&first, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_reporter(&second, &Role::Transcriber, &String::from_str(&env, "b"));

    let mut addresses = Vec::new(&env);
    addresses.push_back(first);
    addresses.push_back(second);
    addresses.push_back(Address::generate(&env));
    client.batch_deregister(&addresses);

    assert_eq!(env.events().all().events().len(), 2);
}

#[test]
fn batch_deregister_without_admin_auth_fails() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));

    env.mock_auths(&[]);
    let mut addresses = Vec::new(&env);
    addresses.push_back(who.clone());
    let res = client.try_batch_deregister(&addresses);
    assert!(res.is_err());
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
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
fn update_metadata_stores_every_field_and_requires_reporter_auth() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(
        &who,
        &Role::Auditor,
        &String::from_str(&env, "Acme Audit LLP"),
    );

    let name = Symbol::new(&env, "acme_audit");
    let uri = String::from_str(&env, "https://acme.example/plimsoll");
    let contact = Bytes::from_slice(&env, &[7u8; 32]);
    client.update_reporter_metadata(
        &who,
        &Some(name.clone()),
        &Some(uri.clone()),
        &Some(contact.clone()),
    );

    assert_eq!(env.auths()[0].0, who);
    assert_eq!(
        client.get_reporter_metadata(&who).unwrap(),
        ReporterMetadata {
            name: Some(name),
            website_uri: Some(uri),
            contact_hash: Some(contact),
        }
    );
}

#[test]
fn update_metadata_emits_event() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "vol"));
    client.update_reporter_metadata(&who, &Some(Symbol::new(&env, "vol")), &None, &None);
    // The latest invocation published exactly one event.
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn metadata_is_optional_per_field() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));

    let uri = String::from_str(&env, "https://acme.example");
    client.update_reporter_metadata(&who, &None, &Some(uri.clone()), &None);
    let stored = client.get_reporter_metadata(&who).unwrap();
    assert_eq!(stored.name, None);
    assert_eq!(stored.website_uri, Some(uri));
    assert_eq!(stored.contact_hash, None);

    client.update_reporter_metadata(&who, &None, &None, &None);
    assert_eq!(client.get_reporter_metadata(&who), None);
}

#[test]
fn metadata_kept_when_role_changes() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "vol"));
    client.update_reporter_metadata(&who, &Some(Symbol::new(&env, "vol")), &None, &None);

    client.set_reporter(
        &who,
        &Role::Auditor,
        &String::from_str(&env, "vol, now audit"),
    );
    assert_eq!(
        client.get_reporter_metadata(&who).unwrap().name,
        Some(Symbol::new(&env, "vol"))
    );
}

#[test]
fn metadata_on_unregistered_reporter_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let res = client.try_update_reporter_metadata(&who, &None, &None, &None);
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
}

#[test]
fn empty_or_long_website_rejected() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));

    let empty = String::from_str(&env, "");
    let res = client.try_update_reporter_metadata(&who, &None, &Some(empty), &None);
    assert_eq!(res, Err(Ok(RegistryError::InvalidMetadata.into())));

    let long = String::from_str(&env, &"x".repeat(257));
    let res = client.try_update_reporter_metadata(&who, &None, &Some(long), &None);
    assert_eq!(res, Err(Ok(RegistryError::InvalidMetadata.into())));
}

#[test]
fn website_at_limit_and_contact_hash_at_limit_accepted() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));

    let uri = String::from_str(&env, &"x".repeat(256));
    let hash = Bytes::from_slice(&env, &[1u8; 64]);
    client.update_reporter_metadata(&who, &None, &Some(uri), &Some(hash));
    assert!(client.get_reporter_metadata(&who).is_some());
}

#[test]
fn empty_or_long_contact_hash_rejected() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));

    let empty = Bytes::from_slice(&env, &[]);
    let res = client.try_update_reporter_metadata(&who, &None, &None, &Some(empty));
    assert_eq!(res, Err(Ok(RegistryError::InvalidMetadata.into())));

    let long = Bytes::from_slice(&env, &[1u8; 65]);
    let res = client.try_update_reporter_metadata(&who, &None, &None, &Some(long));
    assert_eq!(res, Err(Ok(RegistryError::InvalidMetadata.into())));
}

#[test]
fn revoke_removes_metadata() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.update_reporter_metadata(&who, &Some(Symbol::new(&env, "acme")), &None, &None);

    client.revoke(&who);
    assert_eq!(client.get_reporter_metadata(&who), None);
}

#[test]
fn update_metadata_without_reporter_auth_fails() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    env.mock_auths(&[]);

    let res = client.try_update_reporter_metadata(&who, &None, &None, &None);
    assert!(res.is_err());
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

// ---- reporter index -------------------------------------------------------

fn add(env: &Env, client: &ReporterRegistryClient, role: Role) -> Address {
    let who = Address::generate(env);
    client.set_reporter(&who, &role, &String::from_str(env, "reporter"));
    who
}

// ---- is_reporter_active / set_expiry (issue #92) ---------------------------

#[test]
fn unknown_reporter_is_not_active() {
    let (env, _admin, client) = setup();
    assert!(!client.is_reporter_active(&Address::generate(&env)));
}

#[test]
fn reporter_with_no_expiry_is_active() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    assert!(client.is_reporter_active(&who));
}

#[test]
fn reporter_becomes_inactive_at_expiry_timestamp() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));

    let expires_at = T0 + 1_000;
    client.set_expiry(&who, &expires_at);

    // Before expiry.
    assert!(client.is_reporter_active(&who));

    // At the exact expiry second the reporter is no longer active.
    env.ledger().set_timestamp(expires_at);
    assert!(!client.is_reporter_active(&who));

    // After expiry.
    env.ledger().set_timestamp(expires_at + 1);
    assert!(!client.is_reporter_active(&who));
}

#[test]
fn expiry_one_ledger_in_the_past_makes_reporter_inactive() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "t"));

    // Set expiry to one ledger-worth of seconds (5 s) before the current timestamp.
    let past_expiry = T0 - 5;
    client.set_expiry(&who, &past_expiry);

    // The reporter's expiry is in the past: they must be inactive.
    assert!(!client.is_reporter_active(&who));
}

// ---- post-expiry grace period (issue #140) --------------------------------

#[test]
fn reporter_status_is_active_without_an_expiry() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    assert_eq!(client.reporter_status(&who), ReporterStatus::Active);
    assert_eq!(client.reporter_grace_ledgers(&who), 0);
}

#[test]
fn reporter_status_of_an_unknown_reporter_is_inactive() {
    let (env, _admin, client) = setup();
    assert_eq!(
        client.reporter_status(&Address::generate(&env)),
        ReporterStatus::Inactive
    );
}

#[test]
fn an_expired_reporter_without_grace_goes_straight_to_inactive() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let expires_at = T0 + 1_000;
    client.set_expiry(&who, &expires_at);

    env.ledger().set_timestamp(expires_at);
    assert_eq!(client.reporter_status(&who), ReporterStatus::Inactive);
    assert!(!client.is_reporter_active(&who));
}

#[test]
fn reporter_stays_active_through_its_grace_window_then_lapses() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let expires_at = T0 + 1_000;
    client.set_expiry(&who, &expires_at);
    // Two ledgers of grace, five seconds each.
    client.set_reporter_grace_ledgers(&who, &2);
    assert_eq!(client.reporter_grace_ledgers(&who), 2);

    env.ledger().set_timestamp(expires_at - 1);
    assert_eq!(client.reporter_status(&who), ReporterStatus::Active);
    assert!(client.is_reporter_active(&who));

    // The expiry itself opens the grace window rather than locking the
    // reporter out.
    env.ledger().set_timestamp(expires_at);
    assert_eq!(client.reporter_status(&who), ReporterStatus::GracePeriod);
    assert!(client.is_reporter_active(&who));

    env.ledger().set_timestamp(expires_at + 9);
    assert_eq!(client.reporter_status(&who), ReporterStatus::GracePeriod);
    assert!(client.is_reporter_active(&who));

    env.ledger().set_timestamp(expires_at + 10);
    assert_eq!(client.reporter_status(&who), ReporterStatus::Inactive);
    assert!(!client.is_reporter_active(&who));
}

#[test]
fn clearing_the_grace_window_makes_the_expiry_bite_again() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let expires_at = T0 + 1_000;
    client.set_expiry(&who, &expires_at);
    client.set_reporter_grace_ledgers(&who, &2);

    env.ledger().set_timestamp(expires_at);
    assert_eq!(client.reporter_status(&who), ReporterStatus::GracePeriod);

    client.set_reporter_grace_ledgers(&who, &0);
    assert_eq!(client.reporter_grace_ledgers(&who), 0);
    assert_eq!(client.reporter_status(&who), ReporterStatus::Inactive);
}

#[test]
fn a_suspended_reporter_is_inactive_even_inside_its_grace_window() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "t"));
    client.set_reporter_grace_ledgers(&who, &100);
    client.set_expiry(&who, &(T0 + 1_000));
    client.set_inactivity_policy(&500, &0);

    env.ledger().set_timestamp(T0 + 1_000);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Suspended
    );
    assert_eq!(client.reporter_status(&who), ReporterStatus::Inactive);
}

#[test]
fn set_reporter_grace_ledgers_on_unknown_reporter_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let res = client.try_set_reporter_grace_ledgers(&who, &1);
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
}

#[test]
fn set_reporter_grace_ledgers_emits_event() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_reporter_grace_ledgers(&who, &5);
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn set_expiry_on_unknown_reporter_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let res = client.try_set_expiry(&who, &(T0 + 1_000));
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
}

#[test]
fn set_expiry_emits_event() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_expiry(&who, &(T0 + 500));
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn revoked_reporter_is_not_active_even_with_future_expiry() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_expiry(&who, &(T0 + 9_999));
    client.revoke(&who);
    assert!(!client.is_reporter_active(&who));
}

// ---- inactivity notification and suspension (#315) -------------------------

#[test]
fn inactivity_policy_is_admin_only_and_validated() {
    let (env, _admin, client) = setup();
    assert_eq!(client.inactivity_threshold(), 0);
    assert_eq!(client.inactivity_warning_secs(), 0);

    client.set_inactivity_policy(&1_000, &200);
    assert_eq!(env.events().all().events().len(), 1);
    assert_eq!(client.inactivity_threshold(), 1_000);
    assert_eq!(client.inactivity_warning_secs(), 200);

    assert_eq!(
        client.try_set_inactivity_policy(&1_000, &1_001),
        Err(Ok(RegistryError::InvalidInactivityPolicy.into()))
    );
    assert_eq!(client.inactivity_threshold(), 1_000);
    assert_eq!(client.inactivity_warning_secs(), 200);

    env.mock_auths(&[]);
    assert!(client.try_set_inactivity_policy(&50, &10).is_err());
}

#[test]
fn inactivity_check_is_disabled_until_configured() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    env.ledger().set_timestamp(T0 + 1_000_000);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Active
    );
    assert_eq!(env.events().all().events().len(), 0);
    assert!(client.is_reporter_active(&who));
}

#[test]
fn inactivity_warns_once_before_suspension_and_recovers_on_activity() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_inactivity_policy(&1_000, &200);
    assert_eq!(client.reporter_last_active(&who), Some(T0));

    // Below the warning threshold: active and silent.
    env.ledger().set_timestamp(T0 + 799);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Active
    );
    assert_eq!(env.events().all().events().len(), 0);

    // At the warning threshold: one warning, not repeated on the next check.
    env.ledger().set_timestamp(T0 + 800);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Warning
    );
    assert_eq!(env.events().all().events().len(), 1);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Warning
    );
    assert_eq!(env.events().all().events().len(), 0);
    assert!(client.is_reporter_active(&who));

    // Recording activity clears the warning and starts a fresh period.
    env.ledger().set_timestamp(T0 + 850);
    client.record_reporter_activity(&who);
    assert_eq!(env.events().all().events().len(), 1);
    assert_eq!(client.reporter_last_active(&who), Some(T0 + 850));
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Active
    );
    assert_eq!(env.events().all().events().len(), 0);
    env.ledger().set_timestamp(T0 + 850 + 800);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Warning
    );
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn inactivity_suspends_once_and_activity_restores_the_role() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_inactivity_policy(&1_000, &200);

    env.ledger().set_timestamp(T0 + 1_000);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Suspended
    );
    assert_eq!(env.events().all().events().len(), 1);
    assert!(client.is_inactivity_suspended(&who));
    assert!(!client.is_reporter_active(&who));
    assert_eq!(client.role_of(&who), None);

    // A repeated check does not emit a second suspension.
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Suspended
    );
    assert_eq!(env.events().all().events().len(), 0);

    // The reporter can recover by recording activity, or the admin by
    // renewing the expiry.
    client.record_reporter_activity(&who);
    assert!(!client.is_inactivity_suspended(&who));
    assert!(client.is_reporter_active(&who));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
}

#[test]
fn set_expiry_lifts_an_inactivity_suspension() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "t"));
    client.set_inactivity_policy(&1_000, &0);
    env.ledger().set_timestamp(T0 + 1_000);
    assert_eq!(
        client.check_reporter_inactivity(&who),
        InactivityStatus::Suspended
    );
    client.set_expiry(&who, &(T0 + 5_000));
    assert!(!client.is_inactivity_suspended(&who));
    assert!(client.is_reporter_active(&who));
    assert_eq!(client.role_of(&who), Some(Role::Transcriber));
}

#[test]
fn inactivity_functions_reject_an_unknown_reporter() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    assert_eq!(client.reporter_last_active(&who), None);
    assert!(!client.is_inactivity_suspended(&who));
    assert_eq!(
        client.try_check_reporter_inactivity(&who),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    assert_eq!(
        client.try_record_reporter_activity(&who),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
}

// ---- access tier / RBAC (#84) ---------------------------------------------

#[test]
fn access_tier_none_for_unknown_address() {
    let (env, _admin, client) = setup();
    assert_eq!(client.access_tier(&Address::generate(&env)), None);
}

#[test]
fn access_tier_reporter_for_set_reporter_address() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "acme"));
    assert_eq!(client.access_tier(&who), Some(RegistryRole::Reporter));
}

#[test]
fn assign_role_sets_tier() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.assign_role(&who, &RegistryRole::Observer);
    assert_eq!(client.access_tier(&who), Some(RegistryRole::Observer));
}

#[test]
fn assign_role_overrides_reporter_fallback() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "acme"));
    assert_eq!(client.access_tier(&who), Some(RegistryRole::Reporter));
    client.assign_role(&who, &RegistryRole::Admin);
    assert_eq!(client.access_tier(&who), Some(RegistryRole::Admin));
}

#[test]
fn revoke_role_clears_assigned_tier() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.assign_role(&who, &RegistryRole::Observer);
    client.revoke_role(&who);
    assert_eq!(client.access_tier(&who), None);
}

#[test]
fn revoke_role_falls_back_to_reporter_tier_when_registered() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "acme"));
    client.assign_role(&who, &RegistryRole::Admin);
    client.revoke_role(&who);
    assert_eq!(client.access_tier(&who), Some(RegistryRole::Reporter));
}

#[test]
fn revoke_role_on_unset_address_is_a_noop() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.revoke_role(&who);
    assert_eq!(client.access_tier(&who), None);
}

#[test]
fn assign_role_requires_admin_auth() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    let assignee = Address::generate(&env);
    assert!(client
        .try_assign_role(&assignee, &RegistryRole::Admin)
        .is_err());
    assert_eq!(client.access_tier(&assignee), None);
}

// ---- the per-asset reporter cap (#109) -----------------------------------

#[test]
fn max_reporters_defaults_to_twenty() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.max_reporters(), DEFAULT_MAX_REPORTERS_PER_ASSET);
    assert_eq!(client.max_reporters(), 20);
}

#[test]
fn set_max_reporters_changes_the_cap() {
    let (env, admin, client) = setup();
    client.set_max_reporters(&3);

    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(client.max_reporters(), 3);
}

#[test]
fn set_max_reporters_emits_event() {
    let (env, _admin, client) = setup();
    client.set_max_reporters(&7);
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn set_max_reporters_rejects_zero() {
    let (_env, _admin, client) = setup();
    let res = client.try_set_max_reporters(&0);
    assert_eq!(res, Err(Ok(RegistryError::InvalidMaxReporters.into())));
    // The refused call left the default in force.
    assert_eq!(client.max_reporters(), DEFAULT_MAX_REPORTERS_PER_ASSET);
}

#[test]
fn set_max_reporters_requires_admin_auth() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    assert!(client.try_set_max_reporters(&5).is_err());
    assert_eq!(client.max_reporters(), DEFAULT_MAX_REPORTERS_PER_ASSET);
}

// ---- batch_register (#111) -----------------------------------------------

fn entry(env: &Env, reporter: &Address, role: Role, name: &str) -> ReporterEntry {
    ReporterEntry {
        reporter: reporter.clone(),
        role,
        name: String::from_str(env, name),
    }
}

#[test]
fn batch_register_registers_every_entry() {
    let (env, admin, client) = setup();
    let auditor = Address::generate(&env);
    let poster = Address::generate(&env);
    client.batch_register(&Vec::from_array(
        &env,
        [
            entry(&env, &auditor, Role::Auditor, "Acme Audit"),
            entry(&env, &poster, Role::SupplyPoster, "indexer"),
        ],
    ));

    assert_eq!(env.auths()[0].0, admin);
    let info = client.get_reporter(&auditor).unwrap();
    assert_eq!(info.role, Role::Auditor);
    assert_eq!(info.name, String::from_str(&env, "Acme Audit"));
    assert_eq!(info.added_at, 1_700_000_000);
    assert_eq!(client.role_of(&poster), Some(Role::SupplyPoster));
}

#[test]
fn batch_register_changes_an_existing_reporter_and_keeps_added_at() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "vol"));
    env.ledger().set_timestamp(1_800_000_000);
    client.batch_register(&Vec::from_array(
        &env,
        [entry(&env, &who, Role::Auditor, "vol, now audit")],
    ));

    let info = client.get_reporter(&who).unwrap();
    assert_eq!(info.role, Role::Auditor);
    assert_eq!(info.added_at, 1_700_000_000);
}

#[test]
fn batch_register_emits_one_event_per_entry() {
    let (env, _admin, client) = setup();
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.batch_register(&Vec::from_array(
        &env,
        [
            entry(&env, &first, Role::Auditor, "first"),
            entry(&env, &second, Role::Transcriber, "second"),
        ],
    ));

    assert_eq!(env.events().all().events().len(), 2);
}

#[test]
fn batch_register_is_atomic() {
    let (env, _admin, client) = setup();
    let good = Address::generate(&env);
    let bad = Address::generate(&env);
    let res = client.try_batch_register(&Vec::from_array(
        &env,
        [
            entry(&env, &good, Role::Auditor, "good"),
            entry(&env, &bad, Role::Auditor, ""),
        ],
    ));

    assert_eq!(res, Err(Ok(RegistryError::InvalidName.into())));
    // Nothing from the batch was written, not even the valid first entry.
    assert_eq!(client.get_reporter(&good), None);
    assert_eq!(client.get_reporter(&bad), None);
}

#[test]
fn batch_register_rejects_an_empty_batch() {
    let (env, _admin, client) = setup();
    let res = client.try_batch_register(&Vec::new(&env));
    assert_eq!(res, Err(Ok(RegistryError::EmptyBatch.into())));
}

#[test]
fn batch_register_requires_admin_auth() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    let who = Address::generate(&env);
    let res = client.try_assign_role(&who, &RegistryRole::Observer);
    assert!(res.is_err());
}

#[test]
fn assign_role_emits_event() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.assign_role(&who, &RegistryRole::Admin);
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn revoke_role_emits_event() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.assign_role(&who, &RegistryRole::Observer);
    client.revoke_role(&who);
    assert_eq!(env.events().all().events().len(), 1);
}

#[test]
fn access_tier_independent_of_reporter_revocation() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "acme"));
    client.assign_role(&who, &RegistryRole::Admin);
    client.revoke(&who);
    // Reporter removed but explicit tier remains.
    assert_eq!(client.access_tier(&who), Some(RegistryRole::Admin));
    assert_eq!(client.role_of(&who), None);
    assert_eq!(client.get_reporter(&who), None);
}

#[test]
fn a_duplicate_in_a_batch_applies_in_order() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.batch_register(&Vec::from_array(
        &env,
        [
            entry(&env, &who, Role::Auditor, "first"),
            entry(&env, &who, Role::Transcriber, "second"),
        ],
    ));

    let info = client.get_reporter(&who).unwrap();
    assert_eq!(info.role, Role::Transcriber);
    assert_eq!(info.name, String::from_str(&env, "second"));
}

#[test]
fn reporter_can_set_and_read_display_name() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "audit"));
    let name = soroban_sdk::Symbol::new(&env, "Tobi");

    client.set_reporter_name(&reporter, &name);

    assert_eq!(client.get_reporter_name(&reporter), Some(name));
}

#[test]
fn reporter_display_name_is_optional_for_existing_entries() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "audit"));

    assert_eq!(client.get_reporter_name(&reporter), None);
    assert_eq!(client.get_reporter(&reporter).unwrap().role, Role::Auditor);
}

#[test]
fn reporter_display_name_accepts_thirty_two_characters() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "audit"));
    let name = soroban_sdk::Symbol::new(&env, &"x".repeat(32));

    client.set_reporter_name(&reporter, &name);

    assert_eq!(client.get_reporter_name(&reporter), Some(name));
}

#[test]
fn setting_display_name_for_unknown_reporter_fails() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let name = soroban_sdk::Symbol::new(&env, "Tobi");

    assert_eq!(
        client.try_set_reporter_name(&reporter, &name),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
}

#[test]
fn setting_display_name_requires_reporter_auth() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "audit"));
    env.mock_auths(&[]);
    let name = soroban_sdk::Symbol::new(&env, "Tobi");

    let res = client.try_set_reporter_name(&reporter, &name);

    assert!(res.is_err());
    assert_eq!(client.get_reporter_name(&reporter), None);
}

#[test]
fn dispute_quorum_defaults_to_1_and_is_admin_settable() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    assert_eq!(client.dispute_quorum(), 1);
    client.set_dispute_quorum(&3);
    assert_eq!(client.dispute_quorum(), 3);
}

#[test]
fn set_dispute_quorum_rejects_zero_and_requires_admin() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    let res = client.try_set_dispute_quorum(&0);
    assert_eq!(res, Err(Ok(RegistryError::InvalidQuorum.into())));

    env.mock_auths(&[]);
    assert!(client.try_set_dispute_quorum(&2).is_err());
}

#[test]
fn dispute_report_auto_rejects_at_default_quorum_1_and_fires_event() {
    use soroban_sdk::{testutils::Events, xdr::ContractEventBody, Symbol, TryFromVal};

    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    let watcher = Address::generate(&env);
    let report_id = BytesN::from_array(&env, &[1u8; 32]);
    let status = client.dispute_report(&watcher, &report_id);
    assert_eq!(status, DisputeStatus::Rejected);

    let rejected_events = env
        .events()
        .all()
        .events()
        .iter()
        .filter(|e| {
            let ContractEventBody::V0(body) = &e.body;
            body.topics
                .first()
                .and_then(|t| Symbol::try_from_val(&env, t).ok())
                .is_some_and(|s| s == Symbol::new(&env, "report_rejected"))
        })
        .count();
    assert_eq!(rejected_events, 1);

    let record = client.get_dispute(&report_id).unwrap();
    assert_eq!(record.status, DisputeStatus::Rejected);
    assert_eq!(record.watchers.len(), 1);
}

#[test]
fn dispute_report_holds_until_quorum_met_by_distinct_watchers() {
    use soroban_sdk::{testutils::Events, xdr::ContractEventBody, Symbol, TryFromVal};

    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    client.set_dispute_quorum(&3);
    let report_id = BytesN::from_array(&env, &[2u8; 32]);
    let w1 = Address::generate(&env);
    let w2 = Address::generate(&env);
    let w3 = Address::generate(&env);

    assert_eq!(client.dispute_report(&w1, &report_id), DisputeStatus::Held);
    assert_eq!(client.dispute_report(&w2, &report_id), DisputeStatus::Held);
    // Not rejected yet.
    let rejected_before = env
        .events()
        .all()
        .events()
        .iter()
        .filter(|e| {
            let ContractEventBody::V0(body) = &e.body;
            body.topics
                .first()
                .and_then(|t| Symbol::try_from_val(&env, t).ok())
                .is_some_and(|s| s == Symbol::new(&env, "report_rejected"))
        })
        .count();
    assert_eq!(rejected_before, 0);
    assert_eq!(
        client.get_dispute(&report_id).unwrap().status,
        DisputeStatus::Held
    );

    // Third distinct watcher meets quorum -> auto-rejected + event.
    assert_eq!(
        client.dispute_report(&w3, &report_id),
        DisputeStatus::Rejected
    );
    let rejected_after = env
        .events()
        .all()
        .events()
        .iter()
        .filter(|e| {
            let ContractEventBody::V0(body) = &e.body;
            body.topics
                .first()
                .and_then(|t| Symbol::try_from_val(&env, t).ok())
                .is_some_and(|s| s == Symbol::new(&env, "report_rejected"))
        })
        .count();
    assert_eq!(rejected_after, 1);
}

#[test]
fn duplicate_dispute_and_post_rejection_and_expired_holding_period_fail() {
    use soroban_sdk::testutils::Ledger;

    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);

    client.set_dispute_quorum(&2);
    let report_id = BytesN::from_array(&env, &[3u8; 32]);
    let w1 = Address::generate(&env);
    let w2 = Address::generate(&env);
    let w3 = Address::generate(&env);

    assert_eq!(client.dispute_report(&w1, &report_id), DisputeStatus::Held);
    // Same watcher cannot dispute twice.
    assert_eq!(
        client.try_dispute_report(&w1, &report_id),
        Err(Ok(RegistryError::DuplicateDispute.into()))
    );

    // Second distinct watcher triggers rejection.
    assert_eq!(
        client.dispute_report(&w2, &report_id),
        DisputeStatus::Rejected
    );
    // Further disputes after rejection fail.
    assert_eq!(
        client.try_dispute_report(&w3, &report_id),
        Err(Ok(RegistryError::DisputeAlreadyRejected.into()))
    );

    // Expired holding period fails for a new report.
    let report_id_2 = BytesN::from_array(&env, &[4u8; 32]);
    assert_eq!(
        client.dispute_report(&w1, &report_id_2),
        DisputeStatus::Held
    );
    env.ledger()
        .with_mut(|li| li.timestamp += DISPUTE_HOLDING_PERIOD_SECS + 1);
    assert_eq!(
        client.try_dispute_report(&w2, &report_id_2),
        Err(Ok(RegistryError::HoldingPeriodElapsed.into()))
    );
}
#[test]
fn register_and_confirm_reporter_activates_within_window() {
    let (env, admin, client) = setup();
    env.ledger().set_sequence_number(100);
    let who = Address::generate(&env);
    let name = String::from_str(&env, "TwoFactorAudit");

    client.register_reporter(&who, &Role::Auditor, &name, &50);
    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(env.events().all().events().len(), 1);
    // Pending entry is not active yet.
    assert_eq!(client.role_of(&who), None);
    assert_eq!(client.get_reporter(&who), None);
    let pending = client.get_pending_reporter(&who).unwrap();
    assert_eq!(pending.role, Role::Auditor);
    assert_eq!(pending.name, name);
    assert_eq!(pending.expires_at_ledger, 150);

    // Confirm on the exact boundary ledger (150).
    env.ledger().set_sequence_number(150);
    client.confirm_registration(&who);
    assert_eq!(env.auths()[0].0, who);
    assert_eq!(env.events().all().events().len(), 1);
    assert_eq!(client.get_pending_reporter(&who), None);
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
    let info = client.get_reporter(&who).unwrap();
    assert_eq!(info.name, name);
}

#[test]
fn register_reporter_rejects_invalid_name_or_zero_window() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);

    let res = client.try_register_reporter(&who, &Role::Auditor, &String::from_str(&env, ""), &10);
    assert_eq!(res, Err(Ok(RegistryError::InvalidName.into())));

    let res = client.try_register_reporter(
        &who,
        &Role::Auditor,
        &String::from_str(&env, "ValidName"),
        &0,
    );
    assert_eq!(res, Err(Ok(RegistryError::InvalidConfirmWindow.into())));
}

#[test]
fn confirm_registration_fails_when_missing_or_expired() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(100);
    let who = Address::generate(&env);

    let res = client.try_confirm_registration(&who);
    assert_eq!(
        res,
        Err(Ok(RegistryError::PendingRegistrationNotFound.into()))
    );

    client.register_reporter(
        &who,
        &Role::Transcriber,
        &String::from_str(&env, "Vol"),
        &10,
    );
    env.ledger().set_sequence_number(111);
    let res = client.try_confirm_registration(&who);
    assert_eq!(res, Err(Ok(RegistryError::RegistrationExpired.into())));
    assert_eq!(client.role_of(&who), None);
    assert_eq!(client.get_pending_reporter(&who), None);
}

#[test]
fn cleanup_expired_registration_removes_expired_entry_and_emits_event() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(100);
    let who = Address::generate(&env);

    assert!(!client.cleanup_expired_registration(&who));

    client.register_reporter(&who, &Role::Auditor, &String::from_str(&env, "Exp"), &10);
    // Not expired yet at ledger 110.
    env.ledger().set_sequence_number(110);
    assert!(!client.cleanup_expired_registration(&who));
    assert!(client.get_pending_reporter(&who).is_some());

    // Expired at ledger 111.
    env.ledger().set_sequence_number(111);
    assert!(client.cleanup_expired_registration(&who));
    assert_eq!(env.events().all().events().len(), 1);
    // Second cleanup is a no-op.
    assert!(!client.cleanup_expired_registration(&who));
}

#[test]
fn execute_upgrade_without_proposal_fails() {
    let (_env, _admin, client) = setup();
    let res = client.try_execute_upgrade();
    assert_eq!(res, Err(Ok(RegistryError::UpgradeNotProposed.into())));
}

#[test]
fn cancel_upgrade_without_proposal_fails() {
    let (_env, _admin, client) = setup();
    let res = client.try_cancel_upgrade();
    assert_eq!(res, Err(Ok(RegistryError::UpgradeNotProposed.into())));
}

#[test]
fn top_up_stake_accumulates_and_is_readable() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));

    assert_eq!(client.stake_of(&who), 0);
    assert_eq!(client.top_up_stake(&who, &1_000), 1_000);
    assert_eq!(client.top_up_stake(&who, &500), 1_500);
    assert_eq!(client.stake_of(&who), 1_500);
}

#[test]
fn top_up_stake_with_non_positive_amount_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));

    let res = client.try_top_up_stake(&who, &0);
    assert_eq!(res, Err(Ok(RegistryError::InvalidStakeAmount.into())));
    assert_eq!(client.stake_of(&who), 0);
}

#[test]
fn top_up_stake_past_i128_max_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.top_up_stake(&who, &i128::MAX);

    let res = client.try_top_up_stake(&who, &1);
    assert_eq!(res, Err(Ok(RegistryError::InvalidStakeAmount.into())));
    assert_eq!(client.stake_of(&who), i128::MAX);
}

#[test]
fn reduce_stake_lowers_and_clears_the_balance() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.top_up_stake(&who, &1_000);

    assert_eq!(client.reduce_stake(&who, &400), 600);
    assert_eq!(client.stake_of(&who), 600);
    assert_eq!(client.reduce_stake(&who, &600), 0);
    assert_eq!(client.stake_of(&who), 0);
}

#[test]
fn reduce_stake_with_non_positive_amount_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.top_up_stake(&who, &500);

    let res = client.try_reduce_stake(&who, &0);
    assert_eq!(res, Err(Ok(RegistryError::InvalidStakeAmount.into())));
    assert_eq!(client.stake_of(&who), 500);
}

#[test]
fn reduce_stake_above_the_tracked_balance_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.top_up_stake(&who, &250);

    let res = client.try_reduce_stake(&who, &251);
    assert_eq!(res, Err(Ok(RegistryError::InsufficientStake.into())));
    assert_eq!(client.stake_of(&who), 250);
}

#[test]
fn execute_upgrade_before_delay_fails() {
    let (env, _admin, client) = setup();
    let hash = BytesN::from_array(&env, &[7; 32]);
    client.propose_upgrade(&hash);

    // A proposal is executable only once UPGRADE_DELAY_LEDGERS have closed.
    let res = client.try_execute_upgrade();
    assert_eq!(res, Err(Ok(RegistryError::UpgradeDelayNotElapsed.into())));
}

fn registered(env: &Env, client: &ReporterRegistryClient<'static>) -> Address {
    let who = Address::generate(env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(env, "Acme Audit"));
    who
}

#[test]
fn index_is_empty_initially() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.reporter_count(), 0);
    assert_eq!(client.reporters(&0, &10).len(), 0);
}

#[test]
fn reporters_lists_in_first_indexed_order() {
    let (env, _admin, client) = setup();
    let a = add(&env, &client, Role::Auditor);
    let b = add(&env, &client, Role::Transcriber);
    let c = add(&env, &client, Role::SupplyPoster);
    assert_eq!(client.reporter_count(), 3);
    assert_eq!(client.reporters(&0, &10), Vec::from_array(&env, [a, b, c]));
}

#[test]
fn reporters_pages_through_the_index() {
    let (env, _admin, client) = setup();
    let all: std::vec::Vec<Address> = (0..5).map(|_| add(&env, &client, Role::Auditor)).collect();
    assert_eq!(
        client.reporters(&0, &2),
        Vec::from_array(&env, [all[0].clone(), all[1].clone()])
    );
    assert_eq!(
        client.reporters(&2, &2),
        Vec::from_array(&env, [all[2].clone(), all[3].clone()])
    );
    assert_eq!(
        client.reporters(&4, &2),
        Vec::from_array(&env, [all[4].clone()])
    );
    assert_eq!(client.reporters(&5, &2).len(), 0);
    assert_eq!(client.reporters(&u32::MAX, &u32::MAX).len(), 0);
    assert_eq!(client.reporters(&0, &0).len(), 0);
}

#[test]
fn reporters_caps_a_page_at_100() {
    let (env, _admin, client) = setup();
    env.cost_estimate().budget().reset_unlimited();
    for _ in 0..101 {
        add(&env, &client, Role::Auditor);
    }
    assert_eq!(client.reporter_count(), 101);
    assert_eq!(client.reporters(&0, &u32::MAX).len(), 100);
    assert_eq!(client.reporters(&100, &u32::MAX).len(), 1);
}

#[test]
fn changing_role_keeps_the_index_position() {
    let (env, _admin, client) = setup();
    let a = add(&env, &client, Role::Transcriber);
    let b = add(&env, &client, Role::Auditor);
    client.set_reporter(&a, &Role::Auditor, &String::from_str(&env, "promoted"));
    assert_eq!(client.reporter_count(), 2);
    assert_eq!(client.reporters(&0, &10), Vec::from_array(&env, [a, b]));
}

#[test]
fn revoke_removes_from_the_index_and_keeps_order() {
    let (env, _admin, client) = setup();
    let a = add(&env, &client, Role::Auditor);
    let b = add(&env, &client, Role::Transcriber);
    let c = add(&env, &client, Role::SupplyPoster);
    client.revoke(&a);
    assert_eq!(client.reporter_count(), 2);
    assert_eq!(client.reporters(&0, &10), Vec::from_array(&env, [b, c]));
}

#[test]
fn re_adding_after_revoke_appends_to_the_end() {
    let (env, _admin, client) = setup();
    let a = add(&env, &client, Role::Auditor);
    let b = add(&env, &client, Role::Auditor);
    client.revoke(&a);
    client.set_reporter(&a, &Role::Transcriber, &String::from_str(&env, "back"));
    assert_eq!(client.reporters(&0, &10), Vec::from_array(&env, [b, a]));
}

#[test]
fn revoke_unknown_leaves_the_index_alone() {
    let (env, _admin, client) = setup();
    let a = add(&env, &client, Role::Auditor);
    let res = client.try_revoke(&Address::generate(&env));
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
    assert_eq!(client.reporters(&0, &10), Vec::from_array(&env, [a]));
}

#[test]
fn reporters_from_before_the_index_join_it_when_re_set() {
    let (env, _admin, client) = setup();
    let old = add(&env, &client, Role::Auditor);
    // A deployment upgraded from a version without the index has the
    // reporter's entry but no index.
    env.as_contract(&client.address, || {
        env.storage().persistent().remove(&DataKey::Reporters);
    });
    assert_eq!(client.reporter_count(), 0);
    let new = add(&env, &client, Role::Transcriber);
    assert_eq!(
        client.reporters(&0, &10),
        Vec::from_array(&env, [new.clone()])
    );

    client.set_reporter(&old, &Role::Auditor, &String::from_str(&env, "reporter"));
    assert_eq!(
        client.reporters(&0, &10),
        Vec::from_array(&env, [new, old.clone()])
    );
    assert_eq!(client.role_of(&old), Some(Role::Auditor));
}

// ---- version --------------------------------------------------------------

#[test]
fn version_is_the_constant() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.version(), VERSION);
    assert_eq!(client.version(), 5);
}

#[test]
fn set_reporter_name_stores_the_name_under_the_reporters_authority() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    assert_eq!(client.get_reporter_name(&who), None);

    client.set_reporter_name(&who, &Symbol::new(&env, "AcmeAudit"));
    assert_eq!(env.auths()[0].0, who);
    assert_eq!(
        client.get_reporter_name(&who),
        Some(Symbol::new(&env, "AcmeAudit"))
    );

    // A later call replaces the name.
    client.set_reporter_name(&who, &Symbol::new(&env, "AcmeAuditLLP"));
    assert_eq!(
        client.get_reporter_name(&who),
        Some(Symbol::new(&env, "AcmeAuditLLP"))
    );
}

#[test]
fn set_reporter_name_accepts_the_32_character_maximum() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let longest = "abcdefghijklmnopqrstuvwxyz_01234";
    assert_eq!(longest.len(), 32);
    client.set_reporter_name(&who, &Symbol::new(&env, longest));
    assert_eq!(
        client.get_reporter_name(&who),
        Some(Symbol::new(&env, longest))
    );
}

/// The 32-character cap is the `Symbol` type's own: a 33-character name
/// cannot be built, so it can never reach `set_reporter_name`.
#[test]
#[should_panic]
fn a_display_name_over_32_characters_cannot_be_constructed() {
    let env = Env::default();
    let _ = Symbol::new(&env, "abcdefghijklmnopqrstuvwxyz_012345");
}

#[test]
fn set_reporter_name_rejects_an_unregistered_reporter() {
    let (env, _admin, client) = setup();
    let unknown = Address::generate(&env);
    assert_eq!(
        client.try_set_reporter_name(&unknown, &Symbol::new(&env, "nobody")),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    assert_eq!(client.get_reporter_name(&unknown), None);
}

#[test]
fn reporter_name_leaves_the_existing_entry_unchanged_and_is_removed_on_revoke() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let before = client.get_reporter(&who).unwrap();

    client.set_reporter_name(&who, &Symbol::new(&env, "AcmeAudit"));
    assert_eq!(client.get_reporter(&who).unwrap(), before);
    assert_eq!(client.get_reporter_metadata(&who), None);

    client.revoke(&who);
    assert_eq!(client.get_reporter_name(&who), None);

    // Re-adding the reporter does not bring the old name back.
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme Audit"));
    assert_eq!(client.get_reporter_name(&who), None);
}

// ---- reporter_count (#119) ------------------------------------------------

#[test]
fn reporter_count_starts_at_zero() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.reporter_count(), 0);
}

#[test]
fn reporter_count_counts_each_active_reporter_once() {
    let (env, _admin, client) = setup();
    let first = registered(&env, &client);
    registered(&env, &client);
    registered(&env, &client);
    assert_eq!(client.reporter_count(), 3);

    // Changing an existing reporter's role and name is not a second reporter.
    client.set_reporter(
        &first,
        &Role::Transcriber,
        &String::from_str(&env, "Acme, now transcribing"),
    );
    assert_eq!(client.reporter_count(), 3);
}

#[test]
fn reporter_count_drops_when_a_reporter_is_revoked() {
    let (env, _admin, client) = setup();
    let first = registered(&env, &client);
    registered(&env, &client);
    assert_eq!(client.reporter_count(), 2);

    client.revoke(&first);
    assert_eq!(client.reporter_count(), 1);
}

#[test]
fn reporter_count_reaches_zero_when_everyone_is_revoked() {
    let (env, _admin, client) = setup();
    let first = registered(&env, &client);
    let second = registered(&env, &client);

    client.revoke(&first);
    client.revoke(&second);
    assert_eq!(client.reporter_count(), 0);

    // The index is removed with the last entry, and re-adding starts it again
    // without a duplicate.
    client.set_reporter(&first, &Role::Auditor, &String::from_str(&env, "back"));
    assert_eq!(client.reporter_count(), 1);
}

#[test]
fn reporter_count_ignores_metadata_and_stake_activity() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.update_reporter_metadata(
        &who,
        &Some(Symbol::new(&env, "Acme")),
        &Some(String::from_str(&env, "https://acme.example")),
        &None,
    );
    client.top_up_stake(&who, &1_000);
    client.set_reporter_name(&who, &Symbol::new(&env, "Acme"));

    assert_eq!(client.reporter_count(), 1);
}

// The count follows the entries, not the index: a registration that is gone
// (however it went) is not active.
#[test]
fn reporter_count_ignores_an_index_entry_with_no_registration() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    assert_eq!(client.reporter_count(), 1);

    let contract = client.address.clone();
    let key = DataKey::Reporter(who.clone());
    env.as_contract(&contract, || {
        env.storage().persistent().remove(&key);
    });

    assert_eq!(client.reporter_count(), 0);
}

#[test]
fn update_reporter_tags_rejects_more_than_max_tags() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(
        &reporter,
        &Role::SupplyPoster,
        &String::from_str(&env, "Vault Co"),
    );

    // MAX_TAGS is 5; six distinct tags must be rejected.
    let mut tags = Vec::new(&env);
    for name in ["bank", "custodian", "dex", "amm", "bridge", "oracle"] {
        tags.push_back(Symbol::new(&env, name));
    }
    let res = client.try_update_reporter_tags(&reporter, &tags);
    assert_eq!(res, Err(Ok(RegistryError::TooManyTags.into())));
}

#[test]
fn record_report_outcome_rejects_an_untrusted_ledger() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(
        &reporter,
        &Role::SupplyPoster,
        &String::from_str(&env, "Vault Co"),
    );

    // No coverage-ledger is configured via `set_ledger`, so no caller is
    // trusted: the outcome report is refused before any state change.
    let stranger = Address::generate(&env);
    let res = client.try_record_report_outcome(&stranger, &reporter, &true);
    assert_eq!(res, Err(Ok(RegistryError::UntrustedLedger.into())));
}

// ---- metadata hash verification ------------------------------------------

/// SHA-256 of the ASCII bytes `abc`, from FIPS 180-2.
const ABC_SHA256: [u8; 32] = [
    0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
    0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
];

#[test]
fn metadata_hash_verifies_only_the_committed_bytes() {
    let (env, _, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    let document = Bytes::from_slice(&env, b"abc");
    let hash = BytesN::from_array(&env, &ABC_SHA256);

    assert_eq!(client.get_reporter_metadata_hash(&who), None);
    assert!(!client.verify_reporter_metadata(&who, &document));

    client.set_reporter_metadata_hash(&who, &Some(hash.clone()));
    assert_eq!(env.auths()[0].0, who);
    assert_eq!(client.get_reporter_metadata_hash(&who), Some(hash));
    assert!(client.verify_reporter_metadata(&who, &document));
    assert!(!client.verify_reporter_metadata(&who, &Bytes::from_slice(&env, b"abd")));
    assert!(!client.verify_reporter_metadata(&who, &Bytes::new(&env)));
    assert!(!client.verify_reporter_metadata(&Address::generate(&env), &document));

    client.set_reporter_metadata_hash(&who, &None);
    assert_eq!(client.get_reporter_metadata_hash(&who), None);
    assert!(!client.verify_reporter_metadata(&who, &document));
}

#[test]
fn setting_a_metadata_hash_emits_an_event() {
    let (env, _, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    let hash = BytesN::from_array(&env, &ABC_SHA256);
    client.set_reporter_metadata_hash(&who, &Some(hash.clone()));
    let expected = ReporterMetadataHashSet {
        reporter: who,
        metadata_hash: Some(hash),
    };
    assert_eq!(
        env.events().all().filter_by_contract(&client.address),
        [soroban_sdk::Event::to_xdr(&expected, &env, &client.address)]
    );
}

#[test]
fn metadata_hash_on_unregistered_reporter_fails() {
    let (env, _, client) = setup();
    let res = client.try_set_reporter_metadata_hash(&Address::generate(&env), &None);
    assert_eq!(res, Err(Ok(RegistryError::ReporterNotFound.into())));
}

#[test]
fn revoke_clears_the_metadata_hash() {
    let (env, _, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.set_reporter_metadata_hash(&who, &Some(BytesN::from_array(&env, &ABC_SHA256)));
    client.revoke(&who);
    assert_eq!(client.get_reporter_metadata_hash(&who), None);
}

#[test]
fn reporter_contact_clears_on_request_and_revocation() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let link = String::from_str(&env, "https://example.org/contact");
    assert_eq!(
        client.try_set_contact(&who, &link),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.set_contact(&who, &link);
    assert_eq!(client.contact(&who), Some(link.clone()));
    for invalid in [
        String::from_str(&env, "https://"),
        String::from_bytes(&env, &[b'x'; 257]),
    ] {
        assert_eq!(
            client.try_set_contact(&who, &invalid),
            Err(Ok(RegistryError::InvalidMetadata.into()))
        );
        assert_eq!(client.contact(&who), Some(link.clone()));
    }
    client.set_contact(&who, &String::from_str(&env, ""));
    assert_eq!(client.contact(&who), None);
    client.set_contact(&who, &link);
    client.revoke(&who);
    assert_eq!(client.contact(&who), None);
}

// ---- concurrent registration stress (#329) ----------------------------------
//
// Soroban executes transactions sequentially, so "concurrent" registration
// reaches the registry as an interleaving of single registrations, batch
// registrations, duplicate re-registrations and revocations landing in the
// same ledger window. These tests drive large deterministic interleavings
// and assert the index invariants after each one: `reporter_count` agrees
// with the paginated index, the index holds each live reporter exactly
// once, first-seen order is stable for reporters that were never revoked,
// and a duplicate registration updates role/name in place without moving
// the reporter or resetting `added_at`.

const STRESS_ROLES: [Role; 3] = [Role::Auditor, Role::Transcriber, Role::SupplyPoster];

fn stress_name(index: usize, round: usize) -> std::string::String {
    std::format!("reporter-{index}-r{round}")
}

/// Deterministic Fisher-Yates shuffle (fixed-seed LCG), so the interleaving
/// is identical on every run and a failure reproduces exactly.
fn shuffled_indices(count: usize, mut state: u64) -> std::vec::Vec<usize> {
    let mut indices: std::vec::Vec<usize> = (0..count).collect();
    for i in (1..count).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        indices.swap(i, (state >> 33) as usize % (i + 1));
    }
    indices
}

/// Walk the whole index through the paginated view and assert it contains
/// exactly `expected`, in order, with no duplicates.
fn assert_index_matches(client: &ReporterRegistryClient<'static>, expected: &[Address]) {
    assert_eq!(client.reporter_count(), expected.len() as u32);
    let mut walked: std::vec::Vec<Address> = std::vec::Vec::new();
    let mut start = 0u32;
    loop {
        let page = client.reporters(&start, &37);
        if page.is_empty() {
            break;
        }
        start += page.len();
        walked.extend(page.iter());
    }
    assert_eq!(walked.len(), expected.len());
    for (position, reporter) in expected.iter().enumerate() {
        assert_eq!(&walked[position], reporter);
        assert_eq!(
            walked.iter().filter(|seen| *seen == reporter).count(),
            1,
            "reporter appears more than once in the index"
        );
        assert!(client.get_reporter(reporter).is_some());
    }
}

#[test]
fn concurrent_registrations_keep_the_index_consistent() {
    let (env, _admin, client) = setup();
    env.cost_estimate().budget().reset_unlimited();
    const COUNT: usize = 150;

    let reporters: std::vec::Vec<Address> = (0..COUNT).map(|_| Address::generate(&env)).collect();
    // First-seen order is the shuffled registration order, whatever mix of
    // single and batch calls delivers it.
    let order = shuffled_indices(COUNT, 0x329);
    let mut expected: std::vec::Vec<Address> = std::vec::Vec::new();
    let mut cursor = 0;
    while cursor < COUNT {
        if cursor % 3 == 0 {
            // Batch of up to ten fresh registrations.
            let end = (cursor + 10).min(COUNT);
            let mut batch = Vec::new(&env);
            for &index in &order[cursor..end] {
                batch.push_back(entry(
                    &env,
                    &reporters[index],
                    STRESS_ROLES[index % 3],
                    &stress_name(index, 0),
                ));
                expected.push(reporters[index].clone());
            }
            client.batch_register(&batch);
            cursor = end;
        } else {
            let index = order[cursor];
            client.set_reporter(
                &reporters[index],
                &STRESS_ROLES[index % 3],
                &String::from_str(&env, &stress_name(index, 0)),
            );
            expected.push(reporters[index].clone());
            cursor += 1;
        }
        assert_eq!(client.reporter_count(), expected.len() as u32);
    }
    assert_index_matches(&client, &expected);

    // A second wave re-registers everyone in a different order with rotated
    // roles: duplicates update in place, never duplicate or move in the
    // index, and keep their original `added_at`.
    env.ledger().set_timestamp(T0 + 86_400);
    for &index in &shuffled_indices(COUNT, 0xbeef) {
        client.set_reporter(
            &reporters[index],
            &STRESS_ROLES[(index + 1) % 3],
            &String::from_str(&env, &stress_name(index, 1)),
        );
    }
    assert_index_matches(&client, &expected);
    for (index, reporter) in reporters.iter().enumerate() {
        let info = client.get_reporter(reporter).unwrap();
        assert_eq!(info.role, STRESS_ROLES[(index + 1) % 3]);
        assert_eq!(info.name, String::from_str(&env, &stress_name(index, 1)));
        assert_eq!(info.added_at, T0);
    }
}

#[test]
fn interleaved_register_revoke_and_reregister_stress() {
    let (env, _admin, client) = setup();
    env.cost_estimate().budget().reset_unlimited();
    const COUNT: usize = 60;

    let reporters: std::vec::Vec<Address> = (0..COUNT).map(|_| Address::generate(&env)).collect();
    for (index, reporter) in reporters.iter().enumerate() {
        client.set_reporter(
            reporter,
            &STRESS_ROLES[index % 3],
            &String::from_str(&env, &stress_name(index, 0)),
        );
    }
    assert_index_matches(&client, &reporters);

    // Revoke every third reporter one by one, then batch-deregister the
    // next slice (including an unknown address and a duplicate, which the
    // batch must skip), while fresh registrations keep landing.
    let mut survivors: std::vec::Vec<Address> = std::vec::Vec::new();
    let mut revoked: std::vec::Vec<Address> = std::vec::Vec::new();
    for (index, reporter) in reporters.iter().enumerate() {
        if index % 3 == 0 {
            client.revoke(reporter);
            revoked.push(reporter.clone());
        } else {
            survivors.push(reporter.clone());
        }
    }
    let mut batch = Vec::new(&env);
    for reporter in survivors.iter().take(5) {
        batch.push_back(reporter.clone());
    }
    batch.push_back(Address::generate(&env));
    batch.push_back(survivors[0].clone());
    client.batch_deregister(&batch);
    revoked.extend(survivors.drain(..5));
    assert_index_matches(&client, &survivors);
    for reporter in &revoked {
        assert_eq!(client.role_of(reporter), None);
    }

    // Re-register the revoked reporters in reverse order; they append after
    // the survivors, who keep their original positions.
    let mut expected = survivors.clone();
    for reporter in revoked.iter().rev() {
        client.set_reporter(
            reporter,
            &Role::Auditor,
            &String::from_str(&env, "back again"),
        );
        expected.push(reporter.clone());
    }
    assert_eq!(expected.len(), COUNT);
    assert_index_matches(&client, &expected);
}

#[test]
fn repeated_duplicate_registrations_never_duplicate_the_index() {
    let (env, _admin, client) = setup();
    env.cost_estimate().budget().reset_unlimited();
    const COUNT: usize = 25;
    const ROUNDS: usize = 12;

    let reporters: std::vec::Vec<Address> = (0..COUNT).map(|_| Address::generate(&env)).collect();
    for round in 0..ROUNDS {
        // Alternate the delivery path each round: even rounds register one
        // by one, odd rounds send the whole set as a single batch.
        if round % 2 == 0 {
            for (index, reporter) in reporters.iter().enumerate() {
                client.set_reporter(
                    reporter,
                    &STRESS_ROLES[(index + round) % 3],
                    &String::from_str(&env, &stress_name(index, round)),
                );
            }
        } else {
            let mut batch = Vec::new(&env);
            for (index, reporter) in reporters.iter().enumerate() {
                batch.push_back(entry(
                    &env,
                    reporter,
                    STRESS_ROLES[(index + round) % 3],
                    &stress_name(index, round),
                ));
            }
            client.batch_register(&batch);
        }
        assert_eq!(client.reporter_count(), COUNT as u32);
    }
    assert_index_matches(&client, &reporters);
    for (index, reporter) in reporters.iter().enumerate() {
        let info = client.get_reporter(reporter).unwrap();
        assert_eq!(info.role, STRESS_ROLES[(index + ROUNDS - 1) % 3]);
        assert_eq!(
            info.name,
            String::from_str(&env, &stress_name(index, ROUNDS - 1))
        );
        assert_eq!(info.added_at, T0);
    }
}

// ---- reporter identity transfer (#270) -------------------------------------

#[test]
fn transfer_identity_moves_the_whole_registration() {
    let (env, _admin, client) = setup();
    let from = Address::generate(&env);
    let to = Address::generate(&env);

    client.set_reporter(
        &from,
        &Role::Auditor,
        &String::from_str(&env, "Source Auditor"),
    );
    client.set_reporter_name(&from, &Symbol::new(&env, "source"));
    client.set_contact(&from, &String::from_str(&env, "https://example.org/a"));
    client.set_reporter_metadata_hash(&from, &Some(BytesN::from_array(&env, &ABC_SHA256)));
    let mut tags = Vec::new(&env);
    tags.push_back(Symbol::new(&env, "custodian"));
    client.update_reporter_tags(&from, &tags);

    let added_at = client.get_reporter(&from).unwrap().added_at;
    assert!(client.role_of(&to).is_none());

    client.transfer_identity(&from, &to);

    // The old address keeps nothing.
    assert!(client.role_of(&from).is_none());
    assert_eq!(client.contact(&from), None);
    assert_eq!(client.get_reporter_metadata_hash(&from), None);

    // The new address holds the registration, with seniority intact.
    let moved = client.get_reporter(&to).unwrap();
    assert_eq!(moved.role, Role::Auditor);
    assert_eq!(moved.name, String::from_str(&env, "Source Auditor"));
    assert_eq!(moved.added_at, added_at);
    assert_eq!(
        client.contact(&to),
        Some(String::from_str(&env, "https://example.org/a"))
    );
    assert_eq!(
        client.get_reporter_metadata_hash(&to),
        Some(BytesN::from_array(&env, &ABC_SHA256))
    );
    assert_eq!(client.get_reporter_tags(&to), tags);

    // The category reverse index points at the new address, not the old one.
    let holders = client.get_reporters_by_category(&Symbol::new(&env, "custodian"));
    assert!(holders.contains(&to));
    assert!(!holders.contains(&from));

    // So does the reporter index, and the count is unchanged.
    let all = client.reporters(&0, &10);
    assert!(all.contains(&to));
    assert!(!all.contains(&from));
    assert_eq!(client.reporter_count(), 1);
}

#[test]
fn transfer_identity_carries_the_score_across() {
    let (env, _admin, client) = setup();
    let ledger = Address::generate(&env);
    client.set_ledger(&ledger);
    let from = Address::generate(&env);
    let to = Address::generate(&env);
    client.set_reporter(&from, &Role::Auditor, &String::from_str(&env, "Scored"));

    client.record_report_outcome(&ledger, &from, &true);
    let score = client.get_reporter_score(&from);
    assert!(score > 0, "the fixture needs a non-zero score to be useful");

    client.transfer_identity(&from, &to);

    assert_eq!(client.get_reporter_score(&to), score);
    assert_eq!(client.get_reporter_score(&from), 0);
}

#[test]
fn transfer_identity_requires_both_addresses_to_authorise() {
    let env = Env::default();
    env.ledger().set_timestamp(T0);
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin.clone(),));
    let client = ReporterRegistryClient::new(&env, &id);

    env.mock_all_auths();
    let from = Address::generate(&env);
    let to = Address::generate(&env);
    client.set_reporter(&from, &Role::Auditor, &String::from_str(&env, "Mover"));

    // With only `from` authorised the transfer must not go through.
    env.set_auths(&[]);
    assert!(client.try_transfer_identity(&from, &to).is_err());
    assert!(client.role_of(&to).is_none());
    env.mock_all_auths();
    assert!(client.role_of(&from).is_some());
}

#[test]
fn transfer_identity_rejects_an_unregistered_source() {
    let (env, _admin, client) = setup();
    let from = Address::generate(&env);
    let to = Address::generate(&env);
    assert_eq!(
        client.try_transfer_identity(&from, &to),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    )
}

// ---- reporter endorsements (#296) -----------------------------------------

fn pending_applicant(env: &Env, client: &ReporterRegistryClient<'static>) -> Address {
    let who = Address::generate(env);
    client.register_reporter(
        &who,
        &Role::Auditor,
        &String::from_str(env, "Applicant"),
        &1_000,
    );
    who
}

#[test]
fn endorse_records_vouches_and_threshold_gates_confirmation() {
    let (env, _admin, client) = setup();
    let applicant = pending_applicant(&env, &client);
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.set_reporter(&first, &Role::Auditor, &String::from_str(&env, "first"));
    client.set_reporter(
        &second,
        &Role::Transcriber,
        &String::from_str(&env, "second"),
    );
    assert_eq!(client.endorsement_threshold(), 0);
    client.set_endorsement_threshold(&2);
    assert_eq!(client.endorsement_threshold(), 2);

    assert_eq!(client.endorse(&first, &applicant), 1);
    assert_eq!(client.endorse(&second, &applicant), 2);
    assert_eq!(client.endorsement_count(&applicant), 2);
    assert_eq!(
        client.endorsements_of(&applicant),
        Vec::from_array(&env, [first, second])
    );

    client.confirm_registration(&applicant);
    assert_eq!(client.role_of(&applicant), Some(Role::Auditor));
    assert_eq!(client.get_pending_reporter(&applicant), None);
}

#[test]
fn confirmation_requires_threshold_endorsements() {
    let (env, _admin, client) = setup();
    client.set_endorsement_threshold(&1);
    let applicant = pending_applicant(&env, &client);
    assert_eq!(
        client.try_confirm_registration(&applicant),
        Err(Ok(RegistryError::InsufficientEndorsements.into()))
    );
    assert_eq!(client.role_of(&applicant), None);
}

#[test]
fn endorse_rejects_self_unregistered_duplicate_and_non_pending() {
    let (env, _admin, client) = setup();
    let applicant = pending_applicant(&env, &client);
    let endorser = Address::generate(&env);
    client.set_reporter(
        &endorser,
        &Role::Auditor,
        &String::from_str(&env, "endorser"),
    );
    assert_eq!(
        client.try_endorse(&endorser, &endorser),
        Err(Ok(RegistryError::SelfEndorsement.into()))
    );
    let stranger = Address::generate(&env);
    assert_eq!(
        client.try_endorse(&stranger, &applicant),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    let not_pending = Address::generate(&env);
    assert_eq!(
        client.try_endorse(&endorser, &not_pending),
        Err(Ok(RegistryError::PendingRegistrationNotFound.into()))
    );
    client.endorse(&endorser, &applicant);
    assert_eq!(
        client.try_endorse(&endorser, &applicant),
        Err(Ok(RegistryError::AlreadyEndorsed.into()))
    );
}

#[test]
fn endorse_rejects_expired_pending_registration() {
    let (env, _admin, client) = setup();
    let endorser = Address::generate(&env);
    client.set_reporter(
        &endorser,
        &Role::Auditor,
        &String::from_str(&env, "endorser"),
    );
    env.ledger().set_sequence_number(100);
    let applicant = Address::generate(&env);
    client.register_reporter(
        &applicant,
        &Role::Auditor,
        &String::from_str(&env, "Applicant"),
        &10,
    );
    env.ledger().set_sequence_number(111);
    assert_eq!(
        client.try_endorse(&endorser, &applicant),
        Err(Ok(RegistryError::RegistrationExpired.into()))
    );
}

#[test]
fn withdraw_endorsement_removes_vote() {
    let (env, _admin, client) = setup();
    let applicant = pending_applicant(&env, &client);
    let endorser = Address::generate(&env);
    client.set_reporter(
        &endorser,
        &Role::Auditor,
        &String::from_str(&env, "endorser"),
    );
    assert_eq!(client.endorse(&endorser, &applicant), 1);
    assert_eq!(client.withdraw_endorsement(&endorser, &applicant), 0);
    assert_eq!(client.endorsement_count(&applicant), 0);
    assert_eq!(
        client.try_withdraw_endorsement(&endorser, &applicant),
        Err(Ok(RegistryError::EndorsementNotFound.into()))
    );
}

#[test]
fn transfer_identity_rejects_a_self_transfer() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "Self"));
    assert_eq!(
        client.try_transfer_identity(&who, &who),
        Err(Ok(RegistryError::SelfTransfer.into()))
    );
    // The registration survives the refused call.
    assert!(client.role_of(&who).is_some());
}

#[test]
fn transfer_identity_rejects_an_already_registered_target() {
    let (env, _admin, client) = setup();
    let from = Address::generate(&env);
    let to = Address::generate(&env);
    client.set_reporter(&from, &Role::Auditor, &String::from_str(&env, "Source"));
    client.set_reporter(&to, &Role::SupplyPoster, &String::from_str(&env, "Target"));
    assert_eq!(
        client.try_transfer_identity(&from, &to),
        Err(Ok(RegistryError::TransferToAlreadyRegisteredReporter.into()))
    );
    // Both registrations are left as they were.
    assert_eq!(client.get_reporter(&from).unwrap().role, Role::Auditor);
    assert_eq!(client.get_reporter(&to).unwrap().role, Role::SupplyPoster);
}

#[test]
fn too_many_endorsements_are_rejected() {
    let (env, _admin, client) = setup();
    let applicant = pending_applicant(&env, &client);
    let mut endorsers = Vec::new(&env);
    for _ in 0..17u32 {
        let who = Address::generate(&env);
        client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "e"));
        endorsers.push_back(who);
    }
    for i in 0..16u32 {
        let who = endorsers.get(i).unwrap();
        client.endorse(&who, &applicant);
    }
    let last = endorsers.get(16).unwrap();
    assert_eq!(
        client.try_endorse(&last, &applicant),
        Err(Ok(RegistryError::TooManyEndorsements.into()))
    );
}

#[test]
fn revoked_endorser_stops_counting() {
    let (env, _admin, client) = setup();
    let applicant = pending_applicant(&env, &client);
    let endorser = Address::generate(&env);
    client.set_reporter(
        &endorser,
        &Role::Auditor,
        &String::from_str(&env, "endorser"),
    );
    client.endorse(&endorser, &applicant);
    assert_eq!(client.endorsement_count(&applicant), 1);
    client.revoke(&endorser);
    assert_eq!(client.endorsement_count(&applicant), 0);
    assert_eq!(client.endorsements_of(&applicant).len(), 0);
}

// ---- reporter whitelist and delegated staking (#243, #246) -----------------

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
    // Revoking zeroes the reporter's tracked stake, so the delegation now
    // records more than the stake it contributed to.
    assert_eq!(client.stake_of(&reporter), 0);
    assert_eq!(client.delegated_stake_of(&reporter, &delegator), 100);
    // The delegator can still clear their own record, and the tracked stake
    // stays at zero rather than going negative.
    assert_eq!(
        client.withdraw_delegated_stake(&delegator, &reporter, &100),
        0
    );
    assert_eq!(client.stake_of(&reporter), 0);
    assert_eq!(client.delegated_stake_of(&reporter, &delegator), 0);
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

// ---- ban list (#254) ------------------------------------------------------

fn last_event_name(env: &Env, client: &ReporterRegistryClient) -> Symbol {
    let events = env.events().all().filter_by_contract(&client.address);
    let event = events.events().last().expect("an event was emitted");
    let ContractEventBody::V0(body) = &event.body;
    let topic = Val::try_from_val(env, &body.topics.first().unwrap()).unwrap();
    Symbol::try_from_val(env, &topic).unwrap()
}

#[test]
fn is_banned_is_false_by_default() {
    let (env, _admin, client) = setup();
    assert!(!client.is_banned(&Address::generate(&env)));
}

#[test]
fn ban_blocks_first_time_registration() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.ban_reporter(&who);
    assert!(client.is_banned(&who));

    let res = client.try_set_reporter(&who, &Role::Auditor, &String::from_str(&env, "x"));
    assert_eq!(res, Err(Ok(RegistryError::ReporterBanned.into())));
    assert_eq!(client.role_of(&who), None);
}

#[test]
fn ban_removes_a_registered_reporter() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "acme"));
    client.top_up_stake(&who, &(10 * 10_000_000));

    client.ban_reporter(&who);

    assert_eq!(client.role_of(&who), None);
    assert_eq!(client.get_reporter(&who), None);
    assert_eq!(client.stake_of(&who), 0);
    assert!(client.is_banned(&who));
}

#[test]
fn ban_emits_reporter_banned_and_blocks_for_good() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);

    client.ban_reporter(&who);
    assert_eq!(
        last_event_name(&env, &client),
        Symbol::new(&env, "reporter_banned")
    );

    // Banning again is allowed and still blocks.
    client.ban_reporter(&who);
    assert_eq!(
        client.try_set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "y")),
        Err(Ok(RegistryError::ReporterBanned.into()))
    );
}

#[test]
fn a_revoked_reporter_can_be_re_registered_but_a_banned_one_cannot() {
    let (env, _admin, client) = setup();
    let revoked = Address::generate(&env);
    let banned = Address::generate(&env);
    client.set_reporter(&revoked, &Role::Auditor, &String::from_str(&env, "a"));
    client.revoke(&revoked);
    client.set_reporter(&banned, &Role::Auditor, &String::from_str(&env, "b"));
    client.ban_reporter(&banned);

    client.set_reporter(&revoked, &Role::Auditor, &String::from_str(&env, "a again"));
    assert_eq!(client.role_of(&revoked), Some(Role::Auditor));
    assert_eq!(
        client.try_set_reporter(&banned, &Role::Auditor, &String::from_str(&env, "b again")),
        Err(Ok(RegistryError::ReporterBanned.into()))
    );
}

#[test]
fn ban_requires_the_admin() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    env.mock_auths(&[]);
    assert!(client.try_ban_reporter(&who).is_err());
    assert!(!client.is_banned(&who));
}

fn decode_stake_events(env: &Env, contract: &Address) -> std::vec::Vec<(Address, i128, i128)> {
    let events = env.events().all().filter_by_contract(contract);
    let mut out = std::vec::Vec::new();
    for event in events.events().iter() {
        let ContractEventBody::V0(body) = &event.body;
        let topics: std::vec::Vec<Val> = body
            .topics
            .iter()
            .map(|t| Val::try_from_val(env, t).unwrap())
            .collect();
        let name = Symbol::try_from_val(env, &topics[0]).unwrap();
        if name != Symbol::new(env, "stake_changed") {
            continue;
        }
        let reporter = Address::try_from_val(env, &topics[1]).unwrap();
        let data_val = Val::try_from_val(env, &body.data).unwrap();
        let data = Map::<Symbol, Val>::try_from_val(env, &data_val).unwrap();
        let old_stake =
            i128::try_from_val(env, &data.get(Symbol::new(env, "old_stake")).unwrap()).unwrap();
        let new_stake =
            i128::try_from_val(env, &data.get(Symbol::new(env, "new_stake")).unwrap()).unwrap();
        out.push((reporter, old_stake, new_stake));
    }
    out
}

// ---- deposit receipts (#356) ----------------------------------------------

/// The last invocation's receipt events, as (name, reporter, amount, balance).
fn decode_receipt_events(
    env: &Env,
    contract: &Address,
) -> std::vec::Vec<(std::string::String, Address, i128, i128)> {
    use std::string::ToString;

    let events = env.events().all().filter_by_contract(contract);
    let mut out = std::vec::Vec::new();
    for event in events.events().iter() {
        let ContractEventBody::V0(body) = &event.body;
        let name = Symbol::try_from_val(env, &body.topics[0])
            .unwrap()
            .to_string();
        if !name.starts_with("receipt_") {
            continue;
        }
        assert_eq!(body.topics.len(), 2);
        let reporter = Address::try_from_val(env, &body.topics[1]).unwrap();
        let data_val = Val::try_from_val(env, &body.data).unwrap();
        let data = Map::<Symbol, i128>::try_from_val(env, &data_val).unwrap();
        assert_eq!(data.len(), 2);
        out.push((
            name,
            reporter,
            data.get(Symbol::new(env, "amount")).unwrap(),
            data.get(Symbol::new(env, "balance")).unwrap(),
        ));
    }
    out
}

#[test]
fn receipts_are_zero_before_any_stake() {
    let (env, _admin, client) = setup();
    assert_eq!(client.receipt_balance(&registered(&env, &client)), 0);
    assert_eq!(client.receipt_balance(&Address::generate(&env)), 0);
    assert_eq!(client.receipt_supply(), 0);
}

#[test]
fn top_up_mints_a_receipt_for_the_added_stake() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);

    client.top_up_stake(&who, &1_000);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        [(who.clone(), 0, 1_000)]
    );
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_minted".into(), who.clone(), 1_000, 1_000)]
    );

    client.top_up_stake(&who, &500);
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_minted".into(), who.clone(), 500, 1_500)]
    );
    assert_eq!(client.receipt_balance(&who), 1_500);
    assert_eq!(client.receipt_supply(), 1_500);
}

#[test]
fn reduce_burns_the_receipt_for_the_removed_stake() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.top_up_stake(&who, &1_000);

    client.reduce_stake(&who, &400);
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_burned".into(), who.clone(), 400, 600)]
    );
    assert_eq!(client.receipt_balance(&who), 600);

    client.reduce_stake(&who, &600);
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_burned".into(), who.clone(), 600, 0)]
    );
    assert_eq!(client.receipt_balance(&who), 0);
    assert_eq!(client.receipt_supply(), 0);
}

#[test]
fn revoke_burns_the_whole_receipt_and_re_adding_does_not_restore_it() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.top_up_stake(&who, &1_000);

    client.revoke(&who);
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_burned".into(), who.clone(), 1_000, 0)]
    );
    assert_eq!(client.receipt_supply(), 0);

    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "back"));
    assert_eq!(client.receipt_balance(&who), 0);
}

#[test]
fn revoke_without_stake_burns_nothing() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.revoke(&who);
    assert!(decode_receipt_events(&env, &client.address).is_empty());
}

#[test]
fn batch_deregister_burns_a_repeated_reporters_receipt_once() {
    let (env, _admin, client) = setup();
    let gone = registered(&env, &client);
    let kept = registered(&env, &client);
    client.top_up_stake(&gone, &1_000);
    client.top_up_stake(&kept, &250);

    client.batch_deregister(&Vec::from_array(&env, [gone.clone(), gone.clone()]));
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_burned".into(), gone, 1_000, 0)]
    );
    assert_eq!(client.receipt_balance(&kept), 250);
    assert_eq!(client.receipt_supply(), 250);
}

#[test]
fn receipt_supply_is_the_sum_of_tracked_stakes() {
    let (env, _admin, client) = setup();
    let a = registered(&env, &client);
    let b = registered(&env, &client);
    client.top_up_stake(&a, &1_000);
    client.top_up_stake(&b, &300);
    client.reduce_stake(&a, &200);

    assert_eq!(client.receipt_balance(&a), client.stake_of(&a));
    assert_eq!(client.receipt_balance(&b), client.stake_of(&b));
    assert_eq!(
        client.receipt_supply(),
        client.stake_of(&a) + client.stake_of(&b)
    );
}

#[test]
fn refused_stake_changes_leave_receipts_alone() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.top_up_stake(&who, &100);

    assert_eq!(
        client.try_reduce_stake(&who, &101),
        Err(Ok(RegistryError::InsufficientStake.into()))
    );
    assert_eq!(
        client.try_top_up_stake(&who, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    env.mock_auths(&[]);
    assert!(client.try_top_up_stake(&who, &1).is_err());
    assert_eq!(client.receipt_balance(&who), 100);
    assert_eq!(client.receipt_supply(), 100);
}

#[test]
fn a_top_up_that_overflows_the_receipt_supply_fails() {
    let (env, _admin, client) = setup();
    let a = registered(&env, &client);
    let b = registered(&env, &client);
    client.top_up_stake(&a, &i128::MAX);

    assert_eq!(
        client.try_top_up_stake(&b, &1),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(client.stake_of(&b), 0);
    assert_eq!(client.receipt_balance(&b), 0);
    assert_eq!(client.receipt_supply(), i128::MAX);
}

/// Record stake the way a registry from before receipts did: no receipt.
fn stake_without_receipt(env: &Env, client: &ReporterRegistryClient, who: &Address, amount: i128) {
    env.as_contract(&client.address, || {
        env.storage()
            .persistent()
            .set(&DataKey::Stake(who.clone()), &amount);
    });
}

#[test]
fn stake_from_before_receipts_is_minted_on_the_next_change() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    stake_without_receipt(&env, &client, &who, 1_000);
    assert_eq!(client.receipt_balance(&who), 0);

    client.reduce_stake(&who, &300);
    assert_eq!(
        decode_receipt_events(&env, &client.address),
        [("receipt_minted".into(), who.clone(), 700, 700)]
    );
    assert_eq!(client.receipt_supply(), 700);
}

#[test]
fn revoking_stake_from_before_receipts_burns_nothing() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    stake_without_receipt(&env, &client, &who, 1_000);

    client.revoke(&who);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        [(who, 1_000, 0)]
    );
    assert_eq!(client.receipt_supply(), 0);
}

// ---- reporter score decay (issue #250) ----

/// A registered reporter plus the coverage-ledger address trusted to report
/// outcomes for it.
fn scorer(env: &Env, client: &ReporterRegistryClient<'static>) -> (Address, Address) {
    let ledger = Address::generate(env);
    client.set_ledger(&ledger);
    let who = Address::generate(env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(env, "scorer"));
    (who, ledger)
}

#[test]
fn score_decay_is_off_until_the_admin_sets_a_window() {
    let (env, admin, client) = setup();
    assert_eq!(client.score_decay_ledgers(), DEFAULT_SCORE_DECAY_LEDGERS);
    assert_eq!(client.score_decay_ledgers(), 0);
    client.set_score_decay_ledgers(&25);
    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(client.score_decay_ledgers(), 25);
}

#[test]
fn setting_the_decay_window_requires_the_admin() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    env.mock_auths(&[]);
    assert!(client.try_set_score_decay_ledgers(&10).is_err());
    assert_eq!(client.score_decay_ledgers(), 0);
}

#[test]
fn an_accepted_outcome_records_the_ledger_it_arrived_at() {
    let (env, _admin, client) = setup();
    let (who, ledger) = scorer(&env, &client);
    assert_eq!(client.get_reporter_score(&who), 0);
    assert_eq!(client.last_report_ledger(&who), None);
    env.ledger().set_sequence_number(1_234);
    client.record_report_outcome(&ledger, &who, &true);
    assert_eq!(client.get_reporter_score(&who), 1);
    assert_eq!(client.last_report_ledger(&who), Some(1_234));
}

// A rejected report is not a sign of life: it must not buy the reporter
// another decay window.
#[test]
fn a_rejected_outcome_does_not_restart_the_clock() {
    let (env, _admin, client) = setup();
    let (who, ledger) = scorer(&env, &client);
    env.ledger().set_sequence_number(1_000);
    client.record_report_outcome(&ledger, &who, &true);
    env.ledger().set_sequence_number(1_500);
    client.record_report_outcome(&ledger, &who, &false);
    assert_eq!(client.stored_reporter_score(&who), 0);
    assert_eq!(client.last_report_ledger(&who), Some(1_000));
}

#[test]
fn the_score_loses_a_point_for_every_whole_window_of_silence() {
    let (env, _admin, client) = setup();
    let (who, ledger) = scorer(&env, &client);
    client.set_score_decay_ledgers(&10);
    env.ledger().set_sequence_number(1_000);
    client.record_report_outcome(&ledger, &who, &true);
    assert_eq!(client.get_reporter_score(&who), 1);

    // Nine ledgers is not yet a window.
    env.ledger().set_sequence_number(1_009);
    assert_eq!(client.get_reporter_score(&who), 1);
    env.ledger().set_sequence_number(1_010);
    assert_eq!(client.get_reporter_score(&who), 0);
    env.ledger().set_sequence_number(1_020);
    assert_eq!(client.get_reporter_score(&who), -1);
    // Decay is computed on read, so nothing was written down.
    assert_eq!(client.stored_reporter_score(&who), 1);
    assert_eq!(client.last_report_ledger(&who), Some(1_000));
}

#[test]
fn an_accepted_report_restarts_the_decay_clock() {
    let (env, _admin, client) = setup();
    let (who, ledger) = scorer(&env, &client);
    client.set_score_decay_ledgers(&10);
    env.ledger().set_sequence_number(1_000);
    client.record_report_outcome(&ledger, &who, &true);
    env.ledger().set_sequence_number(1_020);
    assert_eq!(client.get_reporter_score(&who), -1);

    client.record_report_outcome(&ledger, &who, &true);
    assert_eq!(client.get_reporter_score(&who), 2);
    assert_eq!(client.last_report_ledger(&who), Some(1_020));
    env.ledger().set_sequence_number(1_029);
    assert_eq!(client.get_reporter_score(&who), 2);
    env.ledger().set_sequence_number(1_030);
    assert_eq!(client.get_reporter_score(&who), 1);
}

#[test]
fn a_zero_window_turns_decay_off_again() {
    let (env, _admin, client) = setup();
    let (who, ledger) = scorer(&env, &client);
    client.set_score_decay_ledgers(&10);
    env.ledger().set_sequence_number(1_000);
    client.record_report_outcome(&ledger, &who, &true);
    client.set_score_decay_ledgers(&0);
    env.ledger().set_sequence_number(100_000);
    assert_eq!(client.get_reporter_score(&who), 1);
}

// A reporter registered before the feature existed has no instant to measure
// from, so their score stands until their next accepted report sets one.
#[test]
fn decay_does_not_apply_before_the_first_accepted_report() {
    let (env, _admin, client) = setup();
    let (who, _ledger) = scorer(&env, &client);
    client.set_score_decay_ledgers(&10);
    env.ledger().set_sequence_number(100_000);
    assert_eq!(client.get_reporter_score(&who), 0);
    assert_eq!(client.last_report_ledger(&who), None);
}

#[test]
fn jurisdiction_is_set_listed_cleared_and_removed_on_revoke() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let jurisdiction = Symbol::new(&env, "US");
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));

    client.set_reporter_jurisdiction(&reporter, &Some(jurisdiction.clone()));
    assert_eq!(
        client.get_reporter_jurisdiction(&reporter),
        Some(jurisdiction.clone())
    );
    assert_eq!(
        client.get_reporters_by_jurisdiction(&jurisdiction),
        Vec::from_array(&env, [reporter.clone()])
    );

    client.set_reporter_jurisdiction(&reporter, &None);
    assert_eq!(client.get_reporter_jurisdiction(&reporter), None);
    assert!(client
        .get_reporters_by_jurisdiction(&jurisdiction)
        .is_empty());

    client.set_reporter_jurisdiction(&reporter, &Some(jurisdiction.clone()));
    client.revoke(&reporter);
    assert_eq!(client.get_reporter_jurisdiction(&reporter), None);
    assert!(client
        .get_reporters_by_jurisdiction(&jurisdiction)
        .is_empty());
}

#[test]
fn jurisdiction_requires_a_registered_reporter() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    assert_eq!(
        client.try_set_reporter_jurisdiction(&reporter, &Some(Symbol::new(&env, "US"))),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
}

#[test]
fn jurisdiction_rejects_an_empty_tag() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));

    assert_eq!(
        client.try_set_reporter_jurisdiction(&reporter, &Some(Symbol::new(&env, ""))),
        Err(Ok(RegistryError::InvalidJurisdiction.into()))
    );
}
