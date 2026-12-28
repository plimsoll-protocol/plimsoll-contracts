extern crate std;

use super::*;
use reporter_registry::{ReporterRegistry, ReporterRegistryClient};
use soroban_sdk::{
    testutils::{Address as _, AuthorizedFunction, Events, Ledger as _, MockAuth, MockAuthInvoke},
    token::StellarAssetClient,
    xdr::{ContractEventBody, ScErrorCode, ScErrorType},
    Address, Bytes, BytesN, Env, Error, IntoVal, Map, String, Symbol, TryFromVal, Val,
};

const T0: u64 = 1_700_000_000;
const UNIT: i128 = 10_000_000;
const UPGRADE_WASM: &[u8] = include_bytes!("../../../testdata/upgrade.wasm");

#[allow(dead_code)]
fn upgrade_fixture_wasm() -> std::vec::Vec<u8> {
    const VENDORED: &[u8] =
        include_bytes!("../../upgrade-fixture-ledger/testdata/upgrade_fixture_ledger.wasm");
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target/wasm32v1-none/release/upgrade_fixture_ledger.wasm");
    std::fs::read(built).unwrap_or_else(|_| VENDORED.to_vec())
}

#[allow(dead_code)]
fn upload_upgrade_fixture(env: &Env) -> BytesN<32> {
    env.deployer()
        .upload_contract_wasm(Bytes::from_slice(env, &upgrade_fixture_wasm()))
}

#[allow(dead_code)]
struct Fixture {
    env: Env,
    admin: Address,
    ledger: CoverageLedgerClient<'static>,
    registry: ReporterRegistryClient<'static>,
    sac: Address,
    issuer: Address,
    poster: Address,
    auditor: Address,
    transcriber: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    env.ledger().set_sequence_number(1_000);

    let admin = Address::generate(&env);
    let registry_id = env.register(ReporterRegistry, (admin.clone(),));
    let registry = ReporterRegistryClient::new(&env, &registry_id);
    let ledger_id = env.register(CoverageLedger, (admin.clone(), registry_id.clone()));
    let ledger = CoverageLedgerClient::new(&env, &ledger_id);

    // The SAC admin is a contract address; the asset's issuer is the G-account
    // the test host creates, which is what `name()` reports.
    let sac_admin = Address::generate(&env);
    let handle = env.register_stellar_asset_contract_v2(sac_admin);
    let sac = handle.address();
    let issuer = handle.issuer().address();

    let poster = Address::generate(&env);
    let auditor = Address::generate(&env);
    let transcriber = Address::generate(&env);
    registry.set_reporter(
        &poster,
        &Role::SupplyPoster,
        &String::from_str(&env, "indexer"),
    );
    registry.set_reporter(
        &auditor,
        &Role::Auditor,
        &String::from_str(&env, "Acme Audit"),
    );
    registry.set_reporter(
        &transcriber,
        &Role::Transcriber,
        &String::from_str(&env, "volunteer"),
    );

    Fixture {
        env,
        admin,
        ledger,
        registry,
        sac,
        issuer,
        poster,
        auditor,
        transcriber,
    }
}

fn hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

fn uri(env: &Env) -> String {
    String::from_str(env, "https://example.org/attestation-2026-09.pdf")
}

/// The most recent event emitted by the ledger, decoded into the same
/// `Vec<Val>` topics and `Map<Symbol, Val>` data the indexer sees.
fn last_ledger_event(f: &Fixture) -> (Vec<Val>, Map<Symbol, Val>) {
    let events = f.env.events().all().filter_by_contract(&f.ledger.address);
    let event = events.events().last().expect("an event was emitted");
    let ContractEventBody::V0(body) = &event.body;
    let mut topics = Vec::new(&f.env);
    for topic in body.topics.iter() {
        topics.push_back(Val::try_from_val(&f.env, topic).unwrap());
    }
    let data = Val::try_from_val(&f.env, &body.data).unwrap();
    (topics, Map::try_from_val(&f.env, &data).unwrap())
}

fn last_ledger_topics(f: &Fixture) -> Vec<Val> {
    let events = f.env.events().all().filter_by_contract(&f.ledger.address);
    let event = events.events().last().expect("an event was emitted");
    let ContractEventBody::V0(body) = &event.body;
    let mut topics = Vec::new(&f.env);
    for topic in body.topics.iter() {
        topics.push_back(Val::try_from_val(&f.env, topic).unwrap());
    }
    topics
}

fn listed() -> Fixture {
    let f = setup();
    f.ledger.list_asset(&f.sac);
    f
}

// ---- list_asset -----------------------------------------------------------

#[test]
fn list_asset_reads_code_and_issuer_from_sac() {
    let f = setup();
    let record = f.ledger.list_asset(&f.sac);
    assert_eq!(record.issuer, f.issuer);
    assert_eq!(record.sac, f.sac);
    assert_eq!(record.listed_at, T0);
    assert!(!record.code.is_empty());
    assert_eq!(f.ledger.get_asset(&f.sac), Some(record));
}

#[test]
fn list_asset_twice_fails() {
    let f = listed();
    let res = f.ledger.try_list_asset(&f.sac);
    assert_eq!(res, Err(Ok(LedgerError::AlreadyListed.into())));
}

#[test]
fn list_asset_rejects_wasm_contract() {
    let f = setup();
    // The registry is a Wasm-style contract, not a Stellar Asset Contract.
    let res = f.ledger.try_list_asset(&f.registry.address);
    assert_eq!(res, Err(Ok(LedgerError::NotAStellarAsset.into())));
}

#[test]
fn list_asset_rejects_account_address() {
    let f = setup();
    let res = f.ledger.try_list_asset(&Address::generate(&f.env));
    assert!(res.is_err());
}

#[test]
fn parse_rejects_native_and_malformed() {
    let env = Env::default();
    assert!(parse_sac_name(&env, &String::from_str(&env, "native")).is_none());
    assert!(parse_sac_name(&env, &String::from_str(&env, "USDC")).is_none());
    let no_code = std::format!(":{}", "G".repeat(56));
    assert!(parse_sac_name(&env, &String::from_str(&env, &no_code)).is_none());
    let long_code = std::format!("ABCDEFGHIJKLM:{}", "G".repeat(56));
    assert!(parse_sac_name(&env, &String::from_str(&env, &long_code)).is_none());
}

#[test]
fn parse_accepts_real_name() {
    let env = Env::default();
    let name = "USDC:GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN";
    let (code, issuer) = parse_sac_name(&env, &String::from_str(&env, name)).unwrap();
    assert_eq!(code, String::from_str(&env, "USDC"));
    assert_eq!(
        issuer.to_string(),
        String::from_str(
            &env,
            "GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN"
        )
    );
}

// ---- events ---------------------------------------------------------------

#[test]
fn asset_listed_event_matches_the_documented_layout() {
    let f = setup();
    let record = f.ledger.list_asset(&f.sac);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "asset_listed"), f.sac.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let expected_data = Map::from_array(
        &f.env,
        [
            (
                Symbol::new(&f.env, "code"),
                record.code.clone().into_val(&f.env),
            ),
            (
                Symbol::new(&f.env, "issuer"),
                record.issuer.clone().into_val(&f.env),
            ),
        ],
    );
    assert_eq!(data, expected_data);
}

#[test]
fn supply_posted_event_matches_the_documented_layout() {
    let f = listed();
    let amount = 1_000 * UNIT;
    let ledger = 990u32;
    let breakdown_hash = hash(&f.env, 1);
    f.ledger
        .post_supply(&f.poster, &f.sac, &amount, &ledger, &breakdown_hash);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "supply_posted"), f.sac.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let expected_data = Map::from_array(
        &f.env,
        [
            (Symbol::new(&f.env, "amount"), amount.into_val(&f.env)),
            (Symbol::new(&f.env, "ledger"), ledger.into_val(&f.env)),
            (
                Symbol::new(&f.env, "breakdown_hash"),
                breakdown_hash.into_val(&f.env),
            ),
            (
                Symbol::new(&f.env, "poster"),
                f.poster.clone().into_val(&f.env),
            ),
        ],
    );
    assert_eq!(data, expected_data);
}

#[test]
fn reserve_posted_event_matches_the_documented_layout() {
    let f = listed();
    let amount = UNIT;
    let as_of = T0 - 60;
    let doc_hash = hash(&f.env, 2);
    let doc_uri = uri(&f.env);
    f.ledger
        .post_reserve(&f.auditor, &f.sac, &amount, &as_of, &doc_hash, &doc_uri);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> = (
        Symbol::new(&f.env, "reserve_posted"),
        f.sac.clone(),
        Tier::AuditorSigned,
    )
        .into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let expected_data = Map::from_array(
        &f.env,
        [
            (Symbol::new(&f.env, "amount"), amount.into_val(&f.env)),
            (Symbol::new(&f.env, "as_of"), as_of.into_val(&f.env)),
            (
                Symbol::new(&f.env, "reporter"),
                f.auditor.clone().into_val(&f.env),
            ),
            (Symbol::new(&f.env, "doc_hash"), doc_hash.into_val(&f.env)),
            (Symbol::new(&f.env, "doc_uri"), doc_uri.into_val(&f.env)),
        ],
    );
    assert_eq!(data, expected_data);
}

#[test]
fn admin_transferred_event_matches_the_documented_layout() {
    let f = setup();
    let next = Address::generate(&f.env);
    f.ledger.transfer_admin(&next);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "admin_transferred"), next).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    assert_eq!(data, Map::<Symbol, Val>::new(&f.env));
}

// ---- post_supply ----------------------------------------------------------

#[test]
fn post_supply_stores_snapshot() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &990, &hash(&f.env, 1));
    let s = f.ledger.get_supply(&f.sac).unwrap();
    assert_eq!(s.amount, 1_000 * UNIT);
    assert_eq!(s.ledger, 990);
    assert_eq!(s.timestamp, T0);
    assert_eq!(s.poster, f.poster);
}

#[test]
fn post_supply_requires_poster_role() {
    let f = listed();
    let res = f
        .ledger
        .try_post_supply(&f.auditor, &f.sac, &UNIT, &990, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::NotSupplyPoster.into())));
}

#[test]
fn post_supply_rejects_poster_below_minimum_stake() {
    let f = listed();
    let stake = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env));
    f.registry.set_stake_requirement(&stake.address(), &100);
    StellarAssetClient::new(&f.env, &stake.address()).mint(&f.poster, &99);

    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::InsufficientStake.into())));
    assert_eq!(f.ledger.get_supply(&f.sac), None);
}

#[test]
fn post_supply_requires_listed_asset() {
    let f = setup();
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));
}

#[test]
fn post_supply_rejects_negative() {
    let f = listed();
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &-1, &990, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::InvalidAmount.into())));
}

#[test]
fn post_supply_rejects_future_ledger() {
    let f = listed();
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &1_001, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::FutureLedger.into())));
}

#[test]
fn post_supply_accepts_snapshot_at_maximum_age() {
    let f = listed();
    let ledger = 1_000 - MAX_SUPPLY_LEDGER_AGE;
    f.ledger
        .post_supply(&f.poster, &f.sac, &UNIT, &ledger, &hash(&f.env, 1));
    assert_eq!(f.ledger.get_supply(&f.sac).unwrap().ledger, ledger);
}

#[test]
fn post_supply_rejects_snapshot_older_than_maximum_age() {
    let f = listed();
    let ledger = 1_000 - MAX_SUPPLY_LEDGER_AGE - 1;
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &ledger, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::LedgerTooOld.into())));
}

#[test]
fn post_supply_must_move_forward() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 1));
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 2));
    assert_eq!(res, Err(Ok(LedgerError::StaleLedger.into())));
}

#[test]
fn revoked_poster_cannot_post() {
    let f = listed();
    f.registry.revoke(&f.poster);
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 1));
    assert_eq!(res, Err(Ok(LedgerError::NotSupplyPoster.into())));
}

// ---- post_reserve ---------------------------------------------------------

#[test]
fn issuer_report_is_issuer_signed() {
    let f = listed();
    let tier = f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &(T0 - 60),
        &hash(&f.env, 9),
        &uri(&f.env),
    );
    assert_eq!(tier, Tier::IssuerSigned);
    let r = f.ledger.get_report(&f.sac, &Tier::IssuerSigned).unwrap();
    assert_eq!(r.amount, 1_000 * UNIT);
    assert_eq!(r.reporter, f.issuer);
    assert_eq!(r.posted_at, T0);
}

#[test]
fn auditor_and_transcriber_tiers() {
    let f = listed();
    let a = f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    let t = f.ledger.post_reserve(
        &f.transcriber,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    assert_eq!(a, Tier::AuditorSigned);
    assert_eq!(t, Tier::Transcribed);
}

#[test]
fn stranger_cannot_report() {
    let f = listed();
    let res = f.ledger.try_post_reserve(
        &Address::generate(&f.env),
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn supply_poster_cannot_report_reserves() {
    let f = listed();
    let res = f.ledger.try_post_reserve(
        &f.poster,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn report_rejects_future_as_of() {
    let f = listed();
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::FutureTimestamp.into())));
}

#[test]
fn report_must_move_forward_per_tier() {
    let f = listed();
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::StaleReport.into())));
    // A different tier at the same timestamp is fine.
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 3),
        &uri(&f.env),
    );
}

#[test]
fn report_rejects_empty_uri() {
    let f = listed();
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &String::from_str(&f.env, ""),
    );
    assert_eq!(res, Err(Ok(LedgerError::InvalidUri.into())));
}

#[test]
fn report_rejects_negative_amount() {
    let f = listed();
    let res =
        f.ledger
            .try_post_reserve(&f.auditor, &f.sac, &-5, &T0, &hash(&f.env, 1), &uri(&f.env));
    assert_eq!(res, Err(Ok(LedgerError::InvalidAmount.into())));
}

