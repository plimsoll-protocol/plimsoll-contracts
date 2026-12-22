extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, Bytes, BytesN, Env, String, Vec,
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
    client.update_reporter_metadata(
        &reporter,
        &Some(Symbol::new(&env, "vol")),
        &Some(String::from_str(&env, "https://example.org")),
        &Some(Bytes::from_slice(&env, &[1, 2, 3])),
    );
    assert!(client.get_reporter_metadata(&reporter).is_some());
    client.update_reporter_tags(
        &reporter,
        &Vec::from_array(&env, [Symbol::new(&env, "bank")]),
    );
    assert_eq!(client.get_reporter_tags(&reporter).len(), 1);
    assert_eq!(
        client
            .get_reporters_by_category(&Symbol::new(&env, "bank"))
            .len(),
        1
    );
    client.set_reporter_name(&reporter, &Symbol::new(&env, "Vol"));
    assert_eq!(
        client.get_reporter_name(&reporter),
        Some(Symbol::new(&env, "Vol"))
    );
    assert_eq!(client.top_up_stake(&reporter, &100), 100);
    assert_eq!(client.reduce_stake(&reporter, &40), 60);
    assert_eq!(client.stake_of(&reporter), 60);
    client.set_expiry(&reporter, &(T0 + 10));
    assert!(client.is_reporter_active(&reporter));
    env.ledger().set_timestamp(T0 + 10);
    assert!(!client.is_reporter_active(&reporter));
}

#[test]
fn registration_and_batch_paths() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    client.register_reporter(&who, &String::from_str(&env, "poster"));
    assert_eq!(client.role_of(&who), Some(Role::SupplyPoster));
    let other = Address::generate(&env);
    let start_seq = env.ledger().sequence();
    client.register_reporter_with_window(
        &other,
        &Role::Auditor,
        &String::from_str(&env, "proposed"),
        &10,
    );
    assert!(client.get_pending_reporter(&other).is_some());
    env.ledger().set_sequence_number(start_seq + 10);
    client.confirm_registration(&other);
    assert_eq!(client.role_of(&other), Some(Role::Auditor));
    let third = Address::generate(&env);
    client.register_reporter_with_window(
        &third,
        &Role::Auditor,
        &String::from_str(&env, "proposed"),
        &1,
    );
    env.ledger().set_sequence_number(start_seq + 20);
    assert!(client.cleanup_expired_registration(&third));
    let entries = Vec::from_array(
        &env,
        [ReporterEntry {
            reporter: Address::generate(&env),
            role: Role::Auditor,
            name: String::from_str(&env, "batch"),
        }],
    );
    client.batch_register(&entries);
    assert_eq!(client.reporter_count(), 3);
}

#[test]
fn disputes_and_upgrades() {
    let (env, _admin, client) = setup();
    client.set_dispute_quorum(&2);
    let report_id = BytesN::from_array(&env, &[1u8; 32]);
    let w1 = Address::generate(&env);
    let w2 = Address::generate(&env);
    assert_eq!(client.dispute_report(&w1, &report_id), DisputeStatus::Held);
    assert_eq!(
        client.dispute_report(&w2, &report_id),
        DisputeStatus::Rejected
    );
    assert!(client.get_dispute(&report_id).is_some());
    client.propose_upgrade(&BytesN::from_array(&env, &[9u8; 32]));
    assert!(client.pending_upgrade().is_some());
    assert_eq!(
        client.try_execute_upgrade(),
        Err(Ok(RegistryError::UpgradeDelayNotElapsed.into()))
    );
    client.cancel_upgrade();
    assert_eq!(
        client.try_cancel_upgrade(),
        Err(Ok(RegistryError::UpgradeNotProposed.into()))
    );
}

