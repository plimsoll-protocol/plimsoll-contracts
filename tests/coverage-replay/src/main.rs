//! Offline compatibility check. Uses a local account, mocked auth and WASM overrides.
//! No production upgrade or transaction flow is exercised.
use kanatoko::{
    soroban_sdk::{
        Address, BytesN, ContractExecutable, Env, Executable, Map, String as SString, Symbol,
        TryFromVal, Val, Vec,
    },
    testnet, ScenarioFork,
};

type Fields = Map<Symbol, Val>;

const LEDGER: &str = "CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D";
const REG: &str = "CCZCBR7MGSW5LGIEUQR5TU5Z7JQWBDEESB3RGPTRPMCBUMOISRPY7GOB";
const ASSETS: [(&str, &str, &str, u32, u64); 2] = [
    (
        "PUSD",
        "CCHPT4TEJDPZQDSUVW3NP6A35ROGV4WEFZKT45SKWYCFZSUB7R5HIM7S",
        "CC3SUECAJSAC4PBV4QLUII7X5Y4WNVL5YGTBAQ4CHCAH6R3QLRYJUZHQ",
        2,
        604800,
    ),
    (
        "QUSD",
        "CBSQEFG73RMUVEZ56EFEBCJ23WZNF6FFYXEAJKYG6SZCLKDZ5B2YXGHS",
        "CBURLBHWLWOTKJ5NVF574NAYFM7Y25JB366ZDO7WGJXCVC4C72UVKTO5",
        1,
        2678400,
    ),
];
const OLD_LEDGER: &str = "fa78245f97492c9640bee8a43f5eb1812ac904fae7bb4d055f182e7ad936eb76";
const OLD_REGISTRY: &str = "400f5677a1f4e0fe68699489f74973376eb6673b4842dd1318c0b578e6fdde44";
const OLD_VAULT: &str = "760d5699d91ca11639731b0938ac36c8c8ea7e7ee60f32a2e3fdc779be398394";
const UNIT: i128 = 10_000_000;

fn field<T: TryFromVal<Env, Val>>(m: &Fields, key: &str) -> T {
    let v = m.get(Symbol::new(m.env(), key)).unwrap();
    T::try_from_val(m.env(), &v).unwrap()
}

fn inspect(f: &ScenarioFork<'_>, stage: &str, pusd_tier: Option<u32>, held_pusd: i128) {
    let ledger = f.contract(LEDGER);
    let user = f.local_account("coverage-user");
    for (name, id, vault_id, min_tier, max_age) in ASSETS {
        let asset = f.contract(id);
        let vault = f.contract(vault_id);
        let cfg: Fields = f.invoke(&vault, "config", ());
        assert_eq!(field::<Address>(&cfg, "ledger"), ledger);
        assert_eq!(field::<Address>(&cfg, "asset"), asset);
        assert_eq!(field::<u32>(&cfg, "min_tier"), min_tier);
        assert_eq!(field::<u64>(&cfg, "max_age"), max_age);
        assert_eq!(field::<u32>(&cfg, "min_bps"), 10_000);

        let expected = if name == "PUSD" {
            pusd_tier.map(|t| (10_201, t))
        } else {
            Some((9_600, 1))
        };
        let observed = f
            .invoke::<Option<Fields>>(&ledger, "coverage", (&asset, min_tier))
            .map(|m| (field::<u32>(&m, "bps"), field::<u32>(&m, "tier")));
        assert_eq!(observed, expected, "{stage} {name}");
        let covered = name == "PUSD" && pusd_tier.is_some();
        assert_eq!(
            f.invoke::<bool>(
                &ledger,
                "is_covered",
                (&asset, 10_000u32, max_age, min_tier)
            ),
            covered
        );

        let balances = |held| {
            assert_eq!(
                f.invoke::<i128>(&asset, "balance", (&user,)),
                2 * UNIT - held
            );
            assert_eq!(f.invoke::<i128>(&vault, "balance", (&user,)), held);
        };
        let held = if name == "PUSD" { held_pusd } else { 0 };
        balances(held);
        let deposit = f
            .try_invoke::<i128>(&vault, "deposit", (&user, UNIT))
            .map_err(|e| e.kind);
        println!("{stage} {name} (bps, tier)={observed:?} deposit={deposit:?}");
        if covered {
            deposit.unwrap();
            balances(held + UNIT);
            f.invoke::<i128>(&vault, "withdraw", (&user, UNIT));
        } else {
            assert_eq!(deposit, Err(kanatoko::InvokeErrorKind::Contract(2))); // NotCovered
        }
        balances(held);
    }
}