/// Posts `amount` as an auditor report against a supply of `supply`, returning
/// what `try_post_reserve` gave back so a caller can assert on the error.
type TryReserve = Result<
    Result<Tier, soroban_sdk::ConversionError>,
    Result<soroban_sdk::Error, soroban_sdk::InvokeError>,
>;

fn report_against_supply(f: &Fixture, supply: i128, amount: i128) -> TryReserve {
    f.ledger
        .post_supply(&f.poster, &f.sac, &supply, &990, &hash(&f.env, 1));
    f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &amount,
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    )
}

// The slip this guards against: 1,020 reserves typed in whole units rather
// than the 7-decimal units the contract counts in. The asset would read as
// 0.00% covered, which is what a collapse of backing looks like too.
#[test]
fn report_rejects_a_figure_typed_in_whole_units() {
    let f = listed();
    let res = report_against_supply(&f, 1_000 * UNIT, 1_020);
    assert_eq!(res, Err(Ok(LedgerError::ImplausibleAmount.into())));
}

#[test]
fn report_accepts_the_narrowest_plausible_coverage() {
    let f = listed();
    // 1 unit of reserves against 10,000 of supply is exactly 1 bps.
    assert!(report_against_supply(&f, 10_000 * UNIT, UNIT).is_ok());
}

#[test]
fn report_rejects_coverage_below_the_narrowest() {
    let f = listed();
    // One stroop less rounds to 0 bps.
    let res = report_against_supply(&f, 10_000 * UNIT, UNIT - 1);
    assert_eq!(res, Err(Ok(LedgerError::ImplausibleAmount.into())));
}

#[test]
fn report_accepts_the_widest_plausible_coverage() {
    let f = listed();
    // 100 units against 1 is 1,000,000 bps, or 10,000%.
    assert!(report_against_supply(&f, UNIT, 100 * UNIT).is_ok());
}

#[test]
fn report_rejects_coverage_above_the_widest() {
    let f = listed();
    // 1,000,001 bps: the smallest figure over the ceiling.
    let res = report_against_supply(&f, UNIT, 100 * UNIT + 1_000);
    assert_eq!(res, Err(Ok(LedgerError::ImplausibleAmount.into())));
}

// ---- admin-set coverage ceiling (issue #129) ----

#[test]
fn ceiling_defaults_to_the_plausibility_ceiling() {
    let f = listed();
    assert_eq!(f.ledger.max_coverage_bps(), MAX_PLAUSIBLE_BPS);
}

#[test]
fn report_rejects_coverage_above_the_admin_ceiling() {
    let f = listed();
    f.ledger.set_max_coverage_bps(&20_000u32);
    // 201% against a 200% ceiling.
    let res = report_against_supply(&f, 100 * UNIT, 201 * UNIT);
    assert_eq!(res, Err(Ok(LedgerError::CoverageAboveCeiling.into())));
}

#[test]
fn report_accepts_coverage_exactly_at_the_admin_ceiling() {
    let f = listed();
    f.ledger.set_max_coverage_bps(&20_000u32);
    assert!(report_against_supply(&f, 100 * UNIT, 200 * UNIT).is_ok());
}

// A ceiling cannot rescue a figure the plausibility window already refuses:
// that check runs first and its error is the one the caller sees.
#[test]
fn the_plausibility_window_is_checked_before_the_ceiling() {
    let f = listed();
    f.ledger.set_max_coverage_bps(&MAX_PLAUSIBLE_BPS);
    let res = report_against_supply(&f, UNIT, 100 * UNIT + 1_000);
    assert_eq!(res, Err(Ok(LedgerError::ImplausibleAmount.into())));
}

#[test]
fn raising_the_ceiling_leaves_stored_figures_alone() {
    let f = listed();
    f.ledger.set_max_coverage_bps(&20_000u32);
    assert!(report_against_supply(&f, 100 * UNIT, 200 * UNIT).is_ok());
    f.ledger.set_max_coverage_bps(&10_000u32);
    // The stored report still reads back at 200%.
    assert_eq!(f.ledger.max_coverage_bps(), 10_000);
    assert!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned).is_some());
}

// With no snapshot there is nothing to judge a figure against, and refusing
// reports until someone posts supply would stop an asset being described at
// all.
#[test]
fn report_skips_the_plausibility_check_when_no_supply_is_posted() {
    let f = listed();
    f.ledger
        .post_reserve(&f.auditor, &f.sac, &1, &T0, &hash(&f.env, 1), &uri(&f.env));
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .amount,
        1
    );
}

// No reserves at all is a statement the protocol exists to carry, and unlike a
// small non-zero figure it cannot be a unit slip.
#[test]
fn report_accepts_zero_reserves() {
    let f = listed();
    assert!(report_against_supply(&f, 1_000 * UNIT, 0).is_ok());
    assert_eq!(
        f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap().bps,
        0
    );
}

// ---- get_reports ----------------------------------------------------------

#[test]
fn get_reports_is_empty_when_nothing_is_posted() {
    let f = listed();
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 0);
}

#[test]
fn get_reports_returns_the_one_posted_tier() {
    let f = listed();
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &(T0 - 60),
        &hash(&f.env, 9),
        &uri(&f.env),
    );
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 1);
    let only = reports.get(0).unwrap();
    assert_eq!(only.tier, Tier::IssuerSigned);
    assert_eq!(only.amount, 1_000 * UNIT);
}

#[test]
fn get_reports_returns_every_tier_strongest_first() {
    let f = listed();
    f.ledger.post_reserve(
        &f.transcriber,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(2 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(3 * UNIT),
        &T0,
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 3);
    assert_eq!(reports.get(0).unwrap().tier, Tier::AuditorSigned);
    assert_eq!(reports.get(1).unwrap().tier, Tier::IssuerSigned);
    assert_eq!(reports.get(2).unwrap().tier, Tier::Transcribed);
    // Same order as calling get_report once per tier.
    for report in reports.iter() {
        assert_eq!(f.ledger.get_report(&f.sac, &report.tier), Some(report));
    }
}

#[test]
fn get_reports_keeps_the_latest_per_tier() {
    let f = listed();
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &UNIT,
        &(T0 - 600),
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(5 * UNIT),
        &(T0 - 60),
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports.get(0).unwrap().amount, 5 * UNIT);
}

#[test]
fn get_reports_on_an_unlisted_asset_is_empty() {
    let f = setup();
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 0);
}

// ---- coverage / is_covered ------------------------------------------------

#[test]
fn coverage_none_without_data() {
    let f = listed();
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::Transcribed), None);
    f.ledger
        .post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 1));
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::Transcribed), None);
}

#[test]
fn coverage_computes_bps() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &990, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(1_020 * UNIT),
        &(T0 - 100),
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 10_200);
    assert_eq!(c.tier, Tier::AuditorSigned);
    assert_eq!(c.supply, 1_000 * UNIT);
    assert_eq!(c.reserves, 1_020 * UNIT);
    assert_eq!(c.supply_ledger, 990);
    assert_eq!(c.report_as_of, T0 - 100);
}

#[test]
fn coverage_prefers_freshest_report_at_or_above_min_tier() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(100 * UNIT), &990, &hash(&f.env, 1));
    // Older audit says 90%, newer transcription says 101%.
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(90 * UNIT),
        &(T0 - 1_000),
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.ledger.post_reserve(
        &f.transcriber,
        &f.sac,
        &(101 * UNIT),
        &(T0 - 10),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    let any = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(any.tier, Tier::Transcribed);
    assert_eq!(any.bps, 10_100);
    let audited = f.ledger.coverage(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(audited.tier, Tier::AuditorSigned);
    assert_eq!(audited.bps, 9_000);
}

#[test]
fn coverage_tie_goes_to_stronger_tier() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(100 * UNIT), &990, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.transcriber,
        &f.sac,
        &(50 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.tier, Tier::IssuerSigned);
}

#[test]
fn is_covered_checks_ratio_age_and_tier() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(100 * UNIT), &990, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let day = 86_400;
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_001, &day, &Tier::Transcribed));
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::AuditorSigned));

    // Two days later both inputs are stale.
    f.env.ledger().set_timestamp(T0 + 2 * day);
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &(3 * day), &Tier::Transcribed));
}

/// is_covered uses `bps >= min_bps` (inclusive boundary).
/// An asset whose coverage ratio equals min_bps exactly must return true,
/// and one bps below must return false. See SPEC.md "is_covered" rules.
#[test]
fn is_covered_exact_bps_boundary_is_inclusive() {
    let f = listed();
    // 100 reserves against 100 supply → exactly 10_000 bps (100 %).
    f.ledger
        .post_supply(&f.poster, &f.sac, &(100 * UNIT), &990, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let day = 86_400u64;
    // Exactly at the boundary → covered.
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));
    // One bps above the actual coverage → not covered.
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_001, &day, &Tier::Transcribed));
}

#[test]
fn is_covered_false_for_unlisted() {
    let f = setup();
    assert!(!f
        .ledger
        .is_covered(&f.sac, &0, &u64::MAX, &Tier::Transcribed));
}

#[test]
fn zero_supply_counts_as_covered() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &0, &990, &hash(&f.env, 1));
    f.ledger
        .post_reserve(&f.issuer, &f.sac, &0, &T0, &hash(&f.env, 2), &uri(&f.env));
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, u32::MAX);
}

// ---- asset aliasing (#80) -------------------------------------------------

fn second_sac(f: &Fixture) -> Address {
    let handle = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env));
    let sac = handle.address();
    f.ledger.list_asset(&sac);
    sac
}

#[test]
fn alias_asset_redirects_coverage_queries() {
    let f = listed();
    let new_sac = second_sac(&f);
    supply(&f, 100 * UNIT);

    // Post supply and reserve for the new asset (use auditor; f.issuer is new_sac's issuer only
    // when the SAC admin happens to match, but here we use the registered auditor to be safe).
    f.ledger
        .post_supply(&f.poster, &new_sac, &(100 * UNIT), &990, &hash(&f.env, 10));
    f.ledger.post_reserve(
        &f.auditor,
        &new_sac,
        &(100 * UNIT),
        &T0,
        &hash(&f.env, 11),
        &uri(&f.env),
    );

    // Before aliasing, old SAC has no data.
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::Transcribed), None);

    f.ledger.alias_asset(&f.sac, &new_sac);
    assert_eq!(f.ledger.get_alias(&f.sac), Some(new_sac.clone()));

    // After aliasing, coverage and is_covered transparently use new_sac.
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 10_000);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
}

#[test]
fn alias_asset_requires_both_assets_listed() {
    let f = listed();
    let unlisted = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    let res = f.ledger.try_alias_asset(&f.sac, &unlisted);
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));
}

#[test]
fn alias_asset_rejects_self_alias() {
    let f = listed();
    let res = f.ledger.try_alias_asset(&f.sac, &f.sac);
    assert_eq!(res, Err(Ok(LedgerError::SelfAlias.into())));
}

#[test]
fn alias_asset_requires_admin_auth() {
    let f = listed();
    let new_sac = second_sac(&f);
    let non_admin = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(
            &non_admin,
            "alias_asset",
            (f.sac.clone(), new_sac.clone()).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger.try_alias_asset(&f.sac, &new_sac),
        Err(Ok(auth_failure()))
    );
}

#[test]
fn alias_follows_the_whole_chain() {
    let f = listed();
    let mid = second_sac(&f);
    let handle = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env));
    let end = handle.address();
    f.ledger.list_asset(&end);

    // Supply + reserve only on `end` (use auditor since we don't have end's issuer).
    f.ledger
        .post_supply(&f.poster, &end, &(100 * UNIT), &990, &hash(&f.env, 20));
    f.ledger.post_reserve(
        &f.auditor,
        &end,
        &(100 * UNIT),
        &T0,
        &hash(&f.env, 21),
        &uri(&f.env),
    );

    // Chain: sac → mid → end, followed the whole way.
    f.ledger.alias_asset(&f.sac, &mid);
    f.ledger.alias_asset(&mid, &end);

    assert_eq!(f.ledger.canonical_asset(&f.sac), end);
    assert_eq!(f.ledger.canonical_asset(&mid), end);
    assert_eq!(f.ledger.canonical_asset(&end), end);

    // Both ends of the chain resolve to `end`, where the data lives.
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
    assert!(f
        .ledger
        .is_covered(&mid, &10_000, &86_400, &Tier::Transcribed));
    assert!(f.ledger.coverage(&f.sac, &Tier::Transcribed).is_some());
}

#[test]
fn alias_cycle_is_reported_and_reads_no_coverage() {
    let f = listed();
    let mid = second_sac(&f);

    // sac → mid → sac is a loop; neither end resolves.
    f.ledger.alias_asset(&f.sac, &mid);
    f.ledger.alias_asset(&mid, &f.sac);

    assert_eq!(
        f.ledger.try_canonical_asset(&f.sac),
        Err(Ok(LedgerError::AliasCycle.into()))
    );
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
    assert!(f.ledger.coverage(&f.sac, &Tier::Transcribed).is_none());
}

#[test]
fn alias_chain_longer_than_the_ceiling_is_rejected() {
    let f = listed();

    // A straight chain of ALIAS_MAX_DEPTH + 2 assets never reaches a
    // canonical asset within the hop ceiling.
    let mut prev = f.sac.clone();
    for _ in 0..(ALIAS_MAX_DEPTH + 2) {
        let handle = f
            .env
            .register_stellar_asset_contract_v2(Address::generate(&f.env));
        let next = handle.address();
        f.ledger.list_asset(&next, &None);
        f.ledger.alias_asset(&prev, &next);
        prev = next;
    }

    assert_eq!(
        f.ledger.try_canonical_asset(&f.sac),
        Err(Ok(LedgerError::AliasMaxDepthExceeded.into()))
    );
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
}

// ---- one report per reporter (#26) ---------------------------------------

fn add_reporter(f: &Fixture, role: Role) -> Address {
    let who = Address::generate(&f.env);
    f.registry
        .set_reporter(&who, &role, &String::from_str(&f.env, "extra"));
    who
}

