//! Every storage bump in the three contracts must use the TTL constants from
//! `plimsoll-types`. Lives here because the vault already depends on the other
//! two contracts.
//!
//! Two kinds of check, because neither is enough alone:
//! - the runtime tests pin the threshold and the target to the exact ledger,
//!   for entries a test can reach;
//! - the source test covers every `extend_ttl` call. It is also the only way
//!   to catch an instance constant on a persistent entry, or the reverse,
//!   while the two policies hold equal values.

use coverage_ledger::{CoverageLedger, CoverageLedgerClient};
use covered_vault::{CoveredVault, CoveredVaultClient};
use plimsoll_types::{
    Role, Tier, DAY_IN_LEDGERS, INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD, PERSISTENT_EXTEND_TO,
    PERSISTENT_THRESHOLD,
};
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{
        storage::{Instance as _, Persistent as _},
        Address as _, Ledger as _,
    },
    token::StellarAssetClient,
    Address, BytesN, Env, IntoVal, String, Symbol, Val,
};

const T0: u64 = 1_700_000_000;
const DAY: u64 = 86_400;

// ---- runtime --------------------------------------------------------------

struct Fixture {
    env: Env,
    registry: ReporterRegistryClient<'static>,
    ledger: CoverageLedgerClient<'static>,
    vault: CoveredVaultClient<'static>,
    sac: Address,
    issuer: Address,
    poster: Address,
    user: Address,
}

/// A listed, fully covered asset and a vault that accepts it.
fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);

    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin, registry_id));
    let ledger = CoverageLedgerClient::new(&env, &ledger_id);
    let asset = env.register_stellar_asset_contract_v2(Address::generate(&env));
    let sac = asset.address();
    let issuer = asset.issuer().address();
    ledger.list_asset(&sac);

    let poster = Address::generate(&env);
    let name = String::from_str(&env, "indexer");
    registry.set_reporter(&poster, &Role::SupplyPoster, &name);
    let hash = BytesN::from_array(&env, &[1; 32]);
    ledger.post_supply(&poster, &sac, &1_000, &1_000, &hash);
    let uri = String::from_str(&env, "https://issuer.example/reserves.pdf");
    ledger.post_reserve(&issuer, &sac, &1_000, &T0, &hash, &uri);

    let vault_id = env.register(
        CoveredVault,
        (ledger_id, sac.clone(), 10_000u32, DAY, Tier::IssuerSigned),
    );
    let vault = CoveredVaultClient::new(&env, &vault_id);
    let user = Address::generate(&env);
    StellarAssetClient::new(&env, &sac).mint(&user, &1_000);

    Fixture {
        env,
        registry,
        ledger,
        vault,
        sac,
        issuer,
        poster,
        user,
    }
}

fn advance(env: &Env, ledgers: u32) {
    env.ledger()
        .set_sequence_number(env.ledger().sequence() + ledgers);
}

/// `ttl` starts at `extend_to`. `touch` must leave it alone while more than
/// `threshold` ledgers remain and restore it once only `threshold` do.
fn assert_policy(
    env: &Env,
    what: &str,
    (threshold, extend_to): (u32, u32),
    ttl: impl Fn() -> u32,
    touch: impl Fn(),
) {
    assert_eq!(ttl(), extend_to, "{what}: TTL after the write");
    advance(env, extend_to - threshold - 1);
    touch();
    assert_eq!(ttl(), threshold + 1, "{what}: extended too early");
    advance(env, 1);
    touch();
    assert_eq!(ttl(), extend_to, "{what}: not extended at the threshold");
}

