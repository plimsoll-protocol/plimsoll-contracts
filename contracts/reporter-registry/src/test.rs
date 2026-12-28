extern crate std;

use super::*;
#[allow(unused_imports)]
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _, MockAuth, MockAuthInvoke},
    token::StellarAssetClient,
    xdr::ContractEventBody,
    Address, Bytes, BytesN, Env, IntoVal, Map, String, Symbol, TryFromVal, Val,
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

#[test]
fn top_up_and_reduce_stake_emit_stake_changed() {
    let (env, admin, client) = setup();
    let reporter = Address::generate(&env);
    assert_eq!(client.stake_of(&reporter), 0);

    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));

    assert_eq!(client.top_up_stake(&reporter, &500), 500);
    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(reporter.clone(), 0, 500)]
    );
    assert_eq!(client.stake_of(&reporter), 500);

    assert_eq!(client.top_up_stake(&reporter, &300), 800);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(reporter.clone(), 500, 800)]
    );
    assert_eq!(client.stake_of(&reporter), 800);

    assert_eq!(client.reduce_stake(&reporter, &250), 550);
    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(reporter.clone(), 800, 550)]
    );
    assert_eq!(client.stake_of(&reporter), 550);

    assert_eq!(client.reduce_stake(&reporter, &550), 0);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(reporter.clone(), 550, 0)]
    );
    assert_eq!(client.stake_of(&reporter), 0);
}

#[test]
fn stake_operations_reject_unknown_invalid_and_insufficient() {
    let (env, _admin, client) = setup();
    let unknown = Address::generate(&env);
    assert_eq!(
        client.try_top_up_stake(&unknown, &100),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    assert_eq!(
        client.try_reduce_stake(&unknown, &100),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );

    let reporter = Address::generate(&env);
    client.set_reporter(
        &reporter,
        &Role::Transcriber,
        &String::from_str(&env, "vol"),
    );

    assert_eq!(
        client.try_top_up_stake(&reporter, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_top_up_stake(&reporter, &-10),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_reduce_stake(&reporter, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_reduce_stake(&reporter, &-5),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_reduce_stake(&reporter, &1),
        Err(Ok(RegistryError::InsufficientStake.into()))
    );

    client.top_up_stake(&reporter, &100);
    assert_eq!(
        client.try_reduce_stake(&reporter, &101),
        Err(Ok(RegistryError::InsufficientStake.into()))
    );
    assert_eq!(
        client.try_top_up_stake(&reporter, &i128::MAX),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(client.stake_of(&reporter), 100);
}

#[test]
fn stake_operations_require_admin_auth() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(ReporterRegistry, (admin,));
    let client = ReporterRegistryClient::new(&env, &id);
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.top_up_stake(&reporter, &100);

    env.mock_auths(&[]);
    assert!(client.try_top_up_stake(&reporter, &50).is_err());
    assert!(client.try_reduce_stake(&reporter, &50).is_err());
    assert_eq!(client.stake_of(&reporter), 100);
}

#[test]
fn revoke_clears_stake_and_emits_stake_changed() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "Acme"));
    client.top_up_stake(&reporter, &250);

    client.revoke(&reporter);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(reporter.clone(), 250, 0)]
    );
    assert_eq!(client.stake_of(&reporter), 0);
}

// ---- time-locked admin actions (#266) --------------------------------------

#[test]
fn proposed_admin_action_waits_for_the_24h_delay() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(1_000);
    let reporter = Address::generate(&env);
    let action = AdminAction::SetReporter(
        reporter.clone(),
        Role::Auditor,
        String::from_str(&env, "Acme Audit"),
    );
    let id = client.propose_admin_action(&action);
    assert_eq!(id, 1);
    assert_eq!(client.role_of(&reporter), None);
    let pending = client.get_admin_action(&id).unwrap();
    assert_eq!(
        pending.executable_at_ledger,
        1_000 + ADMIN_ACTION_DELAY_LEDGERS
    );

    assert_eq!(
        client.try_execute_admin_action(&id),
        Err(Ok(RegistryError::AdminActionDelayNotElapsed.into()))
    );
    env.ledger()
        .set_sequence_number(1_000 + ADMIN_ACTION_DELAY_LEDGERS);
    client.execute_admin_action(&id);
    assert_eq!(client.role_of(&reporter), Some(Role::Auditor));
    assert_eq!(client.get_admin_action(&id), None);
}

#[test]
fn admin_action_delay_is_one_day() {
    assert_eq!(ADMIN_ACTION_DELAY_LEDGERS, 17_280);
}

#[test]
fn cancel_admin_action_removes_it() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    let id = client.propose_admin_action(&AdminAction::Revoke(reporter.clone()));
    client.cancel_admin_action(&id);
    assert_eq!(client.get_admin_action(&id), None);
    assert_eq!(
        client.try_execute_admin_action(&id),
        Err(Ok(RegistryError::AdminActionNotFound.into()))
    );
    assert_eq!(
        client.try_cancel_admin_action(&id),
        Err(Ok(RegistryError::AdminActionNotFound.into()))
    );
}