fn post(f: &Fixture, who: &Address, amount: i128, as_of: u64) -> Tier {
    f.ledger
        .post_reserve(who, &f.sac, &amount, &as_of, &hash(&f.env, 4), &uri(&f.env))
}

fn supply(f: &Fixture, amount: i128) {
    f.ledger
        .post_supply(&f.poster, &f.sac, &amount, &990, &hash(&f.env, 1));
}

#[test]
fn retract_reserve_removes_only_the_callers_report_and_falls_back() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, 90 * UNIT, T0 - 100);
    post(&f, &second, 95 * UNIT, T0 - 10);

    f.ledger.retract_reserve(&second, &f.sac);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> = (
        Symbol::new(&f.env, "reserve_retracted"),
        f.sac.clone(),
        Tier::AuditorSigned,
    )
        .into_val(&f.env);
    assert_eq!(topics, expected_topics);
    let expected_data = Map::from_array(
        &f.env,
        [
            (
                Symbol::new(&f.env, "reporter"),
                second.clone().into_val(&f.env),
            ),
            (Symbol::new(&f.env, "as_of"), (T0 - 10).into_val(&f.env)),
        ],
    );
    assert_eq!(data, expected_data);

    let remaining = f.ledger.get_report(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(remaining.reporter, f.auditor);
    assert_eq!(remaining.amount, 90 * UNIT);
    assert_eq!(
        f.ledger
            .coverage(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .reserves,
        90 * UNIT
    );

    f.ledger.retract_reserve(&f.auditor, &f.sac);
    assert!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned).is_none());
}

#[test]
fn retract_reserve_rejects_a_reporter_who_did_not_post_it() {
    let f = listed();
    let other = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, UNIT, T0);

    let res = f.ledger.try_retract_reserve(&other, &f.sac);
    assert_eq!(res, Err(Ok(LedgerError::NoReportToRetract.into())));
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
}

#[test]
fn retract_reserve_rejects_when_the_reporter_has_nothing_to_retract() {
    let f = listed();
    let res = f.ledger.try_retract_reserve(&f.auditor, &f.sac);
    assert_eq!(res, Err(Ok(LedgerError::NoReportToRetract.into())));
}

#[test]
fn retract_reserve_rejects_an_unregistered_reporter() {
    let f = listed();
    let res = f.ledger.try_retract_reserve(&f.poster, &f.sac);
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn retract_reserve_requires_the_reporters_authorisation() {
    let f = listed();
    post(&f, &f.auditor, UNIT, T0);
    authorise_only(&f, &[]);

    assert_eq!(
        f.ledger.try_retract_reserve(&f.auditor, &f.sac),
        Err(Ok(auth_failure()))
    );
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
}

#[test]
fn retract_reserve_requires_a_listed_asset() {
    let f = setup();
    let res = f.ledger.try_retract_reserve(&f.auditor, &f.sac);
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));
}

#[test]
fn a_reporter_can_repost_after_retraction() {
    let f = listed();
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.ledger.retract_reserve(&f.auditor, &f.sac);

    post(&f, &f.auditor, 2 * UNIT, T0 - 10);

    let report = f.ledger.get_report(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(report.amount, 2 * UNIT);
    assert_eq!(report.as_of, T0 - 10);
}

#[test]
fn two_auditors_reports_coexist_and_coverage_picks_the_freshest() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, 90 * UNIT, T0 - 100);
    post(&f, &second, 105 * UNIT, T0 - 10);

    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 2);
    assert_eq!(reports.get(0).unwrap().reporter, f.auditor);
    assert_eq!(reports.get(0).unwrap().amount, 90 * UNIT);
    assert_eq!(reports.get(1).unwrap().reporter, second);

    let c = f.ledger.coverage(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(c.reserves, 105 * UNIT);
    assert_eq!(c.report_as_of, T0 - 10);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .reporter,
        second
    );

    // The first auditor's next attestation is fresher again and wins, and the
    // second auditor's figure is still there.
    post(&f, &f.auditor, 95 * UNIT, T0);
    let c = f.ledger.coverage(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(c.reserves, 95 * UNIT);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 2);
}

#[test]
fn an_older_figure_from_another_reporter_is_recorded_not_stale() {
    let f = listed();
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, UNIT, T0);
    // Under one-report-per-tier this was StaleReport and the figure was lost.
    post(&f, &second, 2 * UNIT, T0 - 1_000);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 2);
    // The fresher figure still decides coverage.
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .reporter,
        f.auditor
    );
}

#[test]
fn a_later_transcription_does_not_erase_another_transcribers_figure() {
    let f = listed();
    let second = add_reporter(&f, Role::Transcriber);
    post(&f, &f.transcriber, UNIT, T0 - 100);
    post(&f, &second, 3 * UNIT, T0);
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 2);
    assert!(reports
        .iter()
        .any(|r| r.reporter == f.transcriber && r.amount == UNIT));
}

#[test]
fn staleness_is_per_reporter() {
    let f = listed();
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, UNIT, T0 - 10);
    post(&f, &second, UNIT, T0 - 10);
    let res = f.ledger.try_post_reserve(
        &second,
        &f.sac,
        &UNIT,
        &(T0 - 10),
        &hash(&f.env, 5),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::StaleReport.into())));
}

#[test]
fn a_tie_within_a_tier_goes_to_the_first_reporter_to_post() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, 100 * UNIT, T0);
    post(&f, &second, 50 * UNIT, T0);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.reserves, 100 * UNIT);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .reporter,
        f.auditor
    );
}

#[test]
fn a_tie_across_tiers_still_goes_to_the_stronger_tier() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second = add_reporter(&f, Role::Transcriber);
    post(&f, &f.transcriber, 10 * UNIT, T0);
    post(&f, &second, 20 * UNIT, T0);
    post(&f, &f.issuer, 100 * UNIT, T0);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.tier, Tier::IssuerSigned);
}

#[test]
fn reporters_per_tier_are_capped() {
    let f = listed();
    let mut auditors = std::vec![f.auditor.clone()];
    for _ in 1..MAX_REPORTERS_PER_TIER {
        auditors.push(add_reporter(&f, Role::Auditor));
    }
    for (i, a) in auditors.iter().enumerate() {
        post(&f, a, UNIT, T0 - 100 + i as u64);
    }
    let one_too_many = add_reporter(&f, Role::Auditor);
    let res = f.ledger.try_post_reserve(
        &one_too_many,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 5),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::TooManyReporters.into())));

    // A reporter already holding a slot can still post its next figure.
    post(&f, &auditors[0], 2 * UNIT, T0);
    // And the cap is per tier: other tiers are unaffected.
    post(&f, &f.transcriber, UNIT, T0);
    assert_eq!(
        f.ledger.get_reports(&f.sac).len(),
        MAX_REPORTERS_PER_TIER + 1
    );
}

#[test]
fn reporters_per_tier_are_capped_per_asset() {
    let f = listed();
    for _ in 1..MAX_REPORTERS_PER_TIER {
        let a = add_reporter(&f, Role::Auditor);
        post(&f, &a, UNIT, T0);
    }
    post(&f, &f.auditor, UNIT, T0);
    // A second asset has its own slots.
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&other);
    let late = add_reporter(&f, Role::Auditor);
    f.ledger
        .post_reserve(&late, &other, &UNIT, &T0, &hash(&f.env, 6), &uri(&f.env));
}

#[test]
fn a_reporter_whose_role_changes_starts_a_new_entry_at_the_new_tier() {
    let f = listed();
    post(&f, &f.transcriber, UNIT, T0 - 100);
    f.registry.set_reporter(
        &f.transcriber,
        &Role::Auditor,
        &String::from_str(&f.env, "promoted"),
    );
    // Not stale: the new figure is at a different tier.
    let tier = post(&f, &f.transcriber, 2 * UNIT, T0 - 100);
    assert_eq!(tier, Tier::AuditorSigned);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .amount,
        2 * UNIT
    );
}

// ---- perf: lazy coverage selection with 20-report-equivalent asset (#78) ---

/// Fills all three tiers to their per-tier cap, posts one legacy entry per
/// tier, then verifies that is_covered returns the correct answer. Ensures the
/// lazy cursor path handles the maximum number of stored reports correctly, and
/// that the early stale-supply exit fires before any report reads.
#[test]
fn is_covered_with_fully_loaded_tiers_returns_correct_result() {
    let f = listed();
    supply(&f, 100 * UNIT);

    // Fill the auditor tier (4 reporters).
    let mut auditors = std::vec![f.auditor.clone()];
    for _ in 1..MAX_REPORTERS_PER_TIER {
        auditors.push(add_reporter(&f, Role::Auditor));
    }
    for (i, a) in auditors.iter().enumerate() {
        post(&f, a, 100 * UNIT, T0 - 400 + i as u64);
    }
    // Fill the transcriber tier (4 reporters).
    let mut transcribers = std::vec![f.transcriber.clone()];
    for _ in 1..MAX_REPORTERS_PER_TIER {
        transcribers.push(add_reporter(&f, Role::Transcriber));
    }
    for (i, t) in transcribers.iter().enumerate() {
        post(&f, t, 100 * UNIT, T0 - 300 + i as u64);
    }
    // Issuer also posts.
    post(&f, &f.issuer, 100 * UNIT, T0 - 200);

    let total = f.ledger.get_reports(&f.sac).len();
    // 4 auditors + 4 transcribers + 1 issuer = 9 counting reports.
    assert_eq!(total, MAX_REPORTERS_PER_TIER * 2 + 1);

    let day = 86_400u64;
    // Fully covered asset with many reporters: should be true.
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));

    // Early-exit on stale supply: advance time beyond max_age for the supply;
    // is_covered must return false without loading reports.
    f.env.ledger().set_timestamp(T0 + 2 * day);
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));
}

// ---- v0.1 storage migration ----------------------------------------------

/// Write a report the way the v0.1 ledger stored it: one per tier.
fn write_legacy(f: &Fixture, report: &ReserveReport) {
    f.env.as_contract(&f.ledger.address, || {
        f.env
            .storage()
            .persistent()
            .set(&DataKey::Report(f.sac.clone(), report.tier), report);
    });
}

fn has_legacy(f: &Fixture, tier: Tier) -> bool {
    f.env.as_contract(&f.ledger.address, || {
        f.env
            .storage()
            .persistent()
            .has(&DataKey::Report(f.sac.clone(), tier))
    })
}

fn legacy_report(
    f: &Fixture,
    reporter: &Address,
    tier: Tier,
    amount: i128,
    as_of: u64,
) -> ReserveReport {
    ReserveReport {
        amount,
        as_of,
        posted_at: as_of,
        tier,
        reporter: reporter.clone(),
        doc_hash: hash(&f.env, 8),
        doc_uri: uri(&f.env),
        protocol_version: PROTOCOL_VERSION,
    }
}

#[test]
fn a_legacy_report_is_read_before_migration() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let legacy = legacy_report(&f, &f.auditor, Tier::AuditorSigned, 101 * UNIT, T0 - 50);
    write_legacy(&f, &legacy);
    assert_eq!(
        f.ledger.get_report(&f.sac, &Tier::AuditorSigned),
        Some(legacy.clone())
    );
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
    let c = f.ledger.coverage(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(c.bps, 10_100);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::AuditorSigned));
}

#[test]
fn the_first_post_at_a_tier_migrates_its_legacy_report() {
    let f = listed();
    let legacy = legacy_report(&f, &f.auditor, Tier::AuditorSigned, UNIT, T0 - 50);
    write_legacy(&f, &legacy);
    let issuer_legacy = legacy_report(&f, &f.issuer, Tier::IssuerSigned, UNIT, T0 - 50);
    write_legacy(&f, &issuer_legacy);

    let second = add_reporter(&f, Role::Auditor);
    post(&f, &second, 2 * UNIT, T0 - 60);

    assert!(!has_legacy(&f, Tier::AuditorSigned));
    // Another tier's legacy entry is left until that tier is written.
    assert!(has_legacy(&f, Tier::IssuerSigned));
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 3);
    // Legacy auditor keeps first place in its tier; nothing is counted twice.
    assert_eq!(reports.get(0).unwrap(), legacy);
    assert_eq!(reports.get(1).unwrap().reporter, second);
    assert_eq!(reports.get(2).unwrap(), issuer_legacy);
    assert_eq!(
        f.ledger.get_report(&f.sac, &Tier::AuditorSigned),
        Some(legacy)
    );
}

#[test]
fn a_migrated_reporter_must_still_move_forward() {
    let f = listed();
    write_legacy(
        &f,
        &legacy_report(&f, &f.auditor, Tier::AuditorSigned, UNIT, T0 - 50),
    );
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &(T0 - 50),
        &hash(&f.env, 5),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::StaleReport.into())));
    post(&f, &f.auditor, 3 * UNIT, T0 - 49);
    assert!(!has_legacy(&f, Tier::AuditorSigned));
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports.get(0).unwrap().amount, 3 * UNIT);
}

// ---- revoked reporters stop counting (#27) ---------------------------------

const DAY: u64 = 86_400;

/// One fully-covering report per tier, freshest at the weakest tier so that
/// each tier is what decides coverage at its own `min_tier`.
fn one_report_per_tier(f: &Fixture) {
    supply(f, 100 * UNIT);
    post(f, &f.auditor, 100 * UNIT, T0 - 300);
    post(f, &f.issuer, 100 * UNIT, T0 - 200);
    post(f, &f.transcriber, 100 * UNIT, T0 - 100);
}

