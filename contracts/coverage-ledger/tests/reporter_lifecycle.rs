//! One reporter's whole life across the registry and the ledger: register,
//! post, be disputed, be slashed, be deregistered. Each step checks what both
//! contracts answer afterwards.
//!
//! The contracts have no entry point called "slash" or "deregister": the admin
//! slashes with `reduce_stake` and deregisters with `revoke`. A dispute does
//! not touch stake by itself; the admin slashes as a separate decision.

use coverage_ledger::{CoverageLedger, CoverageLedgerClient, LedgerError};
use plimsoll_types::{Role, Tier};
use reporter_registry::{RegistryError, ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, BytesN, Env, String,
};

const T0: u64 = 1_700_000_000;
const UNIT: i128 = 10_000_000;

#[test]
fn reporter_lifecycle_register_post_dispute_slash_deregister() {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);

    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin, registry_id));
    let ledger = CoverageLedgerClient::new(&env, &ledger_id);
    let sac = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    ledger.list_asset(&sac);

    let poster = Address::generate(&env);
    let watcher = Address::generate(&env);
    let auditor = Address::generate(&env);
    let name = String::from_str(&env, "Acme Audit");
    let hash = BytesN::from_array(&env, &[7; 32]);
    let uri = String::from_str(&env, "https://example.org/attestation.pdf");
    registry.set_reporter(&poster, &Role::SupplyPoster, &name);
    registry.set_reporter(&watcher, &Role::Watcher, &name);
    ledger.post_supply(&poster, &sac, &(100 * UNIT), &1_000, &hash);

    let post = |amount: i128, as_of: u64| {
        ledger.try_post_reserve(&auditor, &sac, &amount, &as_of, &hash, &uri)
    };
    let bps = || ledger.coverage(&sac, &Tier::AuditorSigned).map(|c| c.bps);

    // Before registration the auditor is a stranger to both contracts.
    assert_eq!(registry.role_of(&auditor), None);
    assert_eq!(
        post(100 * UNIT, T0 - 60),
        Err(Ok(LedgerError::NotReporter.into()))
    );

    // Register, with a tracked stake.
    registry.set_reporter(&auditor, &Role::Auditor, &name);
    assert_eq!(registry.role_of(&auditor), Some(Role::Auditor));
    assert_eq!(registry.top_up_stake(&auditor, &(50 * UNIT)), 50 * UNIT);

    // Post: the figure counts at the auditor tier.
    assert_eq!(post(100 * UNIT, T0 - 60), Ok(Ok(Tier::AuditorSigned)));
    assert_eq!(bps(), Some(10_000));

    // Dispute: only a watcher can raise it, and the figure stops counting.
    assert_eq!(
        ledger.try_dispute_report(&auditor, &sac, &(T0 - 60)),
        Err(Ok(LedgerError::NotAWatcher.into()))
    );
    ledger.dispute_report(&watcher, &sac, &(T0 - 60));
    assert_eq!(
        ledger
            .get_dispute_status(&sac, &(T0 - 60))
            .map(|d| d.disputer),
        Some(watcher)
    );
    assert_eq!(bps(), None);
    // The dispute is against one figure. The reporter keeps role and stake.
    assert_eq!(registry.role_of(&auditor), Some(Role::Auditor));
    assert_eq!(registry.stake_of(&auditor), 50 * UNIT);

    // Slash: no more than is there, and a partial slash leaves the rest.
    assert_eq!(
        registry.try_reduce_stake(&auditor, &(50 * UNIT + 1)),
        Err(Ok(RegistryError::InsufficientStake.into()))
    );
    assert_eq!(registry.reduce_stake(&auditor, &(20 * UNIT)), 30 * UNIT);
    assert_eq!(registry.stake_of(&auditor), 30 * UNIT);

    // Still registered, so a corrected figure counts; the disputed one does not.
    assert_eq!(post(90 * UNIT, T0 - 30), Ok(Ok(Tier::AuditorSigned)));
    assert_eq!(bps(), Some(9_000));

    // Deregister: role and remaining stake go, and the last figure with them.
    registry.revoke(&auditor);
    assert_eq!(registry.role_of(&auditor), None);
    assert_eq!(registry.get_reporter(&auditor), None);
    assert_eq!(registry.stake_of(&auditor), 0);
    assert_eq!(bps(), None);
    assert!(ledger.get_reports(&sac).is_empty());

    // Nothing is open to them any more.
    assert_eq!(
        post(100 * UNIT, T0),
        Err(Ok(LedgerError::NotReporter.into()))
    );
    assert_eq!(
        registry.try_reduce_stake(&auditor, &1),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );
    assert_eq!(
        registry.try_revoke(&auditor),
        Err(Ok(RegistryError::ReporterNotFound.into()))
    );

    // Registering again restores the role but none of the old stake. The
    // stored figure counts again, because the ledger asks for the role only.
    registry.set_reporter(&auditor, &Role::Auditor, &name);
    assert_eq!(registry.stake_of(&auditor), 0);
    assert_eq!(bps(), Some(9_000));
}