#[test]
fn proposed_admin_action_validates_payload() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    assert_eq!(
        client.try_propose_admin_action(&AdminAction::SetReporter(
            reporter.clone(),
            Role::Auditor,
            String::from_str(&env, ""),
        )),
        Err(Ok(RegistryError::InvalidName.into()))
    );
    assert_eq!(
        client.try_propose_admin_action(&AdminAction::TopUpStake(reporter.clone(), 0)),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    let stake_asset = Address::generate(&env);
    assert_eq!(
        client.try_propose_admin_action(&AdminAction::SetStakeRequirement(stake_asset, -1)),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
}

#[test]
fn queued_stake_and_transfer_actions_apply_after_delay() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(2_000);
    let reporter = Address::generate(&env);
    let stake_asset = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "a"));

    let requirement =
        client.propose_admin_action(&AdminAction::SetStakeRequirement(stake_asset, 100));
    let top_up = client.propose_admin_action(&AdminAction::TopUpStake(reporter.clone(), 10));
    let reduce = client.propose_admin_action(&AdminAction::ReduceStake(reporter.clone(), 4));
    let next_admin = Address::generate(&env);
    let transfer = client.propose_admin_action(&AdminAction::TransferAdmin(next_admin.clone()));
    env.ledger()
        .set_sequence_number(2_000 + ADMIN_ACTION_DELAY_LEDGERS);
    client.execute_admin_action(&requirement);
    client.execute_admin_action(&top_up);
    client.execute_admin_action(&reduce);
    client.execute_admin_action(&transfer);
    assert_eq!(client.stake_of(&reporter), 6);
    assert_eq!(client.min_stake_stroops(), 100);
    assert_eq!(client.admin(), next_admin);
}

#[test]
fn queued_revoke_removes_reporter_after_delay() {
    let (env, _admin, client) = setup();
    env.ledger().set_sequence_number(3_000);
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "a"));
    let id = client.propose_admin_action(&AdminAction::Revoke(reporter.clone()));
    env.ledger()
        .set_sequence_number(3_000 + ADMIN_ACTION_DELAY_LEDGERS);
    client.execute_admin_action(&id);
    assert_eq!(client.role_of(&reporter), None);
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
fn stake_changes_and_revocation_emit_old_and_new_stake() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);

    client.top_up_stake(&who, &100);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(who.clone(), 0, 100)]
    );
    client.reduce_stake(&who, &40);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(who.clone(), 100, 60)]
    );
    client.revoke(&who);
    assert_eq!(
        decode_stake_events(&env, &client.address),
        std::vec![(who.clone(), 60, 0)]
    );
    assert_eq!(client.stake_of(&who), 0);
}

#[test]
fn revoke_clears_expiry_and_category_tags() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let tag = Symbol::new(&env, "bank");
    client.update_reporter_tags(&who, &Vec::from_array(&env, [tag.clone()]));
    client.set_expiry(&who, &(T0 - 1));

    client.revoke(&who);
    assert!(client.get_reporter_tags(&who).is_empty());
    assert!(client.get_reporters_by_category(&tag).is_empty());

    // A fresh registration does not inherit the old expiry.
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "again"));
    assert!(client.is_reporter_active(&who));
}

#[test]
fn update_reporter_tags_rejects_more_than_the_cap() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let mut tags = Vec::new(&env);
    for tag in ["a", "b", "c", "d", "e"] {
        tags.push_back(Symbol::new(&env, tag));
    }
    client.update_reporter_tags(&who, &tags);
    assert_eq!(client.get_reporter_tags(&who).len(), 5);

    tags.push_back(Symbol::new(&env, "f"));
    let res = client.try_update_reporter_tags(&who, &tags);
    assert_eq!(res, Err(Ok(RegistryError::TooManyTags.into())));
}

#[test]
fn record_report_outcome_rejects_any_ledger_but_the_trusted_one() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let stranger = Address::generate(&env);

    // No ledger configured yet.
    let res = client.try_record_report_outcome(&stranger, &who, &true);
    assert_eq!(res, Err(Ok(RegistryError::UntrustedLedger.into())));

    client.set_ledger(&Address::generate(&env));
    let res = client.try_record_report_outcome(&stranger, &who, &true);
    assert_eq!(res, Err(Ok(RegistryError::UntrustedLedger.into())));
}

// ---- admin governance vote (#258) ----------------------------------------

fn register_reporter(env: &Env, client: &ReporterRegistryClient, name: &str) -> Address {
    let who = Address::generate(env);
    client.set_reporter(&who, &Role::Auditor, &String::from_str(env, name));
    who
}

#[test]
fn admin_vote_quorum_defaults_to_one() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.admin_vote_quorum(), 1);
}

#[test]
fn set_admin_vote_quorum_stores_and_emits() {
    let (env, admin, client) = setup();
    client.set_admin_vote_quorum(&3);
    assert_eq!(env.auths()[0].0, admin);
    assert!(!env.events().all().events().is_empty());
    assert_eq!(client.admin_vote_quorum(), 3);
}