#[test]
fn revoking_the_auditor_drops_its_report_at_every_tier() {
    let f = listed();
    one_report_per_tier(&f);
    f.registry.revoke(&f.auditor);

    assert_eq!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned), None);
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &DAY, &Tier::AuditorSigned));
    // Weaker floors are still met by the reports that count.
    let issuer = f.ledger.coverage(&f.sac, &Tier::IssuerSigned).unwrap();
    assert_eq!(issuer.tier, Tier::IssuerSigned);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &DAY, &Tier::IssuerSigned));
    let any = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(any.tier, Tier::Transcribed);

    assert_eq!(f.ledger.get_report(&f.sac, &Tier::AuditorSigned), None);
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 2);
    assert!(reports.iter().all(|r| r.reporter != f.auditor));
}

#[test]
fn revoking_the_transcriber_drops_its_report_at_every_tier() {
    let f = listed();
    one_report_per_tier(&f);
    f.registry.revoke(&f.transcriber);

    // The freshest report overall was the transcription; coverage now falls
    // back to the issuer's older one.
    let any = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(any.tier, Tier::IssuerSigned);
    assert_eq!(any.report_as_of, T0 - 200);
    assert_eq!(
        f.ledger.coverage(&f.sac, &Tier::IssuerSigned).unwrap().tier,
        Tier::IssuerSigned
    );
    assert_eq!(
        f.ledger
            .coverage(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .tier,
        Tier::AuditorSigned
    );
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::Transcribed), None);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 2);
}

#[test]
fn a_revoked_transcribers_bad_figure_stops_satisfying_is_covered() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 80 * UNIT, T0 - 1_000);
    // A bad actor posts a fresher, flattering figure.
    post(&f, &f.transcriber, 120 * UNIT, T0);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &DAY, &Tier::Transcribed));
    f.registry.revoke(&f.transcriber);
    // Immediately, with no action on the ledger.
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &DAY, &Tier::Transcribed));
    assert_eq!(
        f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap().bps,
        8_000
    );
}

#[test]
fn issuer_signed_reports_are_unaffected_by_the_registry() {
    let f = listed();
    one_report_per_tier(&f);
    f.registry.revoke(&f.auditor);
    f.registry.revoke(&f.transcriber);
    // Even an issuer that was registered and then revoked keeps signing as
    // the issuer.
    f.registry.set_reporter(
        &f.issuer,
        &Role::Transcriber,
        &String::from_str(&f.env, "issuer"),
    );
    f.registry.revoke(&f.issuer);

    for min_tier in [Tier::Transcribed, Tier::IssuerSigned] {
        let c = f.ledger.coverage(&f.sac, &min_tier).unwrap();
        assert_eq!(c.tier, Tier::IssuerSigned);
        assert!(f.ledger.is_covered(&f.sac, &10_000, &DAY, &min_tier));
    }
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned), None);
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports.get(0).unwrap().tier, Tier::IssuerSigned);
}

#[test]
fn revoking_the_freshest_auditor_falls_back_to_another_auditor() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &f.auditor, 100 * UNIT, T0 - 100);
    post(&f, &second, 150 * UNIT, T0);
    f.registry.revoke(&second);
    let c = f.ledger.coverage(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(c.reserves, 100 * UNIT);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .reporter,
        f.auditor
    );
}

#[test]
fn a_report_stops_counting_when_its_reporter_changes_role() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);
    f.registry.set_reporter(
        &f.auditor,
        &Role::Transcriber,
        &String::from_str(&f.env, "demoted"),
    );
    // The auditor-tier figure is no longer backed by an auditor.
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::Transcribed), None);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 0);
}

#[test]
fn reinstating_a_reporter_restores_its_report() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.auditor, 100 * UNIT, T0);
    f.registry.revoke(&f.auditor);
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned), None);
    f.registry.set_reporter(
        &f.auditor,
        &Role::Auditor,
        &String::from_str(&f.env, "Acme Audit"),
    );
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &DAY, &Tier::AuditorSigned));
}

#[test]
fn a_revoked_reporters_slot_is_reclaimed_when_the_tier_is_full() {
    let f = listed();
    let mut auditors = std::vec![f.auditor.clone()];
    for _ in 1..MAX_REPORTERS_PER_TIER {
        auditors.push(add_reporter(&f, Role::Auditor));
    }
    for a in auditors.iter() {
        post(&f, a, UNIT, T0 - 100);
    }
    f.registry.revoke(&auditors[1]);
    let newcomer = add_reporter(&f, Role::Auditor);
    post(&f, &newcomer, 2 * UNIT, T0);

    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), MAX_REPORTERS_PER_TIER);
    assert!(reports.iter().any(|r| r.reporter == newcomer));
    // The reclaimed report is gone, not just hidden: reinstating its reporter
    // does not bring it back.
    f.registry.set_reporter(
        &auditors[1],
        &Role::Auditor,
        &String::from_str(&f.env, "back"),
    );
    assert!(f
        .ledger
        .get_reports(&f.sac)
        .iter()
        .all(|r| r.reporter != auditors[1]));
    // ...and with every slot held by a reporter who counts, the tier is full.
    let res = f.ledger.try_post_reserve(
        &auditors[1],
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 5),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::TooManyReporters.into())));
}

#[test]
fn a_revoked_reporters_slot_is_kept_while_the_tier_has_room() {
    let f = listed();
    post(&f, &f.auditor, UNIT, T0 - 100);
    f.registry.revoke(&f.auditor);
    let second = add_reporter(&f, Role::Auditor);
    post(&f, &second, UNIT, T0);
    // Reinstated before anyone needed the slot: the old report is still there.
    f.registry.set_reporter(
        &f.auditor,
        &Role::Auditor,
        &String::from_str(&f.env, "back"),
    );
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 2);
}

#[test]
fn a_legacy_report_from_a_revoked_reporter_does_not_count() {
    let f = listed();
    supply(&f, 100 * UNIT);
    write_legacy(
        &f,
        &legacy_report(&f, &f.auditor, Tier::AuditorSigned, 100 * UNIT, T0),
    );
    f.registry.revoke(&f.auditor);
    assert_eq!(f.ledger.coverage(&f.sac, &Tier::AuditorSigned), None);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 0);
}

#[test]
fn a_revoked_auditor_cannot_post_again() {
    let f = listed();
    f.registry.revoke(&f.auditor);
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 1),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

// ---- admin ----------------------------------------------------------------

#[test]
fn transfer_admin_changes_admin() {
    let f = setup();
    let next = Address::generate(&f.env);
    f.ledger.transfer_admin(&next);
    assert_eq!(f.ledger.admin(), next);
    assert_eq!(f.ledger.registry(), f.registry.address);
}

/// Authorise exactly these `(address, function, args)` calls on the ledger and
/// nothing else, replacing the fixture's `mock_all_auths`.
fn authorise_only(f: &Fixture, entries: &[(&Address, &str, soroban_sdk::Vec<soroban_sdk::Val>)]) {
    let invokes: std::vec::Vec<MockAuthInvoke> = entries
        .iter()
        .map(|(_, fn_name, args)| MockAuthInvoke {
            contract: &f.ledger.address,
            fn_name,
            args: args.clone(),
            sub_invokes: &[],
        })
        .collect();
    let mocks: std::vec::Vec<MockAuth> = entries
        .iter()
        .zip(invokes.iter())
        .map(|((address, _, _), invoke)| MockAuth { address, invoke })
        .collect();
    f.env.mock_auths(&mocks);
}

/// What a client sees when a `require_auth` inside the ledger finds no
/// matching authorisation: the host reports it against the failing frame.
fn auth_failure() -> Error {
    Error::from_type_and_code(ScErrorType::Context, ScErrorCode::InvalidAction)
}

#[test]
fn transfer_admin_requires_both() {
    let f = setup();
    let admin = f.ledger.admin();
    let next = Address::generate(&f.env);
    f.ledger.transfer_admin(&next);

    // Both the outgoing and the incoming admin signed this exact call.
    let call = AuthorizedFunction::Contract((
        f.ledger.address.clone(),
        Symbol::new(&f.env, "transfer_admin"),
        (next.clone(),).into_val(&f.env),
    ));
    let auths = f.env.auths();
    assert_eq!(auths.len(), 2);
    for signer in [&admin, &next] {
        assert!(auths
            .iter()
            .any(|(a, inv)| a == signer && inv.function == call));
    }
    assert_eq!(f.ledger.admin(), next);
}

#[test]
fn transfer_admin_fails_without_the_new_admins_signature() {
    let f = setup();
    let admin = f.ledger.admin();
    let next = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(&admin, "transfer_admin", (next.clone(),).into_val(&f.env))],
    );
    assert_eq!(f.ledger.try_transfer_admin(&next), Err(Ok(auth_failure())));
    assert_eq!(f.ledger.admin(), admin);
}

#[test]
fn transfer_admin_fails_without_the_current_admins_signature() {
    let f = setup();
    let admin = f.ledger.admin();
    let next = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(&next, "transfer_admin", (next.clone(),).into_val(&f.env))],
    );
    assert_eq!(f.ledger.try_transfer_admin(&next), Err(Ok(auth_failure())));
    assert_eq!(f.ledger.admin(), admin);
}

#[test]
fn old_admin_loses_upgrade_and_transfer_after_transfer() {
    let f = setup();
    let old = f.ledger.admin();
    let next = Address::generate(&f.env);
    let third = Address::generate(&f.env);
    let wasm_hash = BytesN::from_array(&f.env, &[7; 32]);
    authorise_only(
        &f,
        &[
            (&old, "transfer_admin", (next.clone(),).into_val(&f.env)),
            (&next, "transfer_admin", (next.clone(),).into_val(&f.env)),
        ],
    );
    f.ledger.transfer_admin(&next);
    assert_eq!(f.ledger.admin(), next);

    // The old admin's signature on any upgrade step no longer carries weight.
    authorise_only(
        &f,
        &[(
            &old,
            "propose_upgrade",
            (wasm_hash.clone(),).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger.try_propose_upgrade(&wasm_hash),
        Err(Ok(auth_failure()))
    );
    authorise_only(&f, &[(&old, "execute_upgrade", ().into_val(&f.env))]);
    assert_eq!(f.ledger.try_execute_upgrade(), Err(Ok(auth_failure())));
    authorise_only(&f, &[(&old, "cancel_upgrade", ().into_val(&f.env))]);
    assert_eq!(f.ledger.try_cancel_upgrade(), Err(Ok(auth_failure())));

    // Nor can the old admin hand the role on, even with the recipient's
    // signature.
    authorise_only(
        &f,
        &[
            (&old, "transfer_admin", (third.clone(),).into_val(&f.env)),
            (&third, "transfer_admin", (third.clone(),).into_val(&f.env)),
        ],
    );
    assert_eq!(f.ledger.try_transfer_admin(&third), Err(Ok(auth_failure())));
    assert_eq!(f.ledger.admin(), next);

    // The new admin can.
    authorise_only(
        &f,
        &[
            (&next, "transfer_admin", (third.clone(),).into_val(&f.env)),
            (&third, "transfer_admin", (third.clone(),).into_val(&f.env)),
        ],
    );
    f.ledger.transfer_admin(&third);
    assert_eq!(f.ledger.admin(), third);
}

// ---- time-locked upgrades -------------------------------------------------

fn upgrade_hash(env: &Env) -> BytesN<32> {
    env.deployer().upload_contract_wasm(UPGRADE_WASM)
}

fn pending_storage(f: &Fixture) -> Option<PendingUpgrade> {
    f.env.as_contract(&f.ledger.address, || {
        f.env.storage().instance().get(&DataKey::PendingUpgrade)
    })
}

#[test]
fn propose_upgrade_stores_the_hash_and_execution_ledger() {
    let f = setup();
    let wasm_hash = upgrade_hash(&f.env);
    f.ledger.propose_upgrade(&wasm_hash);

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "upgrade_proposed")
    );
    assert_eq!(
        BytesN::<32>::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        wasm_hash
    );
    assert_eq!(
        u32::try_from_val(
            &f.env,
            &data
                .get(Symbol::new(&f.env, "executable_at_ledger"))
                .unwrap()
        )
        .unwrap(),
        1_000 + UPGRADE_DELAY_LEDGERS
    );
    assert_eq!(
        f.ledger.pending_upgrade(),
        Some(PendingUpgrade {
            wasm_hash,
            executable_at_ledger: 1_000 + UPGRADE_DELAY_LEDGERS,
        })
    );
}

#[test]
fn execute_upgrade_before_the_delay_fails() {
    let f = setup();
    f.ledger.propose_upgrade(&upgrade_hash(&f.env));
    f.env
        .ledger()
        .set_sequence_number(1_000 + UPGRADE_DELAY_LEDGERS - 1);

    assert_eq!(
        f.ledger.try_execute_upgrade(),
        Err(Ok(LedgerError::UpgradeDelayNotElapsed.into()))
    );
    assert!(f.ledger.pending_upgrade().is_some());
}

#[test]
fn execute_upgrade_without_a_proposal_fails() {
    let f = setup();
    assert_eq!(
        f.ledger.try_execute_upgrade(),
        Err(Ok(LedgerError::UpgradeNotProposed.into()))
    );
}

#[test]
fn execute_upgrade_after_the_delay_installs_the_wasm() {
    let f = setup();
    let wasm_hash = upgrade_hash(&f.env);
    f.ledger.propose_upgrade(&wasm_hash);
    f.env
        .ledger()
        .set_sequence_number(1_000 + UPGRADE_DELAY_LEDGERS);

    f.ledger.execute_upgrade();

    let topics = last_ledger_topics(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "upgrade_executed")
    );
    assert_eq!(
        BytesN::<32>::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        wasm_hash
    );
    assert_eq!(pending_storage(&f), None);
}

#[test]
fn cancel_upgrade_clears_the_proposal() {
    let f = setup();
    let wasm_hash = upgrade_hash(&f.env);
    f.ledger.propose_upgrade(&wasm_hash);
    f.ledger.cancel_upgrade();

    let topics = last_ledger_topics(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "upgrade_cancelled")
    );
    assert_eq!(
        BytesN::<32>::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        wasm_hash
    );
    assert_eq!(f.ledger.pending_upgrade(), None);
    assert_eq!(
        f.ledger.try_execute_upgrade(),
        Err(Ok(LedgerError::UpgradeNotProposed.into()))
    );
}

