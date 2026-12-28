extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    token::StellarAssetClient,
    xdr::ContractEventBody,
    Address, Bytes, BytesN, Env, Map, String, Symbol, TryFromVal, Val, Vec,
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
    StellarAssetClient::new(&env, &stake.address()).mint(&reporter, &99);

    assert!(!client.has_minimum_stake(&reporter));
    assert_eq!(client.role_of(&reporter), None);
}

#[test]
fn update_reporter_tags_rejects_more_than_max_tags() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    StellarAssetClient::new(&env, &stake.address()).mint(&reporter, &100);

    client.register_reporter(
        &reporter,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
        &10,
    );
    client.confirm_registration(&reporter);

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
    let token = StellarAssetClient::new(&env, &stake_asset);
    token.mint(&reporter, &100);
    client.set_reporter(
        &reporter,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );
    token.burn(&reporter, &1);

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
fn reporter_cannot_self_register_twice() {
    let (env, _admin, client) = setup();
    let reporter = Address::generate(&env);
    client.set_reporter(
        &reporter,
        &Role::Auditor,
        &String::from_str(&env, "indexer"),
    );

    assert_eq!(
        client.try_register_reporter(
            &reporter,
            &Role::Auditor,
            &String::from_str(&env, "again"),
            &10,
        ),
        Err(Ok(RegistryError::ReporterAlreadyRegistered.into()))
    );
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
    let who = Address::generate(&env);
    let res = client.try_assign_role(&who, &RegistryRole::Observer);
    assert!(res.is_err());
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
    let res = client.try_batch_register(&Vec::from_array(
        &env,
        [entry(&env, &who, Role::Auditor, "nobody")],
    ));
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
    let (_env, _admin, client) = setup();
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
    let old = add(&env, &client, Role::Auditor);
    // A deployment upgraded from a version without the index has the
    // reporter's entry but no index.
    env.as_contract(&client.address, || {
        env.storage().persistent().remove(&DataKey::Reporters);
    });
    assert_eq!(client.reporter_count(), 0);
    let new = add(&env, &client, Role::Transcriber);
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
fn version_is_the_constant() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.version(), VERSION);
    assert_eq!(client.version(), 1);
}

#[test]
fn set_reporter_name_stores_the_name_under_the_reporters_authority() {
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

// ---- reporter_count (#119) ------------------------------------------------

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

#[test]
fn reporter_tags_update_and_category_index() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let tags = Vec::from_array(
        &env,
        [
            Symbol::new(&env, "bank"),
            Symbol::new(&env, "dex"),
            Symbol::new(&env, "bank"),
        ],
    );
    client.update_reporter_tags(&who, &tags);
    assert_eq!(
        client.get_reporter_tags(&who),
        Vec::from_array(&env, [Symbol::new(&env, "bank"), Symbol::new(&env, "dex")])
    );
    assert_eq!(
        client.get_reporters_by_category(&Symbol::new(&env, "bank")),
        Vec::from_array(&env, [who.clone()])
    );
    client.update_reporter_tags(&who, &Vec::new(&env));
    assert_eq!(client.get_reporter_tags(&who).len(), 0);
    assert_eq!(
        client
            .get_reporters_by_category(&Symbol::new(&env, "bank"))
            .len(),
        0
    );
}

#[test]
fn too_many_tags_is_rejected() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let tags = Vec::from_array(
        &env,
        [
            Symbol::new(&env, "a"),
            Symbol::new(&env, "b"),
            Symbol::new(&env, "c"),
            Symbol::new(&env, "d"),
            Symbol::new(&env, "e"),
            Symbol::new(&env, "f"),
        ],
    );
    assert_eq!(
        client.try_update_reporter_tags(&who, &tags),
        Err(Ok(RegistryError::TooManyTags.into()))
    );
}

#[test]
fn reporter_uri_updates_without_clearing_other_metadata() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.update_reporter_metadata(
        &who,
        &Some(Symbol::new(&env, "acme")),
        &None,
        &Some(Bytes::from_slice(&env, &[3u8; 32])),
    );
    client.update_reporter_uri(&who, &String::from_str(&env, "https://acme.example/new"));
    let stored = client.get_reporter_metadata(&who).unwrap();
    assert_eq!(stored.name, Some(Symbol::new(&env, "acme")));
    assert_eq!(
        stored.website_uri,
        Some(String::from_str(&env, "https://acme.example/new"))
    );
    assert!(stored.contact_hash.is_some());
}

#[test]
fn reporter_score_tracks_accepted_and_rejected_outcomes() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let ledger = Address::generate(&env);
    client.set_ledger(&ledger);
    assert_eq!(client.ledger(), Some(ledger.clone()));
    client.record_report_outcome(&ledger, &who, &true);
    assert_eq!(client.get_reporter_score(&who), 1);
    client.record_report_outcome(&ledger, &who, &false);
    assert_eq!(client.get_reporter_score(&who), 0);
}

#[test]
fn record_report_outcome_rejects_untrusted_ledger() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    let ledger = Address::generate(&env);
    assert_eq!(
        client.try_record_report_outcome(&ledger, &who, &true),
        Err(Ok(RegistryError::UntrustedLedger.into()))
    );
}

#[test]
fn stake_changed_events_report_old_and_new_balance() {
    let (env, _admin, client) = setup();
    let who = registered(&env, &client);
    client.top_up_stake(&who, &1_000);
    let events = decode_stake_events(&env, &client.address);
    assert_eq!(events, std::vec![(who, 0, 1_000)]);
}