#[test]
fn set_admin_vote_quorum_rejects_zero() {
    let (_env, _admin, client) = setup();
    assert_eq!(
        client.try_set_admin_vote_quorum(&0),
        Err(Ok(RegistryError::InvalidQuorum.into()))
    );
}

#[test]
fn set_admin_vote_quorum_requires_admin_auth() {
    let (env, _admin, client) = setup();
    env.mock_auths(&[]);
    assert!(client.try_set_admin_vote_quorum(&2).is_err());
    assert_eq!(client.admin_vote_quorum(), 1);
}

#[test]
fn propose_admin_creates_an_open_proposal() {
    let (env, _admin, client) = setup();
    let proposer = register_reporter(&env, &client, "proposer");
    let candidate = Address::generate(&env);

    client.propose_admin(&proposer, &candidate);
    assert_eq!(env.auths()[0].0, proposer);
    let proposal = client.pending_admin_proposal().unwrap();
    assert_eq!(proposal.proposer, proposer);
    assert_eq!(proposal.candidate, candidate);
    assert_eq!(proposal.votes.len(), 0);
    assert!(!client.has_voted_for_admin(&proposer));
}

#[test]
fn propose_admin_rejects_an_unregistered_proposer() {
    let (env, _admin, client) = setup();
    let proposer = Address::generate(&env);
    let candidate = Address::generate(&env);
    assert_eq!(
        client.try_propose_admin(&proposer, &candidate),
        Err(Ok(RegistryError::NotReporter.into()))
    );
}

#[test]
fn propose_admin_rejects_the_current_admin_as_candidate() {
    let (env, admin, client) = setup();
    let proposer = register_reporter(&env, &client, "proposer");
    assert_eq!(
        client.try_propose_admin(&proposer, &admin),
        Err(Ok(RegistryError::InvalidCandidate.into()))
    );
}

#[test]
fn propose_admin_rejects_a_second_open_proposal() {
    let (env, _admin, client) = setup();
    let proposer = register_reporter(&env, &client, "proposer");
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.propose_admin(&proposer, &first);
    assert_eq!(
        client.try_propose_admin(&proposer, &second),
        Err(Ok(RegistryError::AdminProposalExists.into()))
    );
    assert_eq!(client.pending_admin_proposal().unwrap().candidate, first);
}

#[test]
fn vote_admin_admits_candidate_when_quorum_is_reached() {
    let (env, admin, client) = setup();
    let proposer = register_reporter(&env, &client, "proposer");
    let voter = register_reporter(&env, &client, "voter");
    let candidate = Address::generate(&env);
    client.propose_admin(&proposer, &candidate);
    client.vote_admin(&voter);

    assert_eq!(client.admin(), candidate);
    assert!(client.pending_admin_proposal().is_none());
    assert!(!client.has_voted_for_admin(&voter));
    assert_ne!(client.admin(), admin);
}

#[test]
fn vote_admin_waits_for_quorum_and_rejects_a_repeat_vote() {
    let (env, _admin, client) = setup();
    let proposer = register_reporter(&env, &client, "proposer");
    let voter = register_reporter(&env, &client, "voter");
    let candidate = Address::generate(&env);
    client.set_admin_vote_quorum(&2);
    client.propose_admin(&proposer, &candidate);

    client.vote_admin(&voter);
    assert_eq!(
        client.admin(),
        proposer_original_admin(&client, &proposer, &candidate)
    );
    let proposal = client.pending_admin_proposal().unwrap();
    assert_eq!(proposal.votes.len(), 1);
    assert!(client.has_voted_for_admin(&voter));
    assert_eq!(
        client.try_vote_admin(&voter),
        Err(Ok(RegistryError::AlreadyVoted.into()))
    );

    client.vote_admin(&proposer);
    assert_eq!(client.admin(), candidate);
    assert!(client.pending_admin_proposal().is_none());
}

// The current admin is whatever was set in the constructor; the proposal
// candidate must not become admin before quorum. This helper keeps the
// assertion above independent of the candidate.
fn proposer_original_admin(
    client: &ReporterRegistryClient,
    proposer: &Address,
    candidate: &Address,
) -> Address {
    let current = client.admin();
    assert_ne!(&current, candidate);
    assert_ne!(&current, proposer);
    current
}

#[test]
fn vote_admin_rejects_an_unregistered_voter() {
    let (env, _admin, client) = setup();
    let stranger = Address::generate(&env);
    assert_eq!(
        client.try_vote_admin(&stranger),
        Err(Ok(RegistryError::NotReporter.into()))
    );
}

#[test]
fn vote_admin_rejects_when_no_proposal_is_open() {
    let (env, _admin, client) = setup();
    let voter = register_reporter(&env, &client, "voter");
    assert_eq!(
        client.try_vote_admin(&voter),
        Err(Ok(RegistryError::NoAdminProposal.into()))
    );
}