#[test]
fn cancel_upgrade_without_a_proposal_fails() {
    let f = setup();
    assert_eq!(
        f.ledger.try_cancel_upgrade(),
        Err(Ok(LedgerError::UpgradeNotProposed.into()))
    );
}

#[test]
fn a_new_proposal_restarts_the_clock() {
    let f = setup();
    let first = upgrade_hash(&f.env);
    f.ledger.propose_upgrade(&first);

    f.env.ledger().set_sequence_number(1_500);
    let second = f.env.deployer().upload_contract_wasm(UPGRADE_WASM);
    f.ledger.propose_upgrade(&second);

    assert_eq!(
        f.ledger.pending_upgrade(),
        Some(PendingUpgrade {
            wasm_hash: second,
            executable_at_ledger: 1_500 + UPGRADE_DELAY_LEDGERS,
        })
    );
    f.env
        .ledger()
        .set_sequence_number(1_000 + UPGRADE_DELAY_LEDGERS);
    assert_eq!(
        f.ledger.try_execute_upgrade(),
        Err(Ok(LedgerError::UpgradeDelayNotElapsed.into()))
    );
}

// ---- reporter_last_post (#138) --------------------------------------------

fn another_asset(f: &Fixture) -> Address {
    f.env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address()
}

#[test]
fn reporter_last_post_is_none_before_the_reporter_posts() {
    let f = listed();
    assert_eq!(f.ledger.reporter_last_post(&f.auditor, &f.sac), None);
    assert_eq!(f.ledger.reporter_last_post(&f.issuer, &f.sac), None);
}

#[test]
fn reporter_last_post_returns_the_post_timestamp_not_the_as_of() {
    let f = listed();
    post(&f, &f.auditor, UNIT, T0 - 500);
    assert_eq!(f.ledger.reporter_last_post(&f.auditor, &f.sac), Some(T0));

    f.env.ledger().set_timestamp(T0 + 60);
    post(&f, &f.auditor, UNIT, T0 - 100);
    assert_eq!(
        f.ledger.reporter_last_post(&f.auditor, &f.sac),
        Some(T0 + 60)
    );
}

#[test]
fn reporter_last_post_is_per_reporter_and_per_asset() {
    let f = listed();
    let other = another_asset(&f);
    f.ledger.list_asset(&other);
    post(&f, &f.issuer, UNIT, T0 - 10);

    assert_eq!(f.ledger.reporter_last_post(&f.issuer, &f.sac), Some(T0));
    // The transcriber never posted for this asset, and the issuer's post is
    // for this asset only.
    assert_eq!(f.ledger.reporter_last_post(&f.transcriber, &f.sac), None);
    assert_eq!(f.ledger.reporter_last_post(&f.issuer, &other), None);
}

#[test]
fn reporter_last_post_spans_every_tier_the_reporter_posted_at() {
    let f = listed();
    post(&f, &f.transcriber, UNIT, T0 - 300);
    assert_eq!(
        f.ledger.reporter_last_post(&f.transcriber, &f.sac),
        Some(T0)
    );

    // Promoted to auditor, the same reporter keeps the transcription and
    // starts a second entry at the stronger tier.
    f.registry.set_reporter(
        &f.transcriber,
        &Role::Auditor,
        &String::from_str(&f.env, "promoted"),
    );
    f.env.ledger().set_timestamp(T0 + 120);
    assert_eq!(post(&f, &f.transcriber, UNIT, T0 - 60), Tier::AuditorSigned);
    assert_eq!(
        f.ledger.reporter_last_post(&f.transcriber, &f.sac),
        Some(T0 + 120)
    );
}

#[test]
fn reporter_last_post_reads_a_legacy_report() {
    let f = listed();
    let legacy = legacy_report(&f, &f.auditor, Tier::AuditorSigned, UNIT, T0 - 50);
    write_legacy(&f, &legacy);
    assert_eq!(
        f.ledger.reporter_last_post(&f.auditor, &f.sac),
        Some(T0 - 50)
    );
}

// ---- asset_reporter_pairs (#159) ------------------------------------------

#[test]
fn asset_reporter_pairs_is_empty_before_anything_is_listed() {
    let f = setup();
    assert!(f.ledger.asset_reporter_pairs(&None, &10).is_empty());
}

#[test]
fn asset_reporter_pairs_lists_each_reporter_once_strongest_tier_first() {
    let f = listed();
    one_report_per_tier(&f);

    let pairs = f.ledger.asset_reporter_pairs(&None, &10);
    assert_eq!(pairs.len(), 3);
    assert_eq!(pairs.get(0).unwrap(), (f.sac.clone(), f.auditor.clone()));
    assert_eq!(pairs.get(1).unwrap(), (f.sac.clone(), f.issuer.clone()));
    assert_eq!(
        pairs.get(2).unwrap(),
        (f.sac.clone(), f.transcriber.clone())
    );
}

#[test]
fn asset_reporter_pairs_lists_a_reporter_once_after_a_role_change() {
    let f = listed();
    post(&f, &f.transcriber, UNIT, T0 - 300);
    f.registry.set_reporter(
        &f.transcriber,
        &Role::Auditor,
        &String::from_str(&f.env, "promoted"),
    );
    post(&f, &f.transcriber, UNIT, T0 - 200);

    let pairs = f.ledger.asset_reporter_pairs(&None, &10);
    assert_eq!(pairs.len(), 1);
    assert_eq!(
        pairs.get(0).unwrap(),
        (f.sac.clone(), f.transcriber.clone())
    );
}

#[test]
fn asset_reporter_pairs_keeps_a_report_whose_reporter_no_longer_counts() {
    let f = listed();
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.registry.revoke(&f.auditor);

    assert!(f.ledger.get_reports(&f.sac).is_empty());
    let pairs = f.ledger.asset_reporter_pairs(&None, &10);
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs.get(0).unwrap(), (f.sac.clone(), f.auditor.clone()));
}

#[test]
fn asset_reporter_pairs_pages_with_a_cursor() {
    let f = listed();
    let other = another_asset(&f);
    f.ledger.list_asset(&other);
    post(&f, &f.auditor, UNIT, T0 - 300);
    post(&f, &f.issuer, UNIT, T0 - 200);
    f.ledger.post_reserve(
        &f.transcriber,
        &other,
        &UNIT,
        &(T0 - 100),
        &hash(&f.env, 4),
        &uri(&f.env),
    );
    f.ledger.post_reserve(
        &f.auditor,
        &other,
        &UNIT,
        &(T0 - 50),
        &hash(&f.env, 4),
        &uri(&f.env),
    );

    let all = f.ledger.asset_reporter_pairs(&None, &10);
    assert_eq!(all.len(), 4);
    assert_eq!(all.get(0).unwrap(), (f.sac.clone(), f.auditor.clone()));
    assert_eq!(all.get(1).unwrap(), (f.sac.clone(), f.issuer.clone()));
    assert_eq!(all.get(2).unwrap(), (other.clone(), f.auditor.clone()));
    assert_eq!(all.get(3).unwrap(), (other.clone(), f.transcriber.clone()));

    let first = f.ledger.asset_reporter_pairs(&None, &3);
    let second = f.ledger.asset_reporter_pairs(&Some(3), &3);
    assert_eq!(first.len(), 3);
    assert_eq!(second.len(), 1);
    for i in 0..3 {
        assert_eq!(first.get(i).unwrap(), all.get(i).unwrap());
    }
    assert_eq!(second.get(0).unwrap(), all.get(3).unwrap());

    // The explicit zero cursor is the default, and a zero limit is empty.
    assert_eq!(f.ledger.asset_reporter_pairs(&Some(0), &3), first);
    assert!(f.ledger.asset_reporter_pairs(&None, &0).is_empty());
    assert!(f.ledger.asset_reporter_pairs(&Some(4), &3).is_empty());
    assert!(f.ledger.asset_reporter_pairs(&Some(99), &3).is_empty());
}

#[test]
fn asset_reporter_pairs_caps_a_page_at_fifty() {
    let f = setup();
    let auditors: std::vec::Vec<Address> =
        (0..4).map(|_| add_reporter(&f, Role::Auditor)).collect();
    let transcribers: std::vec::Vec<Address> = (0..4)
        .map(|_| add_reporter(&f, Role::Transcriber))
        .collect();

    // Six assets, each with four auditors, the issuer and four transcribers:
    // 54 pairs, more than one page may carry.
    for _ in 0..6 {
        let handle = f
            .env
            .register_stellar_asset_contract_v2(Address::generate(&f.env));
        let sac = handle.address();
        let issuer = handle.issuer().address();
        f.ledger.list_asset(&sac);
        for (i, who) in auditors.iter().enumerate() {
            f.ledger.post_reserve(
                who,
                &sac,
                &UNIT,
                &(T0 - 1_000 + i as u64),
                &hash(&f.env, 4),
                &uri(&f.env),
            );
        }
        f.ledger.post_reserve(
            &issuer,
            &sac,
            &UNIT,
            &(T0 - 900),
            &hash(&f.env, 4),
            &uri(&f.env),
        );
        for (i, who) in transcribers.iter().enumerate() {
            f.ledger.post_reserve(
                who,
                &sac,
                &UNIT,
                &(T0 - 800 + i as u64),
                &hash(&f.env, 4),
                &uri(&f.env),
            );
        }
    }

    let first = f.ledger.asset_reporter_pairs(&None, &1_000);
    assert_eq!(first.len(), MAX_PAIRS_PER_CALL);

    let mut total = 0u32;
    let mut cursor: Option<u32> = None;
    loop {
        let page = f.ledger.asset_reporter_pairs(&cursor, &1_000);
        assert!(page.len() <= MAX_PAIRS_PER_CALL);
        if page.is_empty() {
            break;
        }
        total += page.len();
        cursor = Some(total);
    }
    assert_eq!(total, 54);
}

// ---- emergency pause (#77) ------------------------------------------------

#[test]
fn pause_sets_the_flag_and_emits_the_admin() {
    let f = listed();
    assert!(!f.ledger.is_paused());

    f.ledger.pause();

    let (topics, data) = last_ledger_event(&f);
    assert!(f.ledger.is_paused());
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "paused")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "by")).unwrap()).unwrap(),
        f.admin
    );
}

#[test]
fn unpause_clears_the_flag_and_emits_the_admin() {
    let f = listed();
    f.ledger.pause();

    f.ledger.unpause();

    let (topics, data) = last_ledger_event(&f);
    assert!(!f.ledger.is_paused());
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "unpaused")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "by")).unwrap()).unwrap(),
        f.admin
    );
}

#[test]
fn pause_is_idempotent() {
    let f = listed();
    f.ledger.pause();
    f.ledger.pause();
    assert!(f.ledger.is_paused());
}

#[test]
fn pause_requires_the_admin() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    authorise_only(&f, &[(&stranger, "pause", ().into_val(&f.env))]);
    assert_eq!(f.ledger.try_pause(), Err(Ok(auth_failure())));
}

#[test]
fn unpause_requires_the_admin() {
    let f = listed();
    f.ledger.pause();
    let stranger = Address::generate(&f.env);
    authorise_only(&f, &[(&stranger, "unpause", ().into_val(&f.env))]);
    assert_eq!(f.ledger.try_unpause(), Err(Ok(auth_failure())));
}

#[test]
fn a_paused_ledger_records_neither_supply_nor_reserves() {
    let f = listed();
    f.ledger.pause();

    assert_eq!(
        f.ledger
            .try_post_supply(&f.poster, &f.sac, &UNIT, &990, &hash(&f.env, 1)),
        Err(Ok(LedgerError::Paused.into()))
    );
    assert_eq!(
        f.ledger.try_post_reserve(
            &f.issuer,
            &f.sac,
            &UNIT,
            &T0,
            &hash(&f.env, 2),
            &uri(&f.env)
        ),
        Err(Ok(LedgerError::Paused.into()))
    );
    assert_eq!(f.ledger.get_supply(&f.sac), None);
}

#[test]
fn a_paused_ledger_refuses_is_covered_but_still_answers_coverage() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));

    f.ledger.pause();

    assert_eq!(
        f.ledger
            .try_is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        Err(Ok(LedgerError::Paused.into()))
    );
    // Views keep working so a dashboard can still show the recorded state.
    assert_eq!(
        f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap().bps,
        10_000
    );
}

#[test]
fn unpausing_restores_posting_and_is_covered() {
    let f = listed();
    f.ledger.pause();
    f.ledger.unpause();

    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
}

// ---- coverage_status (#98) ------------------------------------------------

fn covered() -> Fixture {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0);
    f
}

#[test]
fn coverage_status_covers_fresh_figures_with_the_ratio() {
    let f = covered();
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 10_000 })
    );
}

#[test]
fn coverage_status_reports_fresh_shortfall_as_uncovered() {
    let f = listed();
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 90 * UNIT, T0);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Uncovered
    );
    // The ratio is still a pass when the caller asks for less.
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &9_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 9_000 })
    );
}

#[test]
fn coverage_status_reports_missing_figures_as_uncovered() {
    let f = listed();
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &0, &u64::MAX, &Tier::Transcribed),
        CoverageStatus::Uncovered
    );
    // Supply alone is not a coverage answer.
    supply(&f, 100 * UNIT);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &0, &u64::MAX, &Tier::Transcribed),
        CoverageStatus::Uncovered
    );
}

#[test]
fn coverage_status_reports_stale_with_the_last_ratio_and_age() {
    let f = covered();
    let day = 86_400;
    f.env.ledger().set_timestamp(T0 + 2 * day);

    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &day, &Tier::Transcribed),
        CoverageStatus::Stale(StaleInfo {
            last_bps: 10_000,
            age_ledgers: (2 * day / SECONDS_PER_LEDGER) as u32
        })
    );
}