/// `key` spells out the contract's private `DataKey` variant as it is stored:
/// the variant name followed by its fields.
fn assert_persistent(env: &Env, contract: &Address, what: &str, key: Val, touch: impl Fn()) {
    let policy = (PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
    let ttl = || env.as_contract(contract, || env.storage().persistent().get_ttl(&key));
    assert_policy(env, what, policy, ttl, touch);
}

fn assert_instance(env: &Env, contract: &Address, what: &str, touch: impl Fn()) {
    let policy = (INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
    let ttl = || env.as_contract(contract, || env.storage().instance().get_ttl());
    assert_policy(env, what, policy, ttl, touch);
}

fn variant(env: &Env, name: &str) -> Symbol {
    Symbol::new(env, name)
}

#[test]
fn constants_match_the_documented_policy() {
    // docs/ttl.md: extend below 30 days, back up to 90, in 5-second ledgers.
    assert_eq!(DAY_IN_LEDGERS, 17_280);
    assert_eq!(PERSISTENT_THRESHOLD, 518_400);
    assert_eq!(PERSISTENT_EXTEND_TO, 1_555_200);
    assert_eq!(INSTANCE_THRESHOLD, 518_400);
    assert_eq!(INSTANCE_EXTEND_TO, 1_555_200);
}

#[test]
fn registry_entries_follow_the_persistent_policy() {
    let f = setup();
    let key = (variant(&f.env, "Reporter"), f.poster.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.registry.address, "Reporter", key, || {
        f.registry.role_of(&f.poster);
    });

    let f = setup();
    f.registry.top_up_stake(&f.poster, &5);
    let key = (variant(&f.env, "Stake"), f.poster.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.registry.address, "Stake", key, || {
        f.registry.stake_of(&f.poster);
    });

    let f = setup();
    let handle = Some(variant(&f.env, "indexer"));
    f.registry
        .update_reporter_metadata(&f.poster, &handle, &None, &None);
    let key = (variant(&f.env, "Metadata"), f.poster.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.registry.address, "Metadata", key, || {
        f.registry.get_reporter_metadata(&f.poster);
    });
}

#[test]
fn ledger_entries_follow_the_persistent_policy() {
    let tier = Tier::IssuerSigned;

    let f = setup();
    let key = (variant(&f.env, "Asset"), f.sac.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.ledger.address, "Asset", key, || {
        f.ledger.get_asset(&f.sac);
    });

    let f = setup();
    let key = (variant(&f.env, "Assets"),).into_val(&f.env);
    assert_persistent(&f.env, &f.ledger.address, "Assets", key, || {
        f.ledger.asset_reporter_pairs(&None, &1);
    });

    let f = setup();
    let key = (variant(&f.env, "Supply"), f.sac.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.ledger.address, "Supply", key, || {
        f.ledger.get_supply(&f.sac);
    });

    let f = setup();
    let key = (variant(&f.env, "Reporters"), f.sac.clone(), tier).into_val(&f.env);
    assert_persistent(&f.env, &f.ledger.address, "Reporters", key, || {
        f.ledger.coverage(&f.sac, &tier);
    });

    let f = setup();
    let issuer = f.issuer.clone();
    let key = (variant(&f.env, "ReportBy"), f.sac.clone(), tier, issuer).into_val(&f.env);
    assert_persistent(&f.env, &f.ledger.address, "ReportBy", key, || {
        f.ledger.coverage(&f.sac, &tier);
    });

    let f = setup();
    let successor = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&successor);
    f.ledger.alias_asset(&f.sac, &successor);
    let key = (variant(&f.env, "Alias"), f.sac.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.ledger.address, "Alias", key, || {
        f.ledger.get_alias(&f.sac);
    });
}

#[test]
fn vault_balance_follows_the_persistent_policy() {
    let f = setup();
    f.vault.deposit(&f.user, &10);
    let key = (variant(&f.env, "Balance"), f.user.clone()).into_val(&f.env);
    assert_persistent(&f.env, &f.vault.address, "Balance", key, || {
        f.vault.balance(&f.user);
    });
}

#[test]
fn contract_instances_follow_the_instance_policy() {
    let f = setup();
    let name = String::from_str(&f.env, "indexer");
    assert_instance(&f.env, &f.registry.address, "registry", || {
        f.registry
            .set_reporter(&f.poster, &Role::SupplyPoster, &name);
    });

    let f = setup();
    let wasm_hash = BytesN::from_array(&f.env, &[3; 32]);
    assert_instance(&f.env, &f.ledger.address, "ledger", || {
        f.ledger.propose_upgrade(&wasm_hash);
    });

    let f = setup();
    assert_instance(&f.env, &f.vault.address, "vault", || {
        f.vault.deposit(&f.user, &10);
    });
}

// ---- source ---------------------------------------------------------------

const SOURCES: [(&str, &str); 3] = [
    (
        "reporter-registry",
        include_str!("../../reporter-registry/src/lib.rs"),
    ),
    (
        "coverage-ledger",
        include_str!("../../coverage-ledger/src/lib.rs"),
    ),
    ("covered-vault", include_str!("../src/lib.rs")),
];

/// The source with line comments and all whitespace removed, so formatting
/// cannot hide a call.
fn compact(source: &str) -> std::string::String {
    source
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// What is wrong with the `extend_ttl` calls in `source`, and how many it has.
fn check_bumps(source: &str) -> (usize, Vec<std::string::String>) {
    let source = compact(source);
    let mut problems = Vec::new();
    let calls: Vec<usize> = source
        .match_indices(".extend_ttl(")
        .map(|(at, _)| at)
        .collect();
    for &at in &calls {
        let (before, call) = source.split_at(at);
        let suffix = if before.ends_with(".storage().persistent()") {
            "PERSISTENT_THRESHOLD,PERSISTENT_EXTEND_TO"
        } else if before.ends_with(".storage().instance()") {
            "INSTANCE_THRESHOLD,INSTANCE_EXTEND_TO"
        } else {
            problems.push(format!("unknown storage tier before {call:.60}"));
            continue;
        };
        let args = call.split(");").next().unwrap_or(call);
        let args = args.trim_end_matches(',');
        // The character before the constants keeps PERSISTENT from matching
        // as the tail of some longer name.
        let exact = args
            .strip_suffix(suffix)
            .is_some_and(|rest| rest.ends_with('(') || rest.ends_with(','));
        if !exact {
            problems.push(format!("expected {suffix} in {args}"));
        }
    }
    for name in [
        "PERSISTENT_THRESHOLD",
        "PERSISTENT_EXTEND_TO",
        "INSTANCE_THRESHOLD",
        "INSTANCE_EXTEND_TO",
    ] {
        if source.contains(&format!("const{name}:")) {
            problems.push(format!("{name} is redefined locally"));
        }
    }
    (calls.len(), problems)
}

#[test]
fn every_bump_names_the_shared_constants_for_its_tier() {
    for (contract, source) in SOURCES {
        let (calls, problems) = check_bumps(source);
        assert!(calls > 0, "{contract}: no extend_ttl call found");
        assert!(problems.is_empty(), "{contract}: {problems:#?}");
    }
}

#[test]
fn the_source_check_catches_wrong_bumps() {
    let good = "env.storage()\n.persistent()\n.extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);";
    assert_eq!(check_bumps(good), (1, vec![]));
    for bad in [
        // The other tier's constants, swapped order, a literal, a lookalike.
        "env.storage().persistent().extend_ttl(&key, INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);",
        "env.storage().instance().extend_ttl(PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);",
        "env.storage().instance().extend_ttl(INSTANCE_EXTEND_TO, INSTANCE_THRESHOLD);",
        "env.storage().instance().extend_ttl(100, INSTANCE_EXTEND_TO);",
        "env.storage().instance().extend_ttl(MY_INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);",
        "env.storage().temporary().extend_ttl(&key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);",
        "const INSTANCE_THRESHOLD: u32 = 1;",
    ] {
        assert_eq!(check_bumps(bad).1.len(), 1, "not caught: {bad}");
    }
}
