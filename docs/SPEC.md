# Plimsoll contract specification (v0.1)

This document is the source of truth for the contract layer. Code that
disagrees with it is a bug in one or the other; fix whichever is wrong and
update both in the same pull request.

What every error code means and what a caller should do about it is in
[ERRORS.md](ERRORS.md). Error numbers are never reused or renumbered.

## What the contracts do

Plimsoll answers one question about a Stellar-issued asset: *how much of what
is circulating is backed, according to whom, and how recently?*

- The **liability side** (circulating supply) is computed off-chain from public
  ledger data by a supply poster and recorded on-chain with a hash of the
  per-bucket breakdown, so anyone can recompute and compare.
- The **reserve side** is a signed report. Who signed it decides its tier:
  the asset's own issuer account, a registered auditor, or a registered
  transcriber who copied a figure from a published report.
- Any contract can ask `is_covered(asset, min_bps, max_age, min_tier)` and get
  a yes or no, then refuse the asset when the answer is no.

## Contracts and dependency order

```
plimsoll-types   (library crate: shared types, cross-contract client traits)
      │
      ├── reporter-registry   (no contract dependencies)
      │
      ├── coverage-ledger     ──calls──▶ reporter-registry.role_of
      │                       ──calls──▶ <SAC>.name
      │
      └── covered-vault       ──calls──▶ coverage-ledger.is_covered
                              ──calls──▶ <SAC>.transfer
```

Build and deploy order: `reporter-registry` → `coverage-ledger` →
`covered-vault`. The vault is a reference consumer, not part of the protocol;
it exists to show the integration in about 100 lines.

## Shared types (`crates/types`)

| Type | Kind | Fields / variants |
| --- | --- | --- |
| `Role` | `u32` enum | `Auditor = 1`, `Transcriber = 2`, `SupplyPoster = 3` |
| `Tier` | `u32` enum | `Transcribed = 1`, `IssuerSigned = 2`, `AuditorSigned = 3` (ordered: higher is stronger) |
| `ReporterInfo` | struct | `role: Role`, `name: String`, `added_at: u64` |
| `AssetRecord` | struct | `sac: Address`, `code: String`, `issuer: Address`, `listed_at: u64` |
| `SupplySnapshot` | struct | `amount: i128`, `ledger: u32`, `timestamp: u64`, `breakdown_hash: BytesN<32>`, `poster: Address` |
| `ReserveReport` | struct | `amount: i128`, `as_of: u64`, `posted_at: u64`, `tier: Tier`, `reporter: Address`, `doc_hash: BytesN<32>`, `doc_uri: String` |
| `Coverage` | struct | `bps: u32`, `supply: i128`, `reserves: i128`, `tier: Tier`, `supply_ledger: u32`, `supply_timestamp: u64`, `report_as_of: u64` |
| `PendingUpgrade` | struct | `wasm_hash: BytesN<32>`, `executable_at_ledger: u32` |
| `CoverageSnapshot` | struct | `sac: Address`, `min_tier: Tier`, `coverage: Coverage`, `ledger: u32`, `timestamp: u64` |
| `CoverageCorrelation` | struct | `asset_a: Address`, `asset_b: Address`, `bps_a: u32`, `bps_b: u32`, `delta_bps: u32`, `same_issuer: bool`, `shared_reporter: bool` |
| `VaultBalance` | struct | `holder: Address`, `amount: i128` |
| `LockedBalance` | struct | `holder: Address`, `amount: i128`, `unlock_at: u64` |
| `VaultMigration` | struct | `from: Address`, `ledger: Address`, `asset: Address`, `min_bps: u32`, `max_age: u64`, `min_tier: Tier`, `balances: Vec<VaultBalance>`, `locked: Vec<LockedBalance>` |

Amounts are in the asset's smallest unit (Stellar classic assets: 7 decimals,
so `1_0000000` is one unit). No floats anywhere. Coverage is basis points:
`bps = reserves * 10_000 / supply`, rounded down. Non-positive reserves report
`0` bps. Positive results saturate at `u32::MAX`, including when
`reserves * 10_000` would overflow `i128`. When supply is zero or negative,
`bps = u32::MAX` (nothing is owed, so nothing is uncovered).

## Time-locked upgrades