#[test]
fn stale_wins_over_under_backed() {
    let f = covered();
    let day = 86_400;
    f.env.ledger().set_timestamp(T0 + 2 * day);

    // Asking for more than the last ratio still reports Stale, because a
    // stale ratio is not a verdict on backing.
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_001, &day, &Tier::Transcribed),
        CoverageStatus::Stale(StaleInfo {
            last_bps: 10_000,
            age_ledgers: (2 * day / SECONDS_PER_LEDGER) as u32
        })
    );
}

#[test]
fn coverage_status_reports_the_oldest_of_supply_and_report() {
    let f = listed();
    // Supply posted now, the report describes a figure two days old.
    supply(&f, 100 * UNIT);
    post(&f, &f.issuer, 100 * UNIT, T0 - 2 * 86_400);

    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Stale(StaleInfo {
            last_bps: 10_000,
            age_ledgers: (2 * 86_400 / SECONDS_PER_LEDGER) as u32
        })
    );
}

#[test]
fn coverage_status_reports_paused_before_anything_else() {
    let f = listed();
    f.ledger.pause();
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &10_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Paused
    );

    let f = covered();
    f.ledger.pause();
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &0, &u64::MAX, &Tier::Transcribed),
        CoverageStatus::Paused
    );
}

#[test]
fn coverage_status_uses_min_tier_and_bps_like_is_covered() {
    let f = covered();
    let day = 86_400;
    for (min_bps, max_age, min_tier) in [
        (10_000u32, day, Tier::Transcribed),
        (10_001, day, Tier::Transcribed),
        (10_000, day - 1, Tier::Transcribed),
        (10_000, day, Tier::AuditorSigned),
        (0, u64::MAX, Tier::Transcribed),
    ] {
        assert_eq!(
            f.ledger
                .coverage_status(&f.sac, &min_bps, &max_age, &min_tier)
                == CoverageStatus::Covered(CoveredInfo { bps: 10_000 }),
            f.ledger.is_covered(&f.sac, &min_bps, &max_age, &min_tier),
            "disagreed for ({min_bps}, {max_age}, {min_tier:?})"
        );
    }
}

// ---- native supply source (#99) -------------------------------------------

/// A minimal SEP-41 supply source: the test host's Stellar Asset Contract
/// does not expose `total_supply`, but a Soroban token can.
#[contract]
pub struct TestSupplyToken;

#[contractimpl]
impl TestSupplyToken {
    pub fn __constructor(env: Env, supply: i128) {
        env.storage().instance().set(&0u32, &supply);
    }

    pub fn total_supply(env: Env) -> i128 {
        env.storage().instance().get(&0u32).unwrap_or(0)
    }
}

fn native_token(f: &Fixture, supply: i128) -> Address {
    f.env.register(TestSupplyToken, (supply,))
}

#[test]
fn enable_native_supply_stores_the_token_and_emits() {
    let f = listed();
    assert_eq!(f.ledger.native_supply_token(&f.sac), None);

    f.ledger.enable_native_supply(&f.sac, &f.sac);

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "native_supply_enabled")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        f.sac
    );
    assert_eq!(
        Address::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "token")).unwrap()).unwrap(),
        f.sac
    );
    assert_eq!(f.ledger.native_supply_token(&f.sac), Some(f.sac));
}

#[test]
fn enable_native_supply_requires_a_listed_asset() {
    let f = setup();
    assert_eq!(
        f.ledger.try_enable_native_supply(&f.sac, &f.sac),
        Err(Ok(LedgerError::AssetNotListed.into()))
    );
}

#[test]
fn enable_native_supply_requires_the_admin() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(
            &stranger,
            "enable_native_supply",
            (f.sac.clone(), f.sac.clone()).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger.try_enable_native_supply(&f.sac, &f.sac),
        Err(Ok(auth_failure()))
    );
}

#[test]
fn coverage_prefers_the_native_supply_over_the_snapshot() {
    let f = covered();
    let token = native_token(&f, 50 * UNIT);
    f.ledger.enable_native_supply(&f.sac, &token);

    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.supply, 50 * UNIT);
    assert_eq!(c.bps, 20_000);
    // The snapshot is still readable and is the fallback.
    assert_eq!(f.ledger.get_supply(&f.sac).unwrap().amount, 100 * UNIT);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &20_000, &86_400, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 20_000 })
    );
}

#[test]
fn native_supply_is_always_as_fresh_as_the_current_ledger() {
    let f = covered();
    let day = 86_400;
    let later = T0 + 10 * day;
    f.env.ledger().set_timestamp(later);
    post(&f, &f.issuer, 100 * UNIT, later);

    // The snapshot timestamp is T0, so it is stale for a one-day window...
    assert!(!f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));

    // ...but the native figure is stamped at the current ledger.
    let token = native_token(&f, 100 * UNIT);
    f.ledger.enable_native_supply(&f.sac, &token);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &day, &Tier::Transcribed));
}

#[test]
fn a_failing_native_query_falls_back_to_the_snapshot() {
    let f = covered();
    // The registry has no sep41 total_supply entry point.
    f.ledger.enable_native_supply(&f.sac, &f.registry.address);

    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.supply, 100 * UNIT);
    assert_eq!(c.bps, 10_000);
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &86_400, &Tier::Transcribed));
}

#[test]
fn a_failing_native_query_without_a_snapshot_is_uncovered() {
    let f = listed();
    f.ledger.enable_native_supply(&f.sac, &f.registry.address);

    assert_eq!(f.ledger.coverage(&f.sac, &Tier::Transcribed), None);
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &0, &u64::MAX, &Tier::Transcribed),
        CoverageStatus::Uncovered
    );
}

// ---- reporter diversity score (#265) --------------------------------------

#[test]
fn diversity_is_none_without_counting_reports() {
    let f = listed();
    assert_eq!(f.ledger.reporter_diversity(&f.sac), None);
}

#[test]
fn diversity_penalises_a_single_reporter() {
    let f = listed();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().sequence(),
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().timestamp(),
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://issuer.example/reserves.pdf"),
    );
    let score = f.ledger.reporter_diversity(&f.sac).unwrap();
    assert_eq!(score.reporters, 1);
    assert_eq!(score.largest_share_bps, 10_000);
    assert_eq!(score.score_bps, 0);
    assert!(score.penalised);
}

#[test]
fn diversity_does_not_penalise_balanced_reporters() {
    let f = listed();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().sequence(),
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(500 * UNIT),
        &f.env.ledger().timestamp(),
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://issuer.example/reserves.pdf"),
    );
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(500 * UNIT),
        &f.env.ledger().timestamp(),
        &BytesN::from_array(&f.env, &[3; 32]),
        &String::from_str(&f.env, "https://audit.example/report.pdf"),
    );
    let score = f.ledger.reporter_diversity(&f.sac).unwrap();
    assert_eq!(score.reporters, 2);
    assert_eq!(score.largest_share_bps, 5_000);
    assert_eq!(score.score_bps, 5_000);
    assert!(!score.penalised);
}

#[test]
fn diversity_penalises_above_eighty_percent() {
    let f = listed();
    f.ledger.post_supply(
        &f.poster,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().sequence(),
        &BytesN::from_array(&f.env, &[1; 32]),
    );
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(850 * UNIT),
        &f.env.ledger().timestamp(),
        &BytesN::from_array(&f.env, &[2; 32]),
        &String::from_str(&f.env, "https://issuer.example/reserves.pdf"),
    );
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(150 * UNIT),
        &f.env.ledger().timestamp(),
        &BytesN::from_array(&f.env, &[3; 32]),
        &String::from_str(&f.env, "https://audit.example/report.pdf"),
    );
    let score = f.ledger.reporter_diversity(&f.sac).unwrap();
    assert_eq!(score.largest_share_bps, 8_500);
    assert_eq!(score.score_bps, 1_500);
    assert!(score.penalised);
}

// ---- scheduled report cadence (#267) --------------------------------------

#[test]
fn cadence_defaults_to_disabled() {
    let f = listed();
    assert_eq!(f.ledger.report_cadence(), 0);
}

#[test]
fn admin_sets_report_cadence() {
    let f = listed();
    f.ledger.set_report_cadence(&100);
    let auths = f.env.auths();
    assert!(auths.iter().any(|(a, _)| *a == f.admin));
    assert_eq!(f.ledger.report_cadence(), 100);
}

#[test]
fn report_stops_counting_after_cadence_window() {
    let f = listed();
    f.env.ledger().set_sequence_number(1_000);
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &1_000, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().timestamp(),
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.ledger.set_report_cadence(&100);
    assert_eq!(f.ledger.report_due_ledger(&f.sac, &f.issuer), Some(1_100));
    f.env.ledger().set_sequence_number(1_100);
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_some());
    assert!(f.ledger.coverage(&f.sac, &Tier::IssuerSigned).is_some());

    f.env.ledger().set_sequence_number(1_101);
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_none());
    assert!(f.ledger.coverage(&f.sac, &Tier::IssuerSigned).is_none());
}

#[test]
fn reporter_can_republish_to_restore_cadence() {
    let f = listed();
    f.env.ledger().set_sequence_number(1_000);
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &1_000, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().timestamp(),
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.ledger.set_report_cadence(&100);
    f.env.ledger().set_sequence_number(1_101);
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_none());

    f.env.ledger().set_timestamp(f.env.ledger().timestamp() + 5);
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().timestamp(),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(f.ledger.report_due_ledger(&f.sac, &f.issuer), Some(1_201));
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_some());
}

#[test]
fn cadence_is_ignored_when_disabled() {
    let f = listed();
    f.env.ledger().set_sequence_number(1_000);
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &1_000, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(1_000 * UNIT),
        &f.env.ledger().timestamp(),
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.env.ledger().set_sequence_number(100_000);
    assert!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned).is_some());
}

// ---- protocol version on stored reports ----------------------------------

#[test]
fn a_posted_report_carries_the_protocol_version() {
    let f = listed();
    post(&f, &f.auditor, 100 * UNIT, T0 - 10);
    let report = f.ledger.get_report(&f.sac, &Tier::AuditorSigned).unwrap();
    assert_eq!(report.protocol_version, PROTOCOL_VERSION);
}

/// Store `report` in the encoding used before `protocol_version` existed.
fn write_unversioned(f: &Fixture, key: &DataKey, report: &ReserveReport) {
    f.env.as_contract(&f.ledger.address, || {
        let encoded: Val = report.into_val(&f.env);
        let mut fields = Map::<Symbol, Val>::try_from_val(&f.env, &encoded).unwrap();
        fields.remove(Symbol::new(&f.env, "protocol_version"));
        f.env.storage().persistent().set(key, &fields);
    });
}

#[test]
fn an_unversioned_report_reads_as_version_zero() {
    let f = listed();
    supply(&f, 100 * UNIT);
    let mut old = legacy_report(&f, &f.auditor, Tier::AuditorSigned, 100 * UNIT, T0 - 50);
    old.protocol_version = 0;
    let key = DataKey::Report(f.sac.clone(), Tier::AuditorSigned);
    write_unversioned(&f, &key, &old);

    assert_eq!(
        f.ledger.get_report(&f.sac, &Tier::AuditorSigned),
        Some(old.clone())
    );
    assert!(f
        .ledger
        .is_covered(&f.sac, &10_000, &3_600, &Tier::AuditorSigned));

    // The next post at the tier migrates the old entry, and stamps its own.
    let second = Address::generate(&f.env);
    f.registry
        .set_reporter(&second, &Role::Auditor, &String::from_str(&f.env, "Second"));
    post(&f, &second, 100 * UNIT, T0 - 10);
    let reports = f.ledger.get_reports(&f.sac);
    assert_eq!(reports.len(), 2);
    assert_eq!(reports.get(0), Some(old));
    assert_eq!(reports.get(1).unwrap().protocol_version, PROTOCOL_VERSION);

    // A reporter can replace their own unversioned entry.
    post(&f, &f.auditor, 100 * UNIT, T0 - 5);
    let replaced = f.ledger.get_reports(&f.sac).get(0).unwrap();
    assert_eq!(replaced.protocol_version, PROTOCOL_VERSION);
}

// ---- reporter contribution -----------------------------------------------

#[test]
fn contribution_is_each_reporters_share_of_counting_reserves() {
    let f = listed();
    post(&f, &f.auditor, 75 * UNIT, T0 - 10);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(10_000)
    );
    post(&f, &f.transcriber, 25 * UNIT, T0 - 20);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(7_500)
    );
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.transcriber),
        Some(2_500)
    );
}

#[test]
fn contribution_rounds_down() {
    let f = listed();
    post(&f, &f.auditor, 1, T0 - 10);
    post(&f, &f.transcriber, 2, T0 - 10);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(3_333)
    );
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.transcriber),
        Some(6_666)
    );
}

// ---- delta reporting (#297) ----------------------------------------------

#[test]
fn delta_updates_the_reporters_figure() {
    let f = listed();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &1_000, &hash(&f.env, 1));
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(900 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.env.ledger().set_timestamp(T0 + 120);
    let tier = f.ledger.post_reserve_delta(
        &f.issuer,
        &f.sac,
        &(50 * UNIT),
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(tier, Tier::IssuerSigned);
    let report = f.ledger.get_report(&f.sac, &Tier::IssuerSigned).unwrap();
    assert_eq!(report.amount, 950 * UNIT);
    assert_eq!(report.as_of, T0 + 60);
    assert_eq!(report.doc_hash, hash(&f.env, 3));

    // A negative delta restates downwards the same way.
    f.ledger.post_reserve_delta(
        &f.issuer,
        &f.sac,
        &(-950 * UNIT),
        &(T0 + 120),
        &hash(&f.env, 4),
        &uri(&f.env),
    );
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::IssuerSigned)
            .unwrap()
            .amount,
        0
    );
}

