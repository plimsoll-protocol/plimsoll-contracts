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
fn reporter_lifecycle_and_views() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let name = String::from_str(&env, "Acme Audit");
    client.set_reporter(&reporter, &Role::Auditor, &name);
    assert_eq!(client.role_of(&reporter), Some(Role::Auditor));
    assert_eq!(client.get_reporter(&reporter).unwrap().name, name);
    assert_eq!(client.reporter_count(), 1);
    assert_eq!(client.reporters(&0, &10).len(), 1);
    assert_eq!(client.access_tier(&reporter), Some(RegistryRole::Reporter));
    client.assign_role(&reporter, &RegistryRole::Admin);
    assert_eq!(client.access_tier(&reporter), Some(RegistryRole::Admin));
    client.revoke(&reporter);
    assert_eq!(client.role_of(&reporter), None);
    assert_eq!(client.reporter_count(), 0);
}

#[test]
fn metadata_stake_expiry_name_and_roles() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(
        &reporter,
        &Role::Transcriber,
        &String::from_str(&env, "vol"),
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
    env.ledger()
        .set_sequence_number(1_000 + RE_REGISTER_COOLDOWN_LEDGERS);
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "second"));
    let second_added = client.get_reporter(&who).unwrap().added_at;
    assert_eq!(second_added, 1_800_000_000);
    assert_ne!(second_added, first_added);
}

#[test]
fn re_registering_during_cooldown_fails() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(1_000);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.revoke(&who);
    env.ledger()
        .set_sequence_number(1_000 + RE_REGISTER_COOLDOWN_LEDGERS - 1);
    let res = client.try_set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    assert_eq!(res, Err(Ok(RegistryError::CooldownActive.into())));
    assert_eq!(client.role_of(&who), None);
}

#[test]
fn re_registering_at_cooldown_boundary_succeeds() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(1_000);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.revoke(&who);
    env.ledger()
        .set_sequence_number(1_000 + RE_REGISTER_COOLDOWN_LEDGERS);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    assert_eq!(client.role_of(&who), Some(Role::Auditor));
    // The revocation marker is cleared, so a later revoke starts a fresh
    // cooldown instead of reusing this one.
    client.revoke(&who);
    env.ledger()
        .set_sequence_number(1_000 + RE_REGISTER_COOLDOWN_LEDGERS + 1);
    let res = client.try_set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    assert_eq!(res, Err(Ok(RegistryError::CooldownActive.into())));
}

#[test]
fn changing_an_active_reporters_role_ignores_cooldown() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(1_000);
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    client.revoke(&who);
    env.ledger()
        .set_sequence_number(1_000 + RE_REGISTER_COOLDOWN_LEDGERS);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    // Active, so a role change is allowed immediately.
    client.set_reporter(&who, &Role::Transcriber, &String::from_str(&env, "b"));
    assert_eq!(client.role_of(&who), Some(Role::Transcriber));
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

// ---- reporter API key hash ------------------------------------------------

fn api_key_hash(env: &Env, key: &Bytes) -> BytesN<32> {
    env.crypto().sha256(key).to_bytes()
}

#[test]
fn set_reporter_api_key_stores_hash_and_verifies() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let key = Bytes::from_slice(&env, b"automated-poster-key");
    let hash = api_key_hash(&env, &key);
    client.set_reporter_api_key(&who, &hash);

    assert_eq!(client.reporter_api_key_hash(&who), Some(hash.clone()));
    assert!(client.verify_reporter_api_key(&who, &key));
    assert!(!client.verify_reporter_api_key(&who, &Bytes::from_slice(&env, b"wrong-key")));
}

#[test]
fn set_reporter_api_key_replaces_the_previous_hash() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let first = Bytes::from_slice(&env, b"first-key");
    let second = Bytes::from_slice(&env, b"second-key");
    client.set_reporter_api_key(&who, &api_key_hash(&env, &first));
    client.set_reporter_api_key(&who, &api_key_hash(&env, &second));

    assert!(!client.verify_reporter_api_key(&who, &first));
    assert!(client.verify_reporter_api_key(&who, &second));
}

#[test]
fn set_reporter_api_key_for_unknown_reporter_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    let hash = api_key_hash(&env, &Bytes::from_slice(&env, b"key"));
    assert_eq!(
        client.try_set_reporter_api_key(&who, &hash),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    client.batch_register(&entries);
    assert_eq!(client.reporter_count(), 3);
}

#[test]
fn set_reporter_api_key_rejects_zero_hash() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let zero = BytesN::from_array(&env, &[0u8; 32]);
    assert_eq!(
        client.try_set_reporter_api_key(&who, &zero),
        Err(Ok(RegistryError::InvalidApiKeyHash.into()))
    );
}

#[test]
fn clear_reporter_api_key_removes_hash() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    let key = Bytes::from_slice(&env, b"key");
    client.set_reporter_api_key(&who, &api_key_hash(&env, &key));
    client.clear_reporter_api_key(&who);

    assert_eq!(client.reporter_api_key_hash(&who), None);
    assert!(!client.verify_reporter_api_key(&who, &key));
    // Clearing again is a no-op, not an error.
    client.clear_reporter_api_key(&who);
}

#[test]
fn clear_reporter_api_key_for_unknown_reporter_fails() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    assert_eq!(
        client.try_clear_reporter_api_key(&who),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
}

#[test]
fn verify_reporter_api_key_is_false_when_no_hash_is_set() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "a"));
    assert!(!client.verify_reporter_api_key(&who, &Bytes::from_slice(&env, b"key")));
}

// ---- upgrade error paths --------------------------------------------------

#[test]
fn execute_upgrade_without_a_proposal_fails() {
    let (_env, _admin, client) = setup();
    assert_eq!(
        client.try_execute_upgrade(),
        Err(Ok(RegistryError::UpgradeNotProposed.into()))
    );
    assert_eq!(
        client.try_cancel_upgrade(),
        Err(Ok(RegistryError::UpgradeNotProposed.into()))
    );
}

#[test]
fn execute_upgrade_before_the_delay_fails() {
    let (env, _admin, client) = setup();
    let hash = upload_upgrade_fixture(&env);
    client.propose_upgrade(&hash);
    assert_eq!(
        client.try_execute_upgrade(),
        Err(Ok(RegistryError::UpgradeDelayNotElapsed.into()))
    );
    assert!(client.pending_upgrade().is_some());
}

// ---- append-only error codes ----------------------------------------------

#[test]
fn retained_error_codes_keep_their_numbers() {
    assert_eq!(RegistryError::InvalidMetadata as u32, 5);
    assert_eq!(RegistryError::InvalidStakeAmount as u32, 6);
    assert_eq!(RegistryError::InsufficientStake as u32, 7);
    assert_eq!(RegistryError::TooManyTags as u32, 8);
    assert_eq!(RegistryError::UntrustedLedger as u32, 9);
    assert_eq!(RegistryError::CooldownActive as u32, 10);
    assert_eq!(RegistryError::InvalidApiKeyHash as u32, 11);
}