`reporter-registry` and `coverage-ledger` replace the old immediate `upgrade`
with a two-step process. A compromised or careless admin key can still propose
code, but cannot install it until `UPGRADE_DELAY_LEDGERS` ledgers have passed.
That window lets watchers notice and alert, and lets consumers pause or exit
before the logic they depend on changes.

| Constant | Value | Meaning |
| --- | --- | --- |
| `UPGRADE_DELAY_LEDGERS` | `17_280` (one day at 5-second ledgers) | Minimum ledgers between proposal and execution. |
| `RE_REGISTER_COOLDOWN_LEDGERS` | `17_280` (one day at 5-second ledgers) | Minimum ledgers after a `revoke` before the same address may be registered again. |

The delay is measured in ledgers rather than seconds so it does not depend on
ledger close-time drift. One day is deliberately short enough to ship a fix
during an incident, but long enough for an always-on watcher to raise an alarm.

**Storage (each contract)**

| Key | Storage | Value |
| --- | --- | --- |
| `PendingUpgrade` | instance | `PendingUpgrade` |

**Functions (each contract)**

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `propose_upgrade(wasm_hash: BytesN<32>)` | admin | `()` | — | `upgrade_proposed {wasm_hash} executable_at_ledger` |
| `execute_upgrade()` | admin | `()` | `UpgradeNotProposed`, `UpgradeDelayNotElapsed` | `upgrade_executed {wasm_hash}` |
| `cancel_upgrade()` | admin | `()` | `UpgradeNotProposed` | `upgrade_cancelled {wasm_hash}` |
| `pending_upgrade()` | — | `Option<PendingUpgrade>` | — | — |

Rules:

- `propose_upgrade` stores the hash and
  `executable_at_ledger = current ledger + UPGRADE_DELAY_LEDGERS`. It replaces
  any existing proposal, so a new proposal restarts the clock.
- `execute_upgrade` fails with `UpgradeNotProposed` when nothing is pending and
  with `UpgradeDelayNotElapsed` before `executable_at_ledger`. On success it
  clears the proposal, publishes `upgrade_executed`, and installs the wasm. If
  installation fails the transaction rolls back and the proposal remains.
- `cancel_upgrade` clears the proposal and publishes `upgrade_cancelled`.
  Calling it with no proposal fails with `UpgradeNotProposed`.
- The admin authorises every step. `pending_upgrade` is a public view so a
  watcher or front end can show what is scheduled and when it may execute.
- The old immediate `upgrade(wasm_hash)` is removed from both contracts.

## Storage and TTL

All three contracts use the same TTL policy, defined in `plimsoll-types`:

| Constant | Value | Meaning |
| --- | --- | --- |
| `DAY_IN_LEDGERS` | 17 280 | One day at 5-second close time. |
| `PERSISTENT_THRESHOLD` | 30 days (518 400 ledgers) | Extend a persistent entry when its remaining TTL drops below this. |
| `PERSISTENT_EXTEND_TO` | 90 days (1 555 200 ledgers) | Extend persistent entries up to this TTL. |
| `INSTANCE_THRESHOLD` | 30 days (518 400 ledgers) | Extend instance storage when its remaining TTL drops below this. |
| `INSTANCE_EXTEND_TO` | 90 days (1 555 200 ledgers) | Extend instance storage up to this TTL. |

### Which operations extend which entries

**reporter-registry**

| Entry | Extended by |
| --- | --- |
| `Admin` (instance) | `__constructor`, `transfer_admin`, `upgrade`, `set_reporter`, `revoke` |
| `Reporter(Address)` (persistent) | `set_reporter` (write), `get_reporter` / `role_of` (read) |
| `Revoked(Address)` (persistent) | `revoke` (write), `set_reporter` (read, then removed once the cooldown has elapsed) |

**coverage-ledger**

| Entry | Extended by |
| --- | --- |
| `Admin`, `Registry` (instance) | `__constructor`, `transfer_admin`, `upgrade`, `list_asset`, `post_supply`, `post_reserve` |
| `Asset(Address)` (persistent) | `list_asset` (write), `get_asset` (read) |
| `Supply(Address)` (persistent) | `post_supply` (write), `get_supply`, `coverage`, `is_covered`, `snapshot_coverage` (read) |
| `Report(Address, Tier)` (persistent) | `post_reserve` (write), `get_report`, `get_reports`, `coverage`, `is_covered` (read) |