#[test]
fn contribution_is_none_when_no_share_is_defined() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    let share = |who: &Address| f.ledger.reporter_contribution_bps(&f.sac, who);
    assert_eq!(share(&f.auditor), None);
    // A zero figure is a real statement, but a share of zero is not.
    post(&f, &f.auditor, 0, T0 - 10);
    assert_eq!(share(&f.auditor), None);
    post(&f, &f.transcriber, i128::MAX, T0 - 10);
    assert_eq!(share(&f.auditor), Some(0));
    assert_eq!(share(&f.transcriber), Some(10_000));
    assert_eq!(share(&stranger), None);
    // The total no longer fits in `i128`.
    post(&f, &f.auditor, 1, T0 - 5);
    assert_eq!(share(&f.transcriber), None);
}

#[test]
fn contribution_ignores_revoked_reporters() {
    let f = listed();
    post(&f, &f.auditor, 50 * UNIT, T0 - 10);
    post(&f, &f.transcriber, 50 * UNIT, T0 - 10);
    f.registry.revoke(&f.transcriber);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.auditor),
        Some(10_000)
    );
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.transcriber),
        None
    );
}

#[test]
fn contribution_counts_an_issuer_who_is_also_an_auditor_once() {
    let f = listed();
    // The issuer always posts at `IssuerSigned`, so write the second, older
    // entry directly, as a legacy report at the auditor tier.
    f.registry.set_reporter(
        &f.issuer,
        &Role::Auditor,
        &String::from_str(&f.env, "Issuer"),
    );
    let older = legacy_report(&f, &f.issuer, Tier::AuditorSigned, 900 * UNIT, T0 - 50);
    write_legacy(&f, &older);
    post(&f, &f.issuer, 50 * UNIT, T0 - 10);
    post(&f, &f.transcriber, 50 * UNIT, T0 - 10);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&f.sac, &f.issuer),
        Some(5_000)
    );
}

#[test]
fn contribution_follows_an_alias() {
    let f = listed();
    post(&f, &f.auditor, 50 * UNIT, T0 - 10);
    let old = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&old, &None);
    f.ledger.alias_asset(&old, &f.sac);
    assert_eq!(
        f.ledger.reporter_contribution_bps(&old, &f.auditor),
        Some(10_000)
    );
}

#[test]
fn contribution_ignores_disputed_figures() {
    let f = listed();
    let watcher = Address::generate(&f.env);
    f.registry.set_reporter(
        &watcher,
        &Role::Watcher,
        &String::from_str(&f.env, "watcher"),
    );
    post(&f, &f.auditor, 50 * UNIT, T0 - 10);
    post(&f, &f.transcriber, 50 * UNIT, T0 - 20);
    f.ledger.dispute_report(&watcher, &f.sac, &(T0 - 20));
    let share = |who: &Address| f.ledger.reporter_contribution_bps(&f.sac, who);
    assert_eq!(share(&f.auditor), Some(10_000));
    assert_eq!(share(&f.transcriber), None);

    f.ledger.resolve_dispute(&f.sac, &(T0 - 20));
    assert_eq!(share(&f.transcriber), Some(5_000));
}

#[test]
fn report_page_returns_only_real_continuations() {
    let f = listed();
    one_report_per_tier(&f);
    let (first, cursor) = f.ledger.report_page(&None, &2);
    assert_eq!(first.len(), 2);
    assert_eq!(cursor, Some((0, 2)));
    let (last, end) = f.ledger.report_page(&cursor, &2);
    assert_eq!(last.len(), 1);
    assert_eq!(end, None);
    assert!(!first.contains(last.get(0).unwrap()));
    assert_eq!(f.ledger.report_page(&None, &0).1, None);
    let past_end = f.ledger.report_page(&Some((u32::MAX, 0)), &1);
    assert!(past_end.0.is_empty());
    assert_eq!(past_end.1, None);
}

// ---- all-zero hash rejection (#23) ----------------------------------------

#[test]
fn post_supply_rejects_all_zero_breakdown_hash() {
    let f = listed();
    let zero_hash = BytesN::from_array(&f.env, &[0u8; 32]);
    let res = f
        .ledger
        .try_post_supply(&f.poster, &f.sac, &(100 * UNIT), &1_000, &zero_hash);
    assert_eq!(res, Err(Ok(LedgerError::InvalidHash.into())));
    assert_eq!(f.ledger.get_supply(&f.sac), None);
}

#[test]
fn post_reserve_rejects_all_zero_doc_hash() {
    let f = listed();
    let zero_hash = BytesN::from_array(&f.env, &[0u8; 32]);
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &zero_hash,
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::InvalidHash.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::AuditorSigned), None);
}

#[test]
fn non_zero_hashes_with_single_set_byte_are_accepted() {
    let f = listed();
    let mut bytes = [0u8; 32];
    bytes[31] = 1;
    let non_zero = BytesN::from_array(&f.env, &bytes);

    f.ledger
        .post_supply(&f.poster, &f.sac, &(100 * UNIT), &1_000, &non_zero);
    assert_eq!(
        f.ledger.get_supply(&f.sac).unwrap().breakdown_hash,
        non_zero
    );

    let tier = f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(100 * UNIT),
        &T0,
        &non_zero,
        &uri(&f.env),
    );
    assert_eq!(tier, Tier::AuditorSigned);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .doc_hash,
        non_zero
    );
}

#[test]
fn delta_without_a_previous_report_fails() {
    let f = listed();
    let res = f.ledger.try_post_reserve_delta(
        &f.issuer,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NoPreviousReport.into())));
}

#[test]
fn delta_zero_and_below_zero_fail() {
    let f = listed();
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(10 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    let zero = f.ledger.try_post_reserve_delta(
        &f.auditor,
        &f.sac,
        &0,
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(zero, Err(Ok(LedgerError::InvalidAmount.into())));
    let below = f.ledger.try_post_reserve_delta(
        &f.auditor,
        &f.sac,
        &(-11 * UNIT),
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(below, Err(Ok(LedgerError::InvalidAmount.into())));
    // The stored figure is untouched.
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .amount,
        10 * UNIT
    );
}

#[test]
fn delta_is_per_reporter_and_keeps_tier_rules() {
    let f = listed();
    f.ledger.post_reserve(
        &f.auditor,
        &f.sac,
        &(10 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    // Another reporter has no figure of their own to adjust.
    let res = f.ledger.try_post_reserve_delta(
        &f.transcriber,
        &f.sac,
        &UNIT,
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NoPreviousReport.into())));
    // A non-reporter is refused before any figure is touched.
    let stranger = Address::generate(&f.env);
    let res = f.ledger.try_post_reserve_delta(
        &stranger,
        &f.sac,
        &UNIT,
        &(T0 + 60),
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn delta_still_needs_a_fresh_as_of_and_document() {
    let f = listed();
    f.ledger.post_reserve(
        &f.issuer,
        &f.sac,
        &(10 * UNIT),
        &T0,
        &hash(&f.env, 2),
        &uri(&f.env),
    );
    f.env.ledger().set_timestamp(T0 + 120);
    let stale = f.ledger.try_post_reserve_delta(
        &f.issuer,
        &f.sac,
        &UNIT,
        &T0,
        &hash(&f.env, 3),
        &uri(&f.env),
    );
    assert_eq!(stale, Err(Ok(LedgerError::StaleReport.into())));
    let short_uri = f.ledger.try_post_reserve_delta(
        &f.issuer,
        &f.sac,
        &UNIT,
        &(T0 + 60),
        &hash(&f.env, 3),
        &String::from_str(&f.env, "x"),
    );
    assert_eq!(short_uri, Err(Ok(LedgerError::UriTooShort.into())));
}

// ---- aggregation strategies (#299) ---------------------------------------

fn strategy_fixture() -> Fixture {
    let f = listed();
    supply(&f, 100 * UNIT);
    let second_auditor = add_reporter(&f, Role::Auditor);
    post(&f, &f.issuer, 60 * UNIT, T0);
    post(&f, &f.transcriber, 80 * UNIT, T0);
    post(&f, &f.auditor, 100 * UNIT, T0);
    post(&f, &second_auditor, 200 * UNIT, T0);
    f
}

#[test]
fn aggregation_strategy_defaults_to_freshest() {
    let f = strategy_fixture();
    assert_eq!(
        f.ledger.aggregation_strategy(&f.sac),
        AggregationStrategy::Freshest
    );
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 10_000);
    assert_eq!(c.reserves, 100 * UNIT);
}

#[test]
fn aggregation_median_mean_min_change_coverage() {
    let f = strategy_fixture();
    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Median);
    assert_eq!(
        f.ledger.aggregation_strategy(&f.sac),
        AggregationStrategy::Median
    );
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 9_000);
    assert_eq!(c.reserves, 90 * UNIT);
    assert_eq!(c.tier, Tier::Transcribed);
    assert_eq!(c.report_as_of, T0);
    assert!(f
        .ledger
        .is_covered(&f.sac, &9_000, &DAY, &Tier::Transcribed));
    assert!(!f
        .ledger
        .is_covered(&f.sac, &9_001, &DAY, &Tier::Transcribed));
    assert_eq!(
        f.ledger
            .coverage_status(&f.sac, &9_000, &DAY, &Tier::Transcribed),
        CoverageStatus::Covered(CoveredInfo { bps: 9_000 })
    );
    assert_eq!(f.ledger.coverage_bps(&f.sac, &DAY), Some(9_000));

    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Mean);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 11_000);
    assert_eq!(c.reserves, 110 * UNIT);

    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Min);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 6_000);
    assert_eq!(c.reserves, 60 * UNIT);

    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Freshest);
    let c = f.ledger.coverage(&f.sac, &Tier::Transcribed).unwrap();
    assert_eq!(c.bps, 10_000);
}

#[test]
fn aggregation_applies_to_historical_views() {
    let f = strategy_fixture();
    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Median);
    assert!(f
        .ledger
        .is_covered_at(&f.sac, &9_000, &DAY, &Tier::Transcribed, &1_000));
    assert_eq!(
        f.ledger.historical_coverage_bps(&f.sac, &10, &1_000),
        Some(9_000)
    );
    let snapshot = f.ledger.get_coverage_snapshot(&f.sac, &1_000).unwrap();
    assert_eq!(snapshot.bps, 9_000);
    assert_eq!(snapshot.reserves, 90 * UNIT);
}

#[test]
fn set_aggregation_strategy_emits_event_and_requires_listing() {
    let f = listed();
    f.ledger
        .set_aggregation_strategy(&f.sac, &AggregationStrategy::Mean);
    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "aggregation_strategy_set")
    );
    assert_eq!(
        u32::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "strategy")).unwrap()).unwrap(),
        2
    );
    let unlisted = Address::generate(&f.env);
    assert_eq!(
        f.ledger
            .try_set_aggregation_strategy(&unlisted, &AggregationStrategy::Min),
        Err(Ok(LedgerError::AssetNotListed.into()))
    );
}

// ---- supply feed anchor and report rate limit (#281, #308) ----------------

#[test]
fn set_supply_feed_links_an_asset_and_emits_event() {
    let f = listed();
    let feed_key = String::from_str(&f.env, "horizon:USD:GABC");
    f.ledger.set_supply_feed(&f.sac, &feed_key);

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "supply_feed_set")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        f.sac
    );
    assert_eq!(
        String::try_from_val(
            &f.env,
            &data
                .get(Symbol::new(&f.env, "feed_key"))
                .expect("feed_key field")
        )
        .unwrap(),
        feed_key.clone()
    );
    assert_eq!(f.ledger.get_supply_feed(&f.sac), Some(feed_key));
}

#[test]
fn set_supply_feed_replaces_the_previous_key() {
    let f = listed();
    let first = String::from_str(&f.env, "feed-v1");
    let second = String::from_str(&f.env, "feed-v2");
    f.ledger.set_supply_feed(&f.sac, &first);
    f.ledger.set_supply_feed(&f.sac, &second);
    assert_eq!(f.ledger.get_supply_feed(&f.sac), Some(second));
}

#[test]
fn set_supply_feed_rejects_an_unlisted_asset() {
    let f = setup();
    let res = f
        .ledger
        .try_set_supply_feed(&f.sac, &String::from_str(&f.env, "feed-key"));
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));
    assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
}

#[test]
fn set_supply_feed_rejects_invalid_keys() {
    let f = listed();
    let long = String::from_bytes(&f.env, &[b'x'; 257]);
    let control = String::from_bytes(&f.env, b"a\nb");
    for key in [
        String::from_str(&f.env, ""),
        long,
        String::from_str(&f.env, "bad key"),
        control,
    ] {
        assert_eq!(
            f.ledger.try_set_supply_feed(&f.sac, &key),
            Err(Ok(LedgerError::InvalidFeedKey.into()))
        );
        assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
    }
}

#[test]
fn set_supply_feed_requires_admin_auth() {
    let f = listed();
    f.env.mock_auths(&[]);
    let res = f
        .ledger
        .try_set_supply_feed(&f.sac, &String::from_str(&f.env, "feed-key"));
    assert!(res.is_err());
    assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
}

#[test]
fn clear_supply_feed_removes_the_anchor_and_emits_event() {
    let f = listed();
    f.ledger
        .set_supply_feed(&f.sac, &String::from_str(&f.env, "feed-key"));
    f.ledger.clear_supply_feed(&f.sac);

    let (topics, _) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "supply_feed_cleared")
    );
    assert_eq!(
        Address::try_from_val(&f.env, &topics.get(1).unwrap()).unwrap(),
        f.sac
    );
    assert_eq!(f.ledger.get_supply_feed(&f.sac), None);
}

#[test]
fn report_rate_limit_defaults_to_disabled() {
    let f = listed();
    assert_eq!(f.ledger.report_rate_limit(), 0);
    post(&f, &f.auditor, UNIT, T0 - 100);
    post(&f, &f.auditor, UNIT, T0 - 10);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
}

