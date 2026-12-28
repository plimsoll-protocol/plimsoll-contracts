<p align="center">
  <img src="docs/banner.svg" alt="Plimsoll" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/plimsoll-protocol/plimsoll-contracts/actions/workflows/ci.yml"><img src="https://github.com/plimsoll-protocol/plimsoll-contracts/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <img src="https://img.shields.io/badge/soroban--sdk-29.0.1-0f1d2b" alt="soroban-sdk 29.0.1" />
  <img src="https://img.shields.io/badge/network-testnet-c8341f" alt="testnet" />
  <a href="https://plimsoll-protocol.gitbook.io/plimsoll-protocol-docs/"><img src="https://img.shields.io/badge/docs-gitbook-0f1d2b" alt="Docs" /></a>
  <img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache-2.0" />
  <a href="https://github.com/plimsoll-protocol/plimsoll-contracts/actions/workflows/ci.yml"><img src="https://img.shields.io/badge/cargo--audit-enabled-green" alt="cargo-audit" /></a>
</p>

# Plimsoll contracts

Soroban contracts that answer one question about a Stellar-issued asset: **how
much of what is circulating is backed, according to whom, and how recently?**

Circulating supply is computed from public ledger data and posted on-chain with
a hash of its breakdown. Reserve figures are posted by the issuer's own
account, a registered auditor, or a registered transcriber, and the signer sets
the report's tier. Any contract can then call:

```rust
is_covered(asset, min_bps, max_age, min_tier) -> bool
```

and refuse an asset that is under-backed or whose figures are out of date.
(`coverage_status` returns the same answer with its reason: `Covered`,
`Stale`, `Uncovered` or `Paused`.)
[docs/INTEGRATING.md](docs/INTEGRATING.md) walks through gating your own
contract on it: the dependency, the call, choosing each parameter, and the
edge cases.

## Start here

**The problem.** A Stellar stablecoin is only as good as its reserves, and today
the only evidence of them is a PDF on the issuer's website. Nothing on chain can
read it, so a lending pool, vault or AMM that accepts the token cannot tell
whether it is 102% backed or 85% backed, or whether the last statement is a
week old or a year old. Holders find out when it is too late.

**What Plimsoll does.** It puts both halves of the ratio on chain. Circulating
supply is computed from public ledger data and posted with a hash of its
breakdown; reserve figures are signed by the issuer, a registered auditor or a
registered transcriber, each with the SHA-256 of the document behind it. One
call, `is_covered`, then lets any Soroban contract refuse an asset that is
under-backed, stale, or attested only by a weaker signer than it requires, and
the rule is enforced in the same transaction as the deposit.

**See it work: one command, about two minutes, nothing to configure.**

```bash
git clone https://github.com/plimsoll-protocol/plimsoll-contracts
cd plimsoll-contracts
./scripts/demo.sh
```

[`scripts/demo.sh`](scripts/demo.sh) builds the contracts from this checkout,
deploys a fresh copy of Plimsoll to testnet with throwaway Friendbot-funded
identities, issues a brand-new asset and puts a coverage-gated vault in front of
it. Then it changes the backing and lets the vault react:

| Step | Supply | Reserves (signer) | Coverage | Vault deposit |
| --- | --- | --- | --- | --- |
| 1 | 1,000,000 | 1,020,000 (issuer, tier 2) | 102% | accepted |
| 2 | 1,200,000 after a mint | unchanged | 85% | **refused**, `Error(Contract, #2)`; withdrawals still work |
| 3 | 1,200,000 | 1,260,000 (auditor, tier 3) | 105% | accepted |

Every transaction is printed with a Stellar Expert link and written to
`demo-receipt.json`. A reference run from 2026-12-28, with all 17 transaction
hashes, is in
[docs/demo/judge-demo-receipt-2026-12-28.json](docs/demo/judge-demo-receipt-2026-12-28.json).
It needs the Stellar CLI (28+), the Rust toolchain from
[rust-toolchain.toml](rust-toolchain.toml), bash and curl.

**The standing deployment** answers the same question for two demo assets right
now, with no setup at all:

```bash
stellar contract invoke --network testnet --send=no \
  --id CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D -- is_covered \
  --sac CCHPT4TEJDPZQDSUVW3NP6A35ROGV4WEFZKT45SKWYCFZSUB7R5HIM7S \
  --min_bps 10000 --max_age 604800 --min_tier 2          # PUSD, 102% backed: true
./scripts/refresh-demo-reserves.sh verify                # PUSD true, QUSD (96%) false, every doc hash checked
```

The same data is browsable in the [live app](https://plimsoll-app-gths-amber.vercel.app/),
which reads the contracts directly over Soroban RPC.

**Who it is for.** Any Soroban protocol that takes an issued asset as
collateral or liquidity (lending markets, vaults, AMMs, payment rails), and the
issuers and auditors who want their attestations to count for something on
chain. Integrating is one cross-contract call, walked through in
[docs/INTEGRATING.md](docs/INTEGRATING.md), with a minimal consumer in
[examples/coverage-gate](examples/coverage-gate).

**How it is tested.** `cargo test --workspace` runs the unit, integration,
event-snapshot and benchmark suites, and CI runs an end-to-end scenario against
the built wasm. CI also enforces `cargo fmt`, clippy with `-D warnings`, wasm
size budgets, line coverage, reproducible builds, a 60-second `is_covered`
fuzz, `cargo deny`, append-only error codes, a test for every error code, and
an entry in [docs/SPEC.md](docs/SPEC.md) for every public function.

| Repo | What it is |
| --- | --- |
| **plimsoll-contracts** (this repo) | Rust/Soroban contracts |
| [plimsoll-app](https://github.com/plimsoll-protocol/plimsoll-app) | Web app and TypeScript SDK |
| [plimsoll-indexer](https://github.com/plimsoll-protocol/plimsoll-indexer) | Go service: supply poster, event indexer, read API |

**Live app:** https://plimsoll-app-gths-amber.vercel.app/ (mirror: https://plimsoll-protocol.github.io/plimsoll-app/)  
**Docs:** https://plimsoll-protocol.gitbook.io/plimsoll-protocol-docs/

## Maintainers

| Maintainer | GitHub | Contact |
| --- | --- | --- |
| dunnidev | [@dunnidev](https://github.com/dunnidev) | [GitHub Discussions](https://github.com/plimsoll-protocol/plimsoll-contracts/discussions) |

Questions, ideas and contributor coordination happen in
[Discussions](https://github.com/plimsoll-protocol/plimsoll-contracts/discussions).

## Contracts

| Contract | Responsibility |
| --- | --- |
| [`reporter-registry`](contracts/reporter-registry) | Who may speak: auditors, transcribers and supply posters, managed by an admin. |
| [`coverage-ledger`](contracts/coverage-ledger) | What was said: asset listings, supply snapshots, reserve reports, and the `coverage` / `is_covered` queries. |
| [`covered-vault`](contracts/covered-vault) | Reference consumer: refuses deposits while the asset is not covered; withdrawals are never coverage-gated and can have an admin-configured delay. |
| [`plimsoll-types`](crates/types) | Shared types, basis-point math and cross-contract client traits. |

```
reporter-registry  ◀── role_of ──  coverage-ledger  ◀── is_covered ──  covered-vault
                                         │
                                         └── name() ──▶ Stellar Asset Contract
```

The full function-by-function specification is in [docs/SPEC.md](docs/SPEC.md),
and the event topic and data layouts every off-chain reader depends on are in
[docs/EVENTS.md](docs/EVENTS.md). What each error code means, from
`Error(Contract, #1)` up, and what a caller should do about it is in
[docs/ERRORS.md](docs/ERRORS.md). Which SDK, Stellar CLI and network protocol a
contract wasm needs, and how those pins are upgraded, is in
[docs/compatibility.md](docs/compatibility.md).

What each actor (admins, supply poster, reporters, issuers, anyone) can make
the ledger say, what limits them and what an integrator should do about it is
in [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md). Every admin operation
(upgrades, moving admin to a multisig, onboarding and revoking reporters) is a
tested, step-by-step procedure in [docs/RUNBOOK.md](docs/RUNBOOK.md). How the
two-step admin transfer works, and what to do when it should not go ahead, is
in [docs/admin-transfer.md](docs/admin-transfer.md). Where the bytes in a
contract wasm go, which features are the expensive ones and how the size
checks work is in [docs/wasm-size.md](docs/wasm-size.md).

### Why it is Stellar-specific

- **Issued assets are a protocol feature.** Supply for any classic asset can be summed from trustlines, claimable balances, liquidity pools and contract balances, with no cooperation from the issuer.
- **The issuer account can sign Soroban auth.** A report signed by `asset.issuer` is unforgeable, which is what the Issuer-signed tier relies on.
- **Every asset has a built-in Stellar Asset Contract** whose `name()` is `CODE:ISSUER`. `list_asset` accepts only genuine SACs and parses that name, so a look-alike token cannot be listed under a real issuer.

### Tiers

| Tier | Value | Who signs |
| --- | --- | --- |
| Auditor-signed | 3 | Address registered with the `Auditor` role |
| Issuer-signed | 2 | The asset's issuer account |
| Transcribed | 1 | Address registered with the `Transcriber` role |

## Testnet deployment

| Contract | Address |
| --- | --- |
| reporter-registry | [`CCZCBR7MGSW5LGIEUQR5TU5Z7JQWBDEESB3RGPTRPMCBUMOISRPY7GOB`](https://stellar.expert/explorer/testnet/contract/CCZCBR7MGSW5LGIEUQR5TU5Z7JQWBDEESB3RGPTRPMCBUMOISRPY7GOB) |
| coverage-ledger | [`CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D`](https://stellar.expert/explorer/testnet/contract/CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D) |
| covered-vault (PUSD) | [`CC3SUECAJSAC4PBV4QLUII7X5Y4WNVL5YGTBAQ4CHCAH6R3QLRYJUZHQ`](https://stellar.expert/explorer/testnet/contract/CC3SUECAJSAC4PBV4QLUII7X5Y4WNVL5YGTBAQ4CHCAH6R3QLRYJUZHQ) |
| covered-vault (QUSD) | [`CBURLBHWLWOTKJ5NVF574NAYFM7Y25JB366ZDO7WGJXCVC4C72UVKTO5`](https://stellar.expert/explorer/testnet/contract/CBURLBHWLWOTKJ5NVF574NAYFM7Y25JB366ZDO7WGJXCVC4C72UVKTO5) |

Listed demo assets: `PUSD` (demo issuer, SAC `CCHPT4…HIM7S`, backed at 102%),
`QUSD` (second demo issuer, SAC `CBSQEF…YXGHS`, backed at 96%, so its vault
refuses deposits) and Circle's testnet `USDC` (SAC `CBIELT…DAMA`). Full record:
[deployments/testnet.json](deployments/testnet.json).

This standing deployment dates from October 2026, and its coverage-ledger was
upgraded in place in November (the installed wasm hash is recorded in
`deployments/testnet.json` under `liveWasm`). It serves the original interface
(`list_asset`, `post_supply`, `post_reserve`, `coverage`, `is_covered`,
`get_report(s)`) that the app and indexer use. Entry points added on `main`
since then are exercised on chain by `scripts/demo.sh`, which deploys `main`
itself.

## Quick start

Requirements:
- **Minimum Supported Rust Version (MSRV):** `1.100.0`, pinned in
  [rust-toolchain.toml](rust-toolchain.toml) (rustup installs it, with the
  `wasm32v1-none` target, the first time you run `cargo` here). CI also runs
  `cargo build` and `cargo test` against `stable` and `beta` (with `beta`
  failures reported as non-blocking warnings) to catch regressions early.
- [Stellar CLI](https://developers.stellar.org/docs/tools/cli) 28 or later. To
  reproduce CI's wasm hashes exactly, use the CLI version CI pins (see
  [Bumping the Rust toolchain and the Stellar CLI](#bumping-the-rust-toolchain-and-the-stellar-cli)).

```bash
git clone https://github.com/plimsoll-protocol/plimsoll-contracts
cd plimsoll-contracts

stellar contract build     # wasm in target/wasm32v1-none/release/
cargo test --workspace     # every crate's tests

python3 scripts/check_wasm_sizes.py   # each wasm against its size budget
```

The size budgets live in [size-budgets.json](size-budgets.json) and CI enforces
them, so a contract cannot quietly grow towards the install limit. Raising one
is fine; doing it in the commit that needs the room is the point.

The per-call CPU and memory ceilings live in
[resource-budgets.json](resource-budgets.json). The tests in
`contracts/coverage-ledger` measure `is_covered`, `post_supply` and
`post_reserve` with `env.cost_estimate()` and fail if a call grows past its
ceiling, printing what it used against what it is allowed. Raise a ceiling
deliberately, in the commit that needs the room, and say why; otherwise a new
storage read or cross-contract call can slip onto another contract's hot path
unnoticed.

Deploy your own copy to testnet. `deploy-testnet.sh` remains the one-command
demo path and is a thin wrapper around the two scripts below:

```bash
./scripts/deploy-testnet.sh
```

### Deploying to any network

To see a full deployment work end to end before setting one up yourself,
`./scripts/demo.sh` deploys a throwaway copy to testnet, exercises it and
prints every transaction (see [Start here](#start-here)).

Deployment and demo seeding are separate:

```bash
./scripts/deploy.sh <network>       # contracts only, writes deployments/<network>.json
./scripts/seed-demo.sh <network>    # demo identities, PUSD and its vault
```

`deploy.sh` creates no identities, funds nothing and seeds no demo data. It
needs a funded identity named `plimsoll-admin` (override with
`ADMIN_IDENTITY`), builds the wasm, and writes the deployment record. `testnet`,
`futurenet` and `local` are built into the Stellar CLI; add any other network
with `stellar network add`. For a network whose built-in entry has no RPC URL
(mainnet), set `STELLAR_RPC_URL`. `seed-demo.sh` refuses to run on mainnet,
by name or by passphrase.

A local quickstart network works end to end:

```bash
# terminal 1: a local Stellar network with Soroban RPC on localhost:8000
docker run --rm -p 8000:8000 --name stellar stellar/quickstart:latest --local

# terminal 2: from the repository
stellar keys generate plimsoll-admin --network local --fund
./scripts/deploy.sh local
./scripts/seed-demo.sh local
```

The ids of the local deployment, including the demo vault, are written to
`deployments/local.json`.

Query the live deployment:

```bash
stellar contract invoke --network testnet --send=no \
  --id CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D -- \
  coverage --sac CCHPT4TEJDPZQDSUVW3NP6A35ROGV4WEFZKT45SKWYCFZSUB7R5HIM7S --min_tier 1
```

### Verifying a deployed contract against a release

Every `v*` tag publishes a GitHub release containing the three wasm files,
their interface specs (`*.spec.json`) and `SHA256SUMS`. On every `v*` tag, the
[Release](.github/workflows/release.yml) workflow also rebuilds the contracts
from source and verifies that each wasm SHA-256 hash matches the hash
published under `liveWasm` in [deployments/testnet.json](deployments/testnet.json).

Download a release and check it before comparing it with what is deployed:

```bash
gh release download v0.1.0 --pattern '*'
sha256sum -c SHA256SUMS

stellar contract info hash --wasm coverage_ledger.wasm
stellar contract info hash --id CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D --network testnet
```

To verify the reproducible wasm build locally from source against
[deployments/testnet.json](deployments/testnet.json):

```bash
stellar contract build --locked
sha256sum target/wasm32v1-none/release/coverage_ledger.wasm
jq -r '.liveWasm.coverageLedger' deployments/testnet.json
```

The two hashes must match. `deployments/testnet.json` records the wasm hash
currently installed under `liveWasm` whenever a contract has been upgraded past
its first deployment; for contracts not listed there, the release that matches
the deployment is the one whose wasm hash matches `contract info hash --id`.
The spec JSON is what SDK authors should generate bindings from, so they do not
need to build the wasm to know a release's interface.

### Verifying a deployment against this checkout

`scripts/verify-deployment.sh` does the comparison above for every contract in
a deployments file at once, against a local build of whatever is checked out:

```bash
./scripts/verify-deployment.sh testnet    # reads deployments/testnet.json, needs no keys
```

It prints `ok` or `MISMATCH` per contract, with the expected (local) and actual
(on-chain) hashes, and exits non-zero on any mismatch. The wasm is identical
across Linux and macOS for the same inputs, but the Stellar CLI writes its own
version into the wasm, so build with the CLI version CI pins. On a mismatch the
script prints the rustc, soroban-sdk and stellar-cli versions each side was
built with, so a toolchain difference is not mistaken for a code difference.
The [Verify deployment](.github/workflows/verify-deployment.yml) workflow runs
it on demand with CI's pinned toolchain.

### Keeping the demo honest

A reserve report expires. The PUSD vault asks for one at most 7 days old, so
the demo needs its reserves restated or it quietly stops demonstrating
anything — `is_covered` starts answering false for a well-backed asset, and
both demo vaults refuse deposits for different reasons that look identical
from outside.

```bash
./scripts/refresh-demo-reserves.sh verify   # does the demo still say what it claims?
./scripts/refresh-demo-reserves.sh post     # restate the reserves (needs the reporter keys)
```

`verify` needs no keys: it asks the contract whether PUSD is covered and QUSD
is refused, and checks that every report's `doc_hash` still matches the
document it points at. The [Demo coverage](.github/workflows/demo.yml) workflow
runs it twice a day and restates the reserves when they are more than three
days old, which keeps the standing statements in
[docs/demo](docs/demo) matching what is on chain.

### End-to-end test against the built wasm

The per-contract tests run natively. `tests/e2e` instead loads the three
compiled contracts from `target/wasm32v1-none/release/`, the same files the
deploy scripts upload, and runs the whole flow: register reporters, list an
asset, post supply and reserves, deposit, let the report go stale, deposit
refused, withdraw still works. It only compiles once the wasm exists, so it is
not part of a plain `cargo test`:

```bash
stellar contract build
cargo test -p plimsoll-e2e
```

CI runs it straight after the wasm build.

### Test coverage

CI measures which contract lines the tests reach with
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov). Every pull request
gets a per-crate table in the `coverage` job's log and on the run's summary
page, and the full lcov report as the `coverage-lcov` artifact. To produce the
same report locally:

```bash
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov --locked

./scripts/coverage.sh          # target/coverage/lcov.info + per-crate summary
./scripts/coverage.sh --html   # also target/coverage/html/index.html
```

Test files are left out of the figures, and so are `tests/e2e` (it runs the
compiled wasm, which carries no coverage instrumentation) and
`examples/coverage-gate` (documentation, not a deployed contract).

### Bumping the Rust toolchain and the Stellar CLI

Both are pinned, so the compiler and CLI that check the size budgets, run
clippy and build the release wasm only change in a commit.

**Rust.** The version lives only in [rust-toolchain.toml](rust-toolchain.toml).
Locally rustup reads it, and in CI
[`.github/actions/setup-rust`](.github/actions/setup-rust/action.yml) installs it
and fails if any other `rustc` ends up active. To bump:

1. Set `channel` in `rust-toolchain.toml` to the new exact version (for example
   `"1.101.0"`; a bare `stable` is rejected by CI).
2. Run the full check locally: `cargo fmt --all --check`,
   `cargo clippy --all-targets -- -D warnings`, `stellar contract build --locked`,
   `python3 scripts/check_wasm_sizes.py`, `cargo test`.
3. If a size or resource budget moves, adjust it in the same commit and say why.
4. Commit as `ci: bump Rust to <version>`.

**Stellar CLI.** The version and the SHA-256 of its Linux archive live only in
[`.github/actions/install-stellar-cli/action.yml`](.github/actions/install-stellar-cli/action.yml),
which every workflow uses. CI refuses to extract an archive whose checksum does
not match. To bump:

1. Read the new release's checksum from GitHub:

   ```bash
   gh api repos/stellar/stellar-cli/releases/tags/v<version> \
     -q '.assets[] | select(.name | test("x86_64-unknown-linux-gnu.tar.gz")) | .digest'
   ```

2. Confirm it independently against the archive itself:

   ```bash
   curl -sSfLO https://github.com/stellar/stellar-cli/releases/download/v<version>/stellar-cli-<version>-x86_64-unknown-linux-gnu.tar.gz
   sha256sum stellar-cli-<version>-x86_64-unknown-linux-gnu.tar.gz
   ```

3. Set `STELLAR_CLI_VERSION` and `STELLAR_CLI_SHA256` in the action to the new
   version and the matching hash, and update the CLI row in
   [AGENTS.md](AGENTS.md).
4. Commit as `ci: bump Stellar CLI to <version>`. The wasm hashes change with
   the CLI version, so note it in the next release.

## Contributing

Issues labelled [`good first issue`](https://github.com/plimsoll-protocol/plimsoll-contracts/labels/good%20first%20issue)
are scoped for a first pull request. Read [CONTRIBUTING.md](CONTRIBUTING.md) before you start,
and comment on an issue to have it assigned.

### Error codes are append-only

The indexer, the web app and third-party front ends decode a contract error by
its number, so a variant's number is fixed for good once it ships. **New errors
are appended with the next free number**, and no existing variant is
renumbered, given another variant's number or removed: an error that is no
longer raised stays in the enum, so the numbers above and below it keep their
meaning.

The compiler cannot catch this: `#[repr(u32)]` accepts any numbering. So the
rule is checked in CI. `scripts/check_error_codes.py` parses every
`#[contracterror]` enum in the branch and in the base branch and fails on a
renumbering, a removal or a new variant numbered below the last existing one:

```bash
python3 scripts/check_error_codes.py --base origin/main
```

What each number means, and why it can never move, is in
[docs/ERRORS.md](docs/ERRORS.md#numbers-are-never-reused-or-renumbered).

Security reports: see [SECURITY.md](SECURITY.md). Do not open public issues for vulnerabilities.
Trust assumptions per actor: [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md).

### Keeping `docs/SPEC.md` in step with the code

[docs/SPEC.md](docs/SPEC.md) is the source of truth for the contract
interface, and the indexer, the SDK and every front end decode against it. A
change to a `pub fn` signature is therefore a specification change, and the
CI job `spec-sync` fails a pull request that makes one without updating
SPEC.md in the same change.

The check compares the `pub fn` signatures in `contracts/*/src/lib.rs` and
`crates/types/src/lib.rs` (the cross-contract traits and the types they encode)
between the pull request's merge base and its head. Signatures only: bodies,
comments, tests and docs can change without touching SPEC.md. Update SPEC.md
-- and [ERRORS.md](docs/ERRORS.md) or [EVENTS.md](docs/EVENTS.md) when an error
code or an event layout changed too -- before the signature.

Run it locally against your branch's base:

```bash
./.github/scripts/check-spec-sync.sh origin/main HEAD
```

It exits non-zero and prints the signature diff when SPEC.md is missing, so
the failure names exactly what a reviewer would have had to reconstruct.
## Commit conventions

Commit messages and pull request titles follow [Conventional
Commits](https://www.conventionalcommits.org/) and are validated in CI with
[commitlint](https://commitlint.js.org/) (`.commitlintrc.json`), run by the
[Commit lint](.github/workflows/commitlint.yml) workflow on every pull request
and on pushes to `main`.

Format: `type(scope): subject`

| Part | Rule |
| --- | --- |
| `type` | one of `feat`, `fix`, `docs`, `ci`, `test`, `chore`, `perf`, `security` |
| `scope` | one of `types`, `registry`, `ledger`, `vault`, `spec`, `ci`, `deps` |
| `subject` | lower-case, no trailing period, imperative mood |
| Example | `feat(ledger): add supply age endpoint` |

Only the commits introduced by a pull request are linted; existing history on
`main` is not re-checked, and GitHub merge-commit metadata is skipped. If a PR
title or commit is not conventional, the Commit lint check fails and the PR
cannot be merged.

## Contributors

<a href="https://github.com/plimsoll-protocol/plimsoll-contracts/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=plimsoll-protocol/plimsoll-contracts" alt="Contributors" />
</a>

## License

[Apache-2.0](LICENSE)