**covered-vault**

| Entry | Extended by |
| --- | --- |
| `Config` (instance) | `__constructor`, `deposit`, `withdraw`, `set_min_deposit`, `migrate`, `import_migration` |
| `MinDeposit` (instance) | `set_min_deposit`, `min_deposit` |
| `Balance(Address)` (persistent) | `deposit` (write), `withdraw` (write), `migrate`, `import_migration`, `balance` (read) |
| `Locked(Address)` (persistent) | `deposit_locked` (write), `withdraw` (write), `migrate`, `import_migration`, `locked_balance` / `liquid_balance` / `total_balance` (read) |
| `MigratedTo` (instance) | `migrate` |
| `MigratedFrom` (instance) | `import_migration` |

### Archival behaviour

When an entry's TTL runs out the Soroban host **archives** it. Since Protocol
23 (CAP-0066) a transaction restores the archived persistent entries in its
footprint automatically: `simulateTransaction` marks them for restoration and
the submitter pays the rent for bringing them back. So the contracts never
observe an archived entry:

- **Reads and writes behave as if the entry were live.** No function returns
  `None`, or `false` for `is_covered`, because something it reads was
  archived; it answers from the restored value. A restored entry comes back
  with the network's minimum persistent TTL, and the next write or read that
  extends it brings it back to `PERSISTENT_EXTEND_TO`.
- **A transaction built without the restoration** (an old footprint, or a
  client that skips simulation) fails before the contract runs, as it would
  for any wrong footprint. That is a host error, not a contract error code.
- **`is_covered` after archival.** Reports and supply snapshots are written
  with a TTL of `PERSISTENT_EXTEND_TO` (about 90 days) and reads only extend
  it, so an entry can only be archived once at least that long has passed
  since it was posted. A restored report's `as_of`, or a restored snapshot's
  `timestamp`, is therefore at least 90 days old, and `is_covered` answers
  `false` for any `max_age` shorter than that, on age alone.

The test `archived_report_is_restored_and_judged_by_its_age` in
`examples/coverage-gate` pins this behaviour.

### Re-add after revoke

`reporter-registry.revoke` records the ledger sequence at which the address
was revoked in `Revoked(Address)`. `set_reporter` after a `revoke` fails with
`CooldownActive` until `RE_REGISTER_COOLDOWN_LEDGERS` ledgers have closed since
that revoke. Once the cooldown has elapsed, `set_reporter` clears the
`Revoked(Address)` entry and creates a fresh `ReporterInfo` with a new
`added_at = current ledger timestamp`. The previous `added_at` is not
preserved. This is distinct from changing an existing reporter's role/name,
which keeps the original `added_at` and is not affected by the cooldown.

## reporter-registry

Decides who may speak. Holds no money.

**Storage**

| Key | Storage | Value |
| --- | --- | --- |
| `Admin` | instance | `Address` |
| `Reporter(Address)` | persistent, TTL extended on write and read | `ReporterInfo` |
| `Revoked(Address)` | persistent, TTL extended on write and read | `u32`: the ledger sequence when the address was revoked |
| `ApiKeyHash(Address)` | persistent, TTL extended on write and read | `BytesN<32>`: SHA-256 of an optional API key for automated posting |
| `PendingUpgrade` | instance | `PendingUpgrade` |

**Functions**

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `__constructor(admin: Address)` | — | — | — | — |
| `admin()` | — | `Address` | — | — |
| `set_reporter(reporter: Address, role: Role, name: String)` | admin | `()` | `InvalidName` (len 0 or > 64), `CooldownActive` | `reporter_set {reporter} role, name` |
| `revoke(reporter: Address)` | admin | `()` | `ReporterNotFound` | `reporter_revoked {reporter}` |
| `role_of(reporter: Address)` | — | `Option<Role>` | — | — |
| `get_reporter(reporter: Address)` | — | `Option<ReporterInfo>` | — | — |
| `set_reporter_api_key(reporter: Address, api_key_hash: BytesN<32>)` | admin | `()` | `ReporterNotFound`, `InvalidApiKeyHash` | `reporter_api_key_set {reporter} api_key_hash` |
| `clear_reporter_api_key(reporter: Address)` | admin | `()` | `ReporterNotFound` | `reporter_api_key_cleared {reporter}` |
| `reporter_api_key_hash(reporter: Address)` | — | `Option<BytesN<32>>` | — | — |
| `verify_reporter_api_key(reporter: Address, api_key: Bytes)` | — | `bool` | — | — |
| `transfer_admin(new_admin: Address)` | admin and new_admin | `()` | — | `admin_transferred {new_admin}` |
| `propose_upgrade(wasm_hash: BytesN<32>)` | admin | `()` | — | `upgrade_proposed {wasm_hash} executable_at_ledger` |
| `execute_upgrade()` | admin | `()` | `UpgradeNotProposed`, `UpgradeDelayNotElapsed` | `upgrade_executed {wasm_hash}` |
| `cancel_upgrade()` | admin | `()` | `UpgradeNotProposed` | `upgrade_cancelled {wasm_hash}` |
| `pending_upgrade()` | — | `Option<PendingUpgrade>` | — | — |