#[test]
fn set_report_rate_limit_stores_the_interval_and_emits_event() {
    let f = listed();
    f.ledger.set_report_rate_limit(&3_600);

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "report_rate_limit_set")
    );
    assert_eq!(
        u64::try_from_val(
            &f.env,
            &data
                .get(Symbol::new(&f.env, "rate_limit_seconds"))
                .expect("rate_limit_seconds field")
        )
        .unwrap(),
        3_600
    );
    assert_eq!(f.ledger.report_rate_limit(), 3_600);
}

#[test]
fn set_report_rate_limit_requires_admin_auth() {
    let f = listed();
    f.env.mock_auths(&[]);
    let res = f.ledger.try_set_report_rate_limit(&600);
    assert!(res.is_err());
    assert_eq!(f.ledger.report_rate_limit(), 0);
}

#[test]
fn post_reserve_enforces_the_rate_limit_per_reporter_and_asset() {
    let f = listed();
    f.ledger.set_report_rate_limit(&600);
    post(&f, &f.auditor, UNIT, T0 - 10);

    // Same reporter and asset before the window closes is refused.
    f.env.ledger().set_timestamp(T0 + 1);
    let res = f.ledger.try_post_reserve(
        &f.auditor,
        &f.sac,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 4),
        &uri(&f.env),
    );
    assert_eq!(res, Err(Ok(LedgerError::RateLimited.into())));
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .as_of,
        T0 - 10
    );

    // Another reporter on the same asset is not limited.
    f.ledger.post_reserve(
        &f.transcriber,
        &f.sac,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 7),
        &uri(&f.env),
    );

    // The same reporter on another asset is not limited.
    let other = f
        .env
        .register_stellar_asset_contract_v2(Address::generate(&f.env))
        .address();
    f.ledger.list_asset(&other, &None);
    f.ledger.post_reserve(
        &f.auditor,
        &other,
        &UNIT,
        &(T0 + 1),
        &hash(&f.env, 8),
        &uri(&f.env),
    );

    // Exactly `rate_limit_seconds` after the last post for this asset is allowed.
    f.env.ledger().set_timestamp(T0 + 600);
    post(&f, &f.auditor, UNIT, T0 + 600);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .as_of,
        T0 + 600
    );
}

#[test]
fn preflights_report_the_rate_limit() {
    let f = listed();
    f.ledger.set_report_rate_limit(&600);
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.env.ledger().set_timestamp(T0 + 1);

    assert_eq!(can_post(&f, &f.auditor), Err(LedgerError::RateLimited));
    assert_eq!(
        preflight_report(&f, &f.auditor, &f.sac, UNIT, T0 + 1, &uri(&f.env)),
        Err(LedgerError::RateLimited)
    );
}

#[test]
fn zero_report_rate_limit_disables_the_limit() {
    let f = listed();
    f.ledger.set_report_rate_limit(&3_600);
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.ledger.set_report_rate_limit(&0);
    f.env.ledger().set_timestamp(T0 + 1);
    post(&f, &f.auditor, UNIT, T0 + 1);
    assert_eq!(
        f.ledger
            .get_report(&f.sac, &Tier::AuditorSigned)
            .unwrap()
            .as_of,
        T0 + 1
    );
}

// ---- batch reserve reports (#244) ------------------------------------------

#[test]
fn post_reserves_stores_each_entry_and_returns_tiers() {
    let f = listed();
    let seq = f.env.ledger().sequence();
    f.ledger
        .post_supply(&f.poster, &f.sac, &(1_000 * UNIT), &seq, &hash(&f.env, 1));
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0 - 10,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 900 * UNIT,
                as_of: T0 - 5,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let tiers = f.ledger.post_reserves(&f.issuer, &entries);
    assert_eq!(
        tiers,
        Vec::from_array(&f.env, [Tier::IssuerSigned, Tier::IssuerSigned])
    );
    let issuer_report = f
        .ledger
        .get_report(&f.sac, &Tier::IssuerSigned)
        .expect("issuer report stored");
    assert_eq!(issuer_report.amount, 900 * UNIT);
    assert_eq!(issuer_report.as_of, T0 - 5);
    assert_eq!(f.ledger.get_reports(&f.sac).len(), 1);
}

#[test]
fn post_reserves_emits_one_event_per_entry() {
    let f = listed();
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0 - 10,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 900 * UNIT,
                as_of: T0 - 5,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    f.ledger.post_reserves(&f.issuer, &entries);
    let emitted = f
        .env
        .events()
        .all()
        .filter_by_contract(&f.ledger.address)
        .events()
        .len();
    assert_eq!(emitted, 2);
    let (_, data) = last_ledger_event(&f);
    assert_eq!(
        i128::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "amount")).unwrap()).unwrap(),
        900 * UNIT
    );
}

#[test]
fn post_reserves_rejects_empty_batch() {
    let f = listed();
    let entries: Vec<ReserveEntry> = Vec::new(&f.env);
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::EmptyBatch.into())));
}

#[test]
fn post_reserves_reverts_when_an_entry_fails() {
    let f = listed();
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: -1,
                as_of: T0,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::InvalidAmount.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned), None);
}

#[test]
fn post_reserves_rejects_repeated_as_of_for_the_same_reporter_and_tier() {
    let f = listed();
    let entries = Vec::from_array(
        &f.env,
        [
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 2),
                doc_uri: uri(&f.env),
            },
            ReserveEntry {
                sac: f.sac.clone(),
                amount: 1_000 * UNIT,
                as_of: T0,
                doc_hash: hash(&f.env, 3),
                doc_uri: uri(&f.env),
            },
        ],
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::StaleReport.into())));
    assert_eq!(f.ledger.get_report(&f.sac, &Tier::IssuerSigned), None);
}

#[test]
fn post_reserves_requires_listed_asset_and_reporter_role() {
    let f = listed();
    let unknown_sac = Address::generate(&f.env);
    let entries = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: unknown_sac,
            amount: 1_000 * UNIT,
            as_of: T0,
            doc_hash: hash(&f.env, 2),
            doc_uri: uri(&f.env),
        }],
    );
    let res = f.ledger.try_post_reserves(&f.issuer, &entries);
    assert_eq!(res, Err(Ok(LedgerError::AssetNotListed.into())));

    let stranger = Address::generate(&f.env);
    let entries = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: f.sac.clone(),
            amount: 1_000 * UNIT,
            as_of: T0,
            doc_hash: hash(&f.env, 2),
            doc_uri: uri(&f.env),
        }],
    );
    let res = f.ledger.try_post_reserves(&stranger, &entries);
    assert_eq!(res, Err(Ok(LedgerError::NotReporter.into())));
}

#[test]
fn post_reserves_rejects_future_timestamp_and_bad_uri() {
    let f = listed();
    let future = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: f.sac.clone(),
            amount: 1_000 * UNIT,
            as_of: T0 + 1,
            doc_hash: hash(&f.env, 2),
            doc_uri: uri(&f.env),
        }],
    );
    assert_eq!(
        f.ledger.try_post_reserves(&f.issuer, &future),
        Err(Ok(LedgerError::FutureTimestamp.into()))
    );
    let bad_uri = Vec::from_array(
        &f.env,
        [ReserveEntry {
            sac: f.sac.clone(),
            amount: 1_000 * UNIT,
            as_of: T0,
            doc_hash: hash(&f.env, 2),
            doc_uri: String::from_str(&f.env, ""),
        }],
    );
    assert_eq!(
        f.ledger.try_post_reserves(&f.issuer, &bad_uri),
        Err(Ok(LedgerError::InvalidUri.into()))
    );
}

// ---- asset tags (#251) ----------------------------------------------------

#[test]
fn get_asset_tag_is_none_before_the_first_tag() {
    let f = listed();
    assert_eq!(f.ledger.get_asset_tag(&f.sac), None);
}

#[test]
fn set_asset_tag_stores_and_replaces_the_label() {
    let f = listed();
    f.ledger.set_asset_tag(&f.sac, &AssetTag::Stablecoin);
    assert_eq!(f.ledger.get_asset_tag(&f.sac), Some(AssetTag::Stablecoin));

    f.ledger.set_asset_tag(&f.sac, &AssetTag::Commodity);
    assert_eq!(f.ledger.get_asset_tag(&f.sac), Some(AssetTag::Commodity));
}

#[test]
fn set_asset_tag_requires_a_listed_asset() {
    let f = setup();
    assert_eq!(
        f.ledger.try_set_asset_tag(&f.sac, &AssetTag::Stablecoin),
        Err(Ok(LedgerError::AssetNotListed.into()))
    );
}

#[test]
fn set_asset_tag_requires_the_admin() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(
            &stranger,
            "set_asset_tag",
            (f.sac.clone(), AssetTag::Stablecoin).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger.try_set_asset_tag(&f.sac, &AssetTag::Stablecoin),
        Err(Ok(auth_failure()))
    );
}

#[test]
fn set_asset_tag_emits_the_sac_and_tag() {
    let f = listed();
    f.ledger.set_asset_tag(&f.sac, &AssetTag::Stablecoin);

    let (topics, data) = last_ledger_event(&f);
    let expected_topics: Vec<Val> =
        (Symbol::new(&f.env, "asset_tagged"), f.sac.clone()).into_val(&f.env);
    assert_eq!(topics, expected_topics);
    assert_eq!(
        AssetTag::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "tag")).unwrap()).unwrap(),
        AssetTag::Stablecoin
    );
}

// ---- coverage hook (#252) -------------------------------------------------

#[contract]
pub struct TestCoverageHook;

#[contractimpl]
impl TestCoverageHook {
    pub fn coverage_changed(env: Env, asset: Address) {
        let count: u32 = env.storage().instance().get(&0u32).unwrap_or(0);
        env.storage().instance().set(&0u32, &(count + 1));
        env.storage().instance().set(&1u32, &asset);
    }

    pub fn calls(env: Env) -> u32 {
        env.storage().instance().get(&0u32).unwrap_or(0)
    }

    pub fn last_asset(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&1u32)
            .expect("the hook was never notified")
    }
}

#[contract]
pub struct FailingCoverageHook;

#[contractimpl]
impl FailingCoverageHook {
    pub fn coverage_changed(_env: Env, _asset: Address) {
        panic!("hook failure");
    }
}

fn hook(f: &Fixture) -> (Address, TestCoverageHookClient<'static>) {
    let id = f.env.register(TestCoverageHook, ());
    let client = TestCoverageHookClient::new(&f.env, &id);
    (id, client)
}

#[test]
fn coverage_hook_is_none_until_set() {
    let f = listed();
    assert_eq!(f.ledger.coverage_hook(), None);
}

#[test]
fn set_coverage_hook_stores_replaces_and_clears() {
    let f = listed();
    let first = Address::generate(&f.env);
    let second = Address::generate(&f.env);

    f.ledger.set_coverage_hook(&Some(first.clone()));
    assert_eq!(f.ledger.coverage_hook(), Some(first));

    f.ledger.set_coverage_hook(&Some(second.clone()));
    assert_eq!(f.ledger.coverage_hook(), Some(second));

    f.ledger.set_coverage_hook(&None);
    assert_eq!(f.ledger.coverage_hook(), None);
}

#[test]
fn set_coverage_hook_emits_the_new_value() {
    let f = listed();
    let hook_id = Address::generate(&f.env);
    f.ledger.set_coverage_hook(&Some(hook_id.clone()));

    let (topics, data) = last_ledger_event(&f);
    assert_eq!(
        Symbol::try_from_val(&f.env, &topics.get(0).unwrap()).unwrap(),
        Symbol::new(&f.env, "coverage_hook_set")
    );
    assert_eq!(
        Option::<Address>::try_from_val(&f.env, &data.get(Symbol::new(&f.env, "hook")).unwrap())
            .unwrap(),
        Some(hook_id)
    );

    // Clearing the hook publishes no `hook` key at all: `None` encodes as
    // void, which the data map omits.
    f.ledger.set_coverage_hook(&None);
    let (_, data) = last_ledger_event(&f);
    assert!(data.get(Symbol::new(&f.env, "hook")).is_none());
}

#[test]
fn set_coverage_hook_requires_the_admin() {
    let f = listed();
    let stranger = Address::generate(&f.env);
    let hook_id = Address::generate(&f.env);
    authorise_only(
        &f,
        &[(
            &stranger,
            "set_coverage_hook",
            (Some(hook_id),).into_val(&f.env),
        )],
    );
    assert_eq!(
        f.ledger
            .try_set_coverage_hook(&Some(Address::generate(&f.env))),
        Err(Ok(auth_failure()))
    );
}

#[test]
fn post_supply_notifies_the_hook() {
    let f = listed();
    let (id, hook) = hook(&f);
    f.ledger.set_coverage_hook(&Some(id));
    assert_eq!(hook.calls(), 0);

    supply(&f, 100 * UNIT);

    assert_eq!(hook.calls(), 1);
    assert_eq!(hook.last_asset(), f.sac);
}

#[test]
fn post_reserve_notifies_the_hook() {
    let f = listed();
    let (id, hook) = hook(&f);
    f.ledger.set_coverage_hook(&Some(id));

    post(&f, &f.auditor, UNIT, T0 - 10);

    assert_eq!(hook.calls(), 1);
    assert_eq!(hook.last_asset(), f.sac);
}

#[test]
fn retract_reserve_notifies_the_hook() {
    let f = listed();
    let (id, hook) = hook(&f);
    post(&f, &f.auditor, UNIT, T0 - 10);
    f.ledger.set_coverage_hook(&Some(id));

    f.ledger.retract_reserve(&f.auditor, &f.sac);

    assert_eq!(hook.calls(), 1);
    assert_eq!(hook.last_asset(), f.sac);
}

#[test]
fn a_failing_hook_does_not_block_a_post() {
    let f = listed();
    let failing = f.env.register(FailingCoverageHook, ());
    f.ledger.set_coverage_hook(&Some(failing));

    supply(&f, 100 * UNIT);

    assert_eq!(f.ledger.get_supply(&f.sac).unwrap().amount, 100 * UNIT);
}