#[test]
fn error_paths() {
    let (env, _admin, client) = setup();
    let who = Address::generate(&env);
    assert_eq!(
        client.try_set_reporter(&who, &Role::Auditor, &String::from_str(&env, "")),
        Err(Ok(RegistryError::InvalidName.into()))
    );
    assert_eq!(
        client.try_revoke(&who),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    assert_eq!(
        client.try_set_max_reporters(&0),
        Err(Ok(RegistryError::InvalidMaxReporters.into()))
    );
    assert_eq!(
        client.try_batch_register(&Vec::new(&env)),
        Err(Ok(RegistryError::EmptyBatch.into()))
    );
    assert_eq!(
        client.try_set_dispute_quorum(&0),
        Err(Ok(RegistryError::InvalidQuorum.into()))
    );
    assert_eq!(
        client.try_confirm_registration(&who),
        Err(Ok(RegistryError::PendingRegistrationNotFound.into()))
    );
    assert_eq!(
        client.try_register_reporter_with_window(
            &who,
            &Role::Auditor,
            &String::from_str(&env, "x"),
            &0
        ),
        Err(Ok(RegistryError::InvalidConfirmWindow.into()))
    );
    client.set_reporter(&who, &Role::Auditor, &String::from_str(&env, "x"));
    assert_eq!(
        client.try_top_up_stake(&who, &0),
        Err(Ok(RegistryError::InvalidStakeAmount.into()))
    );
    assert_eq!(
        client.try_reduce_stake(&who, &1),
        Err(Ok(RegistryError::InsufficientStake.into()))
    );
    assert_eq!(
        client.try_update_reporter_metadata(&who, &None, &Some(String::from_str(&env, "")), &None),
        Err(Ok(RegistryError::InvalidMetadata.into()))
    );
    assert_eq!(
        client.try_record_report_outcome(&who, &who, &true),
        Err(Ok(RegistryError::UntrustedLedger.into()))
    );
    let id = BytesN::from_array(&env, &[2u8; 32]);
    client.set_dispute_quorum(&1);
    client.dispute_report(&who, &id);
    assert_eq!(
        client.try_dispute_report(&Address::generate(&env), &id),
        Err(Ok(RegistryError::DisputeAlreadyRejected.into()))
    );
    let _ = [
        RegistryError::ReporterAlreadyRegistered,
        RegistryError::RegistrationExpired,
        RegistryError::DuplicateDispute,
        RegistryError::HoldingPeriodElapsed,
        RegistryError::TooManyTags,
    ];
}

#[test]
fn remaining_view_and_admin_paths() {
    let (env, admin, client) = setup();
    assert_eq!(client.admin(), admin);
    assert_eq!(client.version(), VERSION);
    let reporter = Address::generate(&env);
    client.set_reporter(&reporter, &Role::Auditor, &String::from_str(&env, "a"));
    assert_eq!(client.reporter_count(), 1);
    assert_eq!(client.reporters(&0, &1).len(), 1);
    assert_eq!(client.reporters(&1, &1).len(), 0);
    let asset = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    client.set_stake_requirement(&asset, &10);
    assert_eq!(client.min_stake_stroops(), 10);
    assert!(!client.has_minimum_stake(&reporter));
    client.set_ledger(&asset);
    assert_eq!(client.ledger(), Some(asset.clone()));
    client.record_report_outcome(&asset, &reporter, &true);
    assert_eq!(client.get_reporter_score(&reporter), 1);
    client.update_reporter_uri(
        &reporter,
        &String::from_str(&env, "https://example.org/reporter"),
    );
    assert!(client
        .get_reporter_metadata(&reporter)
        .unwrap()
        .website_uri
        .is_some());
    assert_eq!(
        client.try_update_reporter_uri(&reporter, &String::from_str(&env, "")),
        Err(Ok(RegistryError::InvalidMetadata.into()))
    );
    client.set_max_reporters(&5);
    assert_eq!(client.max_reporters(), 5);
    assert_eq!(client.dispute_quorum(), 1);
    client.set_dispute_quorum(&2);
    assert_eq!(client.dispute_quorum(), 2);
    let report_id = BytesN::from_array(&env, &[3u8; 32]);
    let watcher = Address::generate(&env);
    client.dispute_report(&watcher, &report_id);
    assert!(client.get_dispute(&report_id).is_some());
    let second = Address::generate(&env);
    client.set_reporter(&second, &Role::Auditor, &String::from_str(&env, "b"));
    let removed = Vec::from_array(&env, [reporter, second.clone()]);
    client.batch_deregister(&removed);
    assert_eq!(client.reporter_count(), 0);
    client.assign_role(&second, &RegistryRole::Observer);
    assert_eq!(client.access_tier(&second), Some(RegistryRole::Observer));
    client.revoke_role(&second);
    assert_eq!(client.access_tier(&second), None);
    let next_admin = Address::generate(&env);
    client.transfer_admin(&next_admin);
    assert_eq!(client.admin(), next_admin);
}