Rules:

- An API key hash is optional and belongs to a registered reporter. Setting one
  requires the reporter to exist and the hash to be non-zero. Setting a new
  hash replaces the old one. Clearing removes it; clearing an absent hash is a
  no-op. Removing a reporter with `revoke` leaves the hash entry behind until
  the address is registered again, and the next `set_reporter_api_key`
  replaces it.
- `verify_reporter_api_key(reporter, api_key)` computes SHA-256 over the
  supplied `api_key` bytes and compares it with the stored hash. It returns
  `false` when the reporter has no hash, so callers cannot tell a missing key
  apart from a wrong one. The key bytes never appear on chain; only the hash
  is stored.

Errors (`RegistryError`): `ReporterNotFound = 1`, `InvalidName = 2`, `UpgradeNotProposed = 3`, `UpgradeDelayNotElapsed = 4`, `InvalidMetadata = 5`, `InvalidStakeAmount = 6`, `InsufficientStake = 7`, `TooManyTags = 8`, `UntrustedLedger = 9` (5–9 are retained for wire compatibility and no longer raised), `CooldownActive = 10`, `InvalidApiKeyHash = 11`.
Causes and remedies: [ERRORS.md](ERRORS.md#registryerror).

## coverage-ledger

Records what was said, and answers coverage questions.

**Storage**

| Key | Storage | Value |
| --- | --- | --- |
| `Admin` | instance | `Address` |
| `Registry` | instance | `Address` |
| `PendingUpgrade` | instance | `PendingUpgrade` |
| `Asset(Address)` | persistent | `AssetRecord` |
| `Supply(Address)` | persistent | `SupplySnapshot` (latest only) |
| `ReportBy(Address, Tier, Address)` | persistent | `ReserveReport`: the latest from one reporter at one tier for one asset |
| `Reporters(Address, Tier)` | persistent | `Vec<Address>`: the reporters with a `ReportBy` entry at that tier, in the order they first posted; at most `MAX_REPORTERS_PER_TIER = 4` |
| `Report(Address, Tier)` | persistent | `ReserveReport`: the v0.1 layout (one per tier). Read until migrated, never written; see [Upgrading a v0.1 deployment](#upgrading-a-v01-deployment) |
| `Snapshot(Address)` | persistent | `CoverageSnapshot`: the latest frozen coverage view for the asset |

Every reporter keeps their own figure. Two auditors' reports coexist, and a
transcriber who posts a later `as_of` adds a fresher figure without erasing
anyone else's. The key includes the tier as well as the reporter so that a
reporter whose role changes (transcriber promoted to auditor, say) starts a
new entry at the new tier instead of moving the old one between indexes; the
old entry stops counting by the rule below.

A stored report **counts** while its reporter is still entitled to its tier:

- `IssuerSigned`: always. The issuer is fixed by the asset record.
- `AuditorSigned`: while `registry.role_of(reporter) == Some(Auditor)`.
- `Transcribed`: while `registry.role_of(reporter) == Some(Transcriber)`.

So `reporter-registry.revoke` takes a bad actor's figures out of
`coverage`, `is_covered`, `get_report` and `get_reports` in the same
transaction, with no second admin action, and restoring the role with
`set_reporter` brings them back. Issuer-signed reports never depend on the
registry. The reports are not deleted when the reporter is revoked; they stay
in storage until their slot is reclaimed (see the cap rule) and their history
is in events either way.

`coverage` first picks the report that would win on `as_of` and tier, then
asks the registry about that one only, and moves to the next only if it no
longer counts. So a fresh issuer-signed report costs no `role_of` call, a
fresh auditor or transcriber report costs one, and the worst case (every
fresher report revoked) is `2 * MAX_REPORTERS_PER_TIER` calls. The alternative, an admin-only
`void_report`, is cheaper to read but leaves the bad figure in force until a
maintainer remembers the second step. That gap is what this rule removes.

History lives in events. The indexer keeps the full series. Their topic and
data layouts, with real testnet examples, are in [EVENTS.md](EVENTS.md).

**Functions**

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `__constructor(admin: Address, registry: Address)` | — | — | — | — |
| `list_asset(sac: Address)` | none (permissionless) | `AssetRecord` | `NotAStellarAsset`, `AlreadyListed` | `asset_listed {sac} code, issuer` |
| `post_supply(poster: Address, sac: Address, amount: i128, ledger: u32, breakdown_hash: BytesN<32>)` | poster | `()` | `NotSupplyPoster`, `AssetNotListed`, `InvalidAmount`, `FutureLedger`, `StaleLedger` | `supply_posted {sac} amount, ledger, breakdown_hash, poster` |
| `post_reserve(reporter: Address, sac: Address, amount: i128, as_of: u64, doc_hash: BytesN<32>, doc_uri: String)` | reporter | `Tier` | `NotReporter`, `AssetNotListed`, `InvalidAmount`, `FutureTimestamp`, `StaleReport`, `InvalidUri`, `ImplausibleAmount`, `TooManyReporters` | `reserve_posted {sac, tier} amount, as_of, reporter, doc_hash, doc_uri` |
| `get_asset(sac)` | — | `Option<AssetRecord>` | — | — |
| `get_supply(sac)` | — | `Option<SupplySnapshot>` | — | — |
| `get_report(sac, tier: Tier)` | — | `Option<ReserveReport>` (the freshest report at that tier that counts) | — | — |
| `get_reports(sac)` | — | `Vec<ReserveReport>` (every stored report that counts: strongest tier first, then first-post order within a tier) | — | — |
| `coverage(sac, min_tier: Tier)` | — | `Option<Coverage>` | — | — |
| `is_covered(sac, min_bps: u32, max_age: u64, min_tier: Tier)` | — | `bool` | — | — |
| `snapshot_coverage(sac, min_tier: Tier)` | none (permissionless) | `CoverageSnapshot` | `AssetNotListed`, `NoCoverage` | `coverage_snapshotted {sac} min_tier, coverage, ledger, timestamp` |
| `get_snapshot(sac)` | — | `Option<CoverageSnapshot>` | — | — |
| `coverage_correlation(asset_a, asset_b, min_tier: Tier)` | — | `Option<CoverageCorrelation>` | — | — |
| `registry()` / `admin()` | — | `Address` | — | — |
| `transfer_admin(new_admin)` | admin and new_admin | `()` | — | `admin_transferred` |
| `propose_upgrade(wasm_hash: BytesN<32>)` | admin | `()` | — | `upgrade_proposed {wasm_hash} executable_at_ledger` |
| `execute_upgrade()` | admin | `()` | `UpgradeNotProposed`, `UpgradeDelayNotElapsed` | `upgrade_executed {wasm_hash}` |
| `cancel_upgrade()` | admin | `()` | `UpgradeNotProposed` | `upgrade_cancelled {wasm_hash}` |
| `pending_upgrade()` | — | `Option<PendingUpgrade>` | — | — |

Rules:

- `list_asset` only accepts a genuine Stellar Asset Contract (the address's
  executable must be the built-in asset contract). The SAC's `name()` is
  `CODE:ISSUER`; the code and issuer are parsed from it, so nobody can list a
  look-alike token under a real issuer's name. Native XLM (`name() ==
  "native"`) is rejected: it has no issuer and no reserves.
- `post_reserve` tier resolution: if `reporter == asset.issuer` the tier is
  `IssuerSigned` (the classic issuer account signs the Soroban auth entry).
  Otherwise the registry role decides: `Auditor → AuditorSigned`,
  `Transcriber → Transcribed`. A `SupplyPoster` or unknown address gets
  `NotReporter`.
- Supply snapshots must move forward: `ledger` strictly greater than the stored
  one and not greater than the current ledger. Reports per tier must move
  forward per reporter: `as_of` strictly greater than that reporter's stored
  report at that tier, and not in the future. Another reporter's report at the
  same tier does not make a figure stale.
- Each tier holds reports from at most `MAX_REPORTERS_PER_TIER = 4` reporters
  per asset. When a reporter with no report at a tier posts to a full tier,
  `post_reserve` first drops the entries whose reporter no longer counts
  (revoked, or moved to another role), report and index entry both; if the
  tier is still full it fails with `TooManyReporters`. A maintainer frees a
  slot by revoking a reporter. The cap bounds what `coverage` reads, and so
  what every `is_covered` caller pays.
- `post_reserve` rejects a figure whose coverage against the stored supply
  would fall outside `MIN_PLAUSIBLE_BPS = 1` (0.01%) to
  `MAX_PLAUSIBLE_BPS = 1_000_000` (10,000%), with `ImplausibleAmount`. Amounts
  are in the asset's smallest unit, so a reporter who types whole units posts a
  figure 10,000,000 times too small and the asset reads as uncovered; that is
  indistinguishable from a real collapse, which makes it worth refusing rather
  than publishing. The check is skipped when there is no supply snapshot to
  judge against, or when the stored supply is zero.
  `amount == 0` is always allowed: no reserves at all is a statement the
  protocol exists to be able to carry, and unlike a small non-zero figure it
  cannot be the result of a unit slip.
- `coverage(sac, min_tier)` picks, among the stored reports at tiers
  `>= min_tier` that count, the one with the latest `as_of`. Ties go to the
  higher tier, then to the reporter who first posted at that tier. It returns
  `None` if there is no supply snapshot or no qualifying report.
- `is_covered` is true only if `coverage` is `Some`, both the supply snapshot
  and the report are no older than `max_age` seconds, and `bps >= min_bps`.
- `snapshot_coverage` freezes the current `coverage(sac, min_tier)` answer,
  together with the current ledger sequence and timestamp, under
  `Snapshot(sac)`. The stored snapshot is not recomputed when supply or
  reports change. A later call replaces the stored snapshot and emits a new
  event; the event series is the history. Only a listed asset with a current
  coverage view can be snapshotted; a missing supply snapshot or report fails
  with `NoCoverage`.
- `coverage_correlation(asset_a, asset_b, min_tier)` is a read-only view over
  two assets. It returns `None` when either asset has no coverage at `min_tier`.
  Otherwise it returns both coverage values in `bps_a` / `bps_b`, their
  absolute difference in `delta_bps`, whether both assets share the same
  issuer, and whether the report that currently wins for each asset was signed
  by the same reporting address (the issuer account counts as a reporter).

Errors (`LedgerError`): `NotAStellarAsset = 1`, `AlreadyListed = 2`,
`AssetNotListed = 3`, `NotSupplyPoster = 4`, `NotReporter = 5`,
`InvalidAmount = 6`, `FutureLedger = 7`, `StaleLedger = 8`,
`FutureTimestamp = 9`, `StaleReport = 10`, `InvalidUri = 11`,
`ImplausibleAmount = 12`, `TooManyReporters = 13`,
`UpgradeNotProposed = 14`, `UpgradeDelayNotElapsed = 15`,
`SelfAlias = 16`, `Paused = 17`, `LedgerTooOld = 18`,
`NoReportToRetract = 19` (16–19 are retained for wire compatibility and no
longer raised), `NoCoverage = 20`.
Causes, remedies and the order they are checked in: [ERRORS.md](ERRORS.md#ledgererror).

### Upgrading a v0.1 deployment

The v0.1 ledger stored one report per tier under `Report(sac, tier)`. The
live testnet ledger holds such entries, and the deployed vaults store the
ledger's address in their config with no way to change it, so the ledger is
upgraded in place rather than redeployed.

The deployed v0.1 code predates time locks and still exposes the old immediate
`upgrade(wasm_hash)`. Use it once to install this version:

```bash
stellar contract build
HASH=$(stellar contract upload --wasm target/wasm32v1-none/release/coverage_ledger.wasm \
  --source plimsoll-admin --network testnet)
stellar contract invoke --id "$COVERAGE_LEDGER_ID" --source plimsoll-admin --network testnet -- \
  upgrade --wasm_hash "$HASH"
```

Then record `HASH` under `liveWasm.coverageLedger` in
`deployments/testnet.json`. From this version on, every upgrade uses the
two-step flow:

```bash
HASH=$(stellar contract upload --wasm target/wasm32v1-none/release/coverage_ledger.wasm \
  --source plimsoll-admin --network testnet)
stellar contract invoke --id "$COVERAGE_LEDGER_ID" --source plimsoll-admin --network testnet -- \
  propose_upgrade --wasm_hash "$HASH"
# after UPGRADE_DELAY_LEDGERS have closed:
stellar contract invoke --id "$COVERAGE_LEDGER_ID" --source plimsoll-admin --network testnet -- \
  execute_upgrade
```

No migration call is needed. The new code migrates lazily:

- **Reads** treat a legacy `Report(sac, tier)` as one more stored report at
  that tier, from the reporter recorded in it, subject to the same counting
  rule, ordered before the indexed reporters.
- **Writes**: the first `post_reserve` at a tier moves that tier's legacy
  entry, if any, to `ReportBy(sac, tier, reporter)`, makes its reporter the
  first entry of `Reporters(sac, tier)`, and removes the legacy key, before
  applying the staleness and cap rules. A legacy key therefore exists only
  while its tier's index is empty, so nothing is ever counted twice.

Contract ids, the coverage and query function signatures, and the existing
event layouts are unchanged, so the indexer, the dashboard and the vaults need
no change. The upgrade entry point changes from `upgrade(wasm_hash)` to
`propose_upgrade` / `execute_upgrade` / `cancel_upgrade`. Rolling back means
proposing and executing the previous hash through the same time lock; entries
that were already migrated would then be invisible to the old code, so a
rollback should be followed by each reporter posting again.

## covered-vault (reference consumer)

A deposit vault for one asset that refuses deposits while the asset is not
covered. Withdrawals are never blocked.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `__constructor(ledger: Address, asset: Address, min_bps: u32, max_age: u64, min_tier: Tier)` | — | — | — | — |
| `deposit(from: Address, amount: i128)` | from | `i128` new balance | `InvalidAmount`, `BelowMinimumDeposit`, `NotCovered` | `deposited {from} amount` |
| `deposit_locked(from: Address, amount: i128, unlock_at: u64)` | from | `i128` total balance | `InvalidAmount`, `BelowMinimumDeposit`, `InvalidMaturity`, `NotCovered` | `reserve_locked {from} amount, unlock_at` |
| `withdraw(to: Address, amount: i128)` | to | `i128` new balance | `InvalidAmount`, `InsufficientBalance` | `reserve_matured {to} amount`, `withdrawn {to} amount` |
| `balance(of: Address)` | — | `i128` liquid balance | — | — |
| `liquid_balance(of: Address)` | — | `i128` | — | — |
| `locked_balance(of: Address)` | — | `i128` | — | — |
| `total_balance(of: Address)` | — | `i128` | — | — |
| `config()` | — | `VaultConfig` | — | — |
| `can_deposit()` | — | `bool` | — | — |
| `set_min_deposit(min_deposit: i128)` | ledger admin | `()` | `InvalidAmount` | `min_deposit_updated` old_min_deposit, new_min_deposit |
| `min_deposit()` | — | `i128` | — | — |
| `migrate(new_vault: Address, holders: Vec<Address>)` | ledger admin | `()` | `Migrated`, `InvalidMigration` | `vault_migrated {new_vault} total, accounts` |
| `import_migration(from_vault: Address, migration: VaultMigration)` | ledger admin and from_vault | `()` | `Migrated`, `InvalidMigration` | `migration_imported {from_vault} total, accounts` |

`set_min_deposit(min_deposit)` is authorised by the admin of the coverage
ledger in the vault's config, the same authority `migrate` uses. It stores a
vault-wide minimum deposit amount, defaulting to zero when never set, and
rejects a negative value with `InvalidAmount`. `deposit` rejects a positive
amount below the stored minimum with `BelowMinimumDeposit` before it checks
coverage. `min_deposit()` returns the current value.

**Reserve maturity**

A vault balance has a liquid part, withdrawable at once, and a locked part
made of one or more `LockedBalance` lots, each with an `unlock_at` timestamp.
`deposit` adds to the liquid part. `deposit_locked(from, amount, unlock_at)`
runs the same auth, migration, amount, minimum-deposit and coverage checks as
`deposit`, then transfers the tokens and records a new locked lot. It rejects
`unlock_at <= current timestamp` with `InvalidMaturity`, and returns the
holder's total balance (liquid plus locked).

When a lot's `unlock_at` is reached the lot is liquid. `locked_balance` sums
only lots whose `unlock_at` is still in the future; `liquid_balance` (and the
compatibility view `balance`) sums the stored liquid balance plus matured
lots; `total_balance` is liquid plus locked. Locked funds cannot be withdrawn
before `unlock_at`: `withdraw` counts only liquid funds, so a larger request
fails with `InsufficientBalance`. On a successful `withdraw`, any matured lots
are moved into the liquid balance, `reserve_matured` is emitted for the total
moved, and then the withdrawal proceeds.

`can_deposit()` makes the same `is_covered(asset, min_bps, max_age,
min_tier)` call `deposit` makes, with the stored config, and returns its
answer. It is true exactly when a positive deposit would pass the coverage
gate, so a front end can show whether the vault is open without simulating a
deposit and reading a `NotCovered` failure. It says nothing about the
depositor's balance or authorisation.

**Migration to a new vault address**

The vault has no admin of its own; `migrate` and `import_migration` are
authorised by the admin of the coverage ledger the vault is configured with.
Migration moves both accounting and tokens from the old vault to a newly
deployed vault:

- Deploy the new vault with the same config (`ledger`, `asset`, `min_bps`,
  `max_age`, `min_tier`).
- Call `migrate(new_vault, holders)` on the old vault. `holders` lists every
  address whose balance is to move. The old vault sums their stored balances
  and fails with `InvalidMigration` unless that sum equals the vault's token
  balance, so a missing or duplicated holder cannot silently lose funds.
- `migrate` records `MigratedTo(new_vault)`, clears the listed balances and
  locked lots, transfers the summed tokens to `new_vault`, and calls
  `new_vault.import_migration(old_vault, migration)` with the config, the
  non-zero liquid balances and the locked lots. The new vault checks the
  config matches its own, records `MigratedFrom(old_vault)`, and writes the
  liquid balances and locked lots.
- After migration the old vault refuses `deposit` and `withdraw` with
  `Migrated` (a second `migrate` also fails with `Migrated`). `balance` on the
  old vault reads zero for the migrated holders. A new vault can import only
  once. Users continue on the new vault address.

Errors (`VaultError`): `InvalidAmount = 1`, `NotCovered = 2`,
`InsufficientBalance = 3`, `Migrated = 4`, `InvalidMigration = 5`,
`BelowMinimumDeposit = 6`, `InvalidMaturity = 7`. Causes and remedies, and the asset-contract
errors a vault call can surface:
[ERRORS.md](ERRORS.md#vaulterror).

## User flow → function map

| Step in the product | Function |
| --- | --- |
| Anyone adds an asset to the dashboard | `coverage-ledger.list_asset` |
| Indexer posts circulating supply every N minutes | `coverage-ledger.post_supply` |
| Issuer publishes monthly reserve figure | `coverage-ledger.post_reserve` (issuer account) |
| Auditor publishes attestation | `coverage-ledger.post_reserve` (auditor) |
| Volunteer copies a figure from a PDF report | `coverage-ledger.post_reserve` (transcriber) |
| Maintainer onboards an auditor / transcriber / poster | `reporter-registry.set_reporter` |
| Maintainer removes a bad actor | `reporter-registry.revoke` (their reports stop counting at once) |
| Dashboard shows ratio and freshness | `coverage-ledger.coverage`, `get_supply`, `get_reports` |
| Lending pool refuses an under-backed asset | `coverage-ledger.is_covered` (see `covered-vault`) |
| Front end shows whether the vault is taking deposits | `covered-vault.can_deposit` |
| Someone freezes the current coverage view on-chain | `coverage-ledger.snapshot_coverage` |
| Maintainer moves vault balances and tokens to a new vault address | `covered-vault.migrate` |

## Out of scope for v0.1

- Soroban-native SEP-41 tokens (no standard total-supply function).
- On-chain dispute of supply figures. Watchers recompute off-chain; disputes
  are tracked as an open issue.
- Zero-knowledge proof of individual holder inclusion.