fn check(f: &ScenarioFork<'_>, wasm: &[u8], registry: &[u8]) {
    let e = f.env();
    let ledger = f.contract(LEDGER);
    let deployed = |address: &Address, expected: &str| {
        let Some(Executable::Wasm(hash)) = address.executable() else {
            panic!("expected deployed WASM")
        };
        assert_eq!(hex::encode(hash.to_array()), expected);
        hash
    };
    let original = deployed(&ledger, OLD_LEDGER);
    deployed(&f.contract(REG), OLD_REGISTRY);
    for (_, _, vault, _, _) in ASSETS {
        deployed(&f.contract(vault), OLD_VAULT);
    }
    f.mock_all_auths();
    let user = f.local_account("coverage-user");
    f.fund_local_account(&user, 1_000_000_000);
    let pusd = f.contract(ASSETS[0].1);
    let vault = f.contract(ASSETS[0].2);
    for (_, id, _, _, _) in ASSETS {
        let asset = f.contract(id);
        f.invoke::<()>(&asset, "trust", (&user,));
        f.invoke::<()>(&asset, "mint", (&user, 2 * UNIT));
    }
    // Leave one PUSD deposited across the release boundary.
    f.invoke::<i128>(&vault, "deposit", (&user, UNIT));
    inspect(f, "deployed", Some(3), UNIT);
    println!(
        "registry {}",
        hex::encode(f.replace_wasm(&f.contract(REG), registry))
    );
    inspect(f, "registry-only", Some(3), UNIT);
    println!("ledger {}", hex::encode(f.replace_wasm(&ledger, wasm)));
    inspect(f, "upgraded", Some(3), UNIT);

    let versions = |id: &str| {
        f.invoke::<Vec<Fields>>(&ledger, "get_reports", (f.contract(id),))
            .iter()
            .map(|m| {
                (
                    field::<u32>(&m, "tier"),
                    field::<u32>(&m, "protocol_version"),
                )
            })
            .collect::<std::vec::Vec<_>>()
    };
    assert_eq!(versions(ASSETS[0].1), [(3, 0), (2, 0)]);
    assert_eq!(versions(ASSETS[1].1), [(1, 0)]);
    for tier in [3u32, 2] {
        let report = f
            .invoke::<Option<Fields>>(&ledger, "get_report", (&pusd, tier))
            .unwrap();
        let who: Address = field(&report, "reporter");
        let amount: i128 = field(&report, "amount");
        let hash: BytesN<32> = field(&report, "doc_hash");
        let uri: SString = field(&report, "doc_uri");
        f.mock_all_auths();
        assert_eq!(
            f.invoke::<u32>(
                &ledger,
                "post_reserve",
                (&who, &pusd, amount, e.ledger().timestamp(), &hash, &uri)
            ),
            tier
        );
        assert_eq!(versions(ASSETS[0].1), [(3, 1), (2, u32::from(tier == 2))]);
        assert_eq!(versions(ASSETS[1].1), [(1, 0)]);
        inspect(f, "restated", Some(3), UNIT);
        // Keep the new registry and all writes. Only switch the ledger executable.
        e.as_contract(&ledger, || {
            e.deployer()
                .update_current_contract(ContractExecutable::Wasm(original.clone()))
        });
        if tier == 3 {
            inspect(f, "rollback-auditor", Some(2), UNIT);
        } else {
            inspect(f, "rollback-both", None, UNIT);
            f.invoke::<i128>(&vault, "withdraw", (&user, UNIT));
            assert_eq!(f.invoke::<i128>(&pusd, "balance", (&user,)), 2 * UNIT);
        }
        f.replace_wasm(&ledger, wasm);
        inspect(f, "restored", Some(3), if tier == 3 { UNIT } else { 0 });
    }
}

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dir.join("../../target"));
    let release = target.join("wasm32v1-none/release");
    let wasm =
        std::fs::read(release.join("coverage_ledger.wasm")).expect("build coverage-ledger first");
    let reg = std::fs::read(release.join("reporter_registry.wasm"))
        .expect("build reporter-registry first");
    let result = testnet()
        .cache(dir.join("testnet.json"))
        .offline()
        .run(|f| check(f, &wasm, &reg))
        .expect("incomplete or incompatible replay");
    let fixture = result.fixture();
    let provenance = fixture.provenance();
    assert_eq!(provenance.ledger_sequence(), 6_521_742);
    assert_eq!(
        provenance.ledger_hash(),
        "a30310ff1438573824550d2c91224c83f5a0dc085ab57fc9d162328576f26639"
    );
    assert_eq!(fixture.report().final_replay_rpc_reads(), 0);
    println!(
        "ledger={} hash={} final_reads=0",
        provenance.ledger_sequence(),
        provenance.ledger_hash()
    );
}
