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
- An asset carries an optional category tag, and an admin can register one
  hook contract that the ledger notifies after every coverage write.

## Contracts and dependency order

```
plimsoll-types      (library crate: shared types, cross-contract client traits)
plimsoll-validation (library crate: shared validation rules and ValidationError)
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

## Shared validation and view modules

Common input validation lives in the `plimsoll-validation` crate
(`crates/validation`): `validate_name`, `validate_doc_uri`,
`validate_non_negative_amount`, `validate_positive_amount`,
`validate_timestamp`, and `validate_metadata` return a shared
`ValidationError`. Each contract maps that error to its own append-only error
enum through one local `check` helper, so the two contracts raise errors the
same way without sharing error numbers.

Read-only entry points for `coverage-ledger` and `reporter-registry` live in
`contracts/coverage-ledger/src/views.rs` and
`contracts/reporter-registry/src/views.rs`. The write paths stay in `lib.rs`.

Coverage queries resolve the tier authorization lazily: the ledger asks the
registry about the candidate report that would win the query, and only asks
about another candidate when that one no longer counts. `post_reserve` keeps
its own tier check, and a stale supply snapshot is rejected before any report
tier is evaluated.

## Shared types (`crates/types`)

| Type | Kind | Fields / variants |
| --- | --- | --- |
| `Role` | `u32` enum | `Auditor = 1`, `Transcriber = 2`, `SupplyPoster = 3` |
| `Tier` | `u32` enum | `Transcribed = 1`, `IssuerSigned = 2`, `AuditorSigned = 3` (ordered: higher is stronger) |
| `ReporterInfo` | struct | `role: Role`, `name: String`, `added_at: u64` |
| `AssetRecord` | struct | `sac: Address`, `code: String`, `issuer: Address`, `listed_at: u64` |
| `SupplySnapshot` | struct | `amount: i128`, `ledger: u32`, `timestamp: u64`, `breakdown_hash: BytesN<32>`, `poster: Address` |
| `ReserveReport` | struct | `amount: i128`, `as_of: u64`, `posted_at: u64`, `tier: Tier`, `reporter: Address`, `doc_hash: BytesN<32>`, `doc_uri: String`, `protocol_version: u32` |
| `Coverage` | struct | `bps: u32`, `supply: i128`, `reserves: i128`, `tier: Tier`, `supply_ledger: u32`, `supply_timestamp: u64`, `report_as_of: u64` |
| `ReserveEntry` | struct | `sac: Address`, `amount: i128`, `as_of: u64`, `doc_hash: BytesN<32>`, `doc_uri: String` |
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

Shared helpers and constants in `plimsoll-types`:

- `grace_seconds(grace_ledgers: u32) -> u64` converts a TTL grace window in
  ledgers to seconds (`grace_ledgers * SECONDS_PER_LEDGER`, saturating).
  `DEFAULT_GRACE_LEDGERS = DAY_IN_LEDGERS` is the suggested default window.
  During the grace window, figures past `max_age` read as stale rather than
  uncovered; `coverage_status` reports that as `Stale`, while `is_covered`
  stays a plain `bool`.
- `Category::for_role(role: Role) -> Category` maps a role to its default
  category tag (`Auditor`, `Transcriber`, `SupplyPoster`, otherwise
  `General`). `MAX_REPORTER_TAGS = 5` is the shared cap on the self-assigned
  `Symbol` tags a reporter may hold.
- `CoverageCertification` records that an asset met a coverage policy at
  `certified_at` and stays valid through `expires_at`. Its `digest` binds the
  figures the ratio came from. `is_valid(now)` is true while
  `now <= expires_at` and `bps >= min_bps`.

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

- **Batch posting.** `batch_post_report` posts one reserve report per entry
  for the same reporter in one transaction. It authorises once, validates and
  writes entries in order, and returns the resolved tier per entry. Any
  failure reverts the whole transaction; an empty list fails with `EmptyBatch`.
  A later entry for the same asset must move `as_of` forward as usual.
- **Report amendment.** Within `REPORT_AMENDMENT_WINDOW_SECS = 3_600` seconds
  of a report's `posted_at`, the same reporter may call `amend_report` to
  replace its `amount`, `doc_hash` and `doc_uri`. The report's `as_of`,
  `posted_at`, tier and reporter stay unchanged, so freshness and the window
  do not move. It raises `NoReportToAmend` when the caller has no report at
  their resolved tier and `AmendmentWindowExpired` once the window has passed.
- **Delist cleanup.** `batch_delist` removes the asset record, supply snapshot
  and posted-ledger marker, native-supply opt-in, alias, issuer delegate,
  history ring buffer entries, dispute records (through `AssetDisputes`),
  legacy and per-reporter reports with their posted-ledger entries and tier
  indexes, and filters the asset's entries out of `RecentReports`. A delisted
  asset leaves no per-asset storage behind.
- **Probation.** `post_reserve`, `batch_post_report`, `amend_report` and
  `can_post_report` check `registry.is_on_probation(reporter)` for auditor and
  transcriber reports and fail with `ReporterOnProbation` while the reporter is
  still inside the registry's configured probation window.
- `list_asset` only accepts a genuine Stellar Asset Contract (the address's
  executable must be the built-in asset contract). The SAC's `name()` is
  `CODE:ISSUER`; the code and issuer are parsed from it, so nobody can list a
  look-alike token under a real issuer's name. Native XLM (`name() ==
  "native"`) is rejected: it has no issuer and no reserves.
- `delist_asset` and `batch_delist` are admin-gated. Every reporter whose
  stored figure still counts must first call `retract_reserve`; while one
  remains, the call fails with `ReportersNotWithdrawn`. A report from a
  revoked or re-roled reporter does not count and does not block. Delisting
  removes the asset record, supply snapshot, native-supply opt-in, every
  stored report and reporter index entry, the asset's own alias and any alias
  pointing at it, and takes the asset out of the `Assets` index. All counting
  reporters must have retracted, so no live figure disappears silently. The
  same SAC can be listed again afterwards with `list_asset`. `batch_delist`
  checks every asset before it removes any, ignores duplicate addresses, and
  reverts the whole batch if any asset is unlisted or still has a counting
  reporter.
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

- **`protocol_version`.** Reports stored before the field existed, in either
  layout, have no such key. Every read fills it in as `0`. A migrated entry is
  rewritten with that explicit `0`; only a new post gets the current version.

Views that return a `ReserveReport` now include `protocol_version`, so clients
that decode the struct strictly need regenerated bindings. Code from before the
field existed cannot decode a report that carries it: after a rollback, reads
of an asset with such a report fail until the new code is restored.

Contract ids, the coverage and query function signatures, and the existing
event layouts are unchanged, so the indexer, the dashboard and the vaults need
no change. The upgrade entry point changes from `upgrade(wasm_hash)` to
`propose_upgrade` / `execute_upgrade` / `cancel_upgrade`. Rolling back means
proposing and executing the previous hash through the same time lock; entries
that were already migrated would then be invisible to the old code, so a
rollback should be followed by each reporter posting again.

## Addendum: dispute resolution lifecycle

This addendum is normative for how a reserve report is disputed, what a dispute
does to coverage, and how it ends. There are **two independent mechanisms**.
They share the function name `dispute_report` and the event name
`report_disputed`, but not state: neither contract reads the other's disputes.

| | coverage-ledger | reporter-registry |
| --- | --- | --- |
| Identifies a report by | `(sac, as_of)` | `report_id: BytesN<32>`, opaque to the contract |
| Who may dispute | an address with `Role::Watcher` | any address that authorises the call |
| Disputes needed | one | `dispute_quorum()` distinct addresses (default `1`) |
| Effect on coverage | the report stops counting at once | none |
| Ends by | admin `resolve_dispute` | quorum, or the holding period running out |

Only the coverage-ledger mechanism changes what `coverage` and `is_covered`
answer. The registry's is a record for readers to act on.

### Ledger disputes: states

```text
              dispute_report (watcher)
  Undisputed ---------------------------> Held
      ^                                    |
      |                                    | sequence > hold_until_ledger
      |                                    v
      +------------------------------- Delisted
            resolve_dispute (admin), from Held or Delisted
```

| State | Stored `Dispute(sac, as_of)` | Report counts |
| --- | --- | --- |
| Undisputed | absent | yes, if its reporter is entitled to its tier |
| Held | present, `sequence <= hold_until_ledger` | no |
| Delisted | present, `sequence > hold_until_ledger` | no |

Held and Delisted differ only in what a reader should conclude: the admin is
still expected to act, or the window to do so has passed. The contract
stores no state field and emits no event when the hold runs out; readers
compare `hold_until_ledger` from `get_dispute_status` with the current ledger.
**Expiry of the hold never restores a report.**

### Ledger disputes: transitions

**Open.** `dispute_report(watcher, sac, as_of)`

1. `watcher` authorises the call.
2. `sac` must be listed (`AssetNotListed`).
3. `watcher` must hold `Role::Watcher` in the registry (`NotAWatcher`).
4. `(sac, as_of)` must have no dispute (`AlreadyDisputed`).
5. The ledger stores `DisputeRecord { disputer, hold_until_ledger }`, where
   `hold_until_ledger = sequence + get_dispute_hold()`, saturating, and emits
   `report_disputed {sac, as_of} disputer, hold_until_ledger`.

**Resolve.** `resolve_dispute(sac, as_of)`

1. The admin authorises the call.
2. A dispute must exist (`DisputeNotFound`).
3. The ledger deletes the record and emits `dispute_resolved {sac, as_of}`. The
   report counts again from that ledger on, if its reporter is still entitled
   to its tier.

Resolving therefore always means "the dispute is dismissed". To uphold one, the
admin leaves the record in place, and may also `revoke` the reporter.

**Configure.** `set_dispute_hold(n)` is admin-only and sets the hold in ledgers
(default `DAY_IN_LEDGERS`). It applies to disputes opened afterwards; an open
dispute keeps its `hold_until_ledger`. With `n = 0` a dispute is Delisted from
the next ledger.

### Ledger disputes: rules

- **Effect on coverage.** A disputed report is skipped wherever the ledger
  picks the report that counts, so `coverage` and `is_covered` fall back to
  the next freshest counting report, or answer as if there were none.
  `get_reports` and `get_all_reports` still list it; readers that need to
  exclude it check `get_dispute_status`.
- **The key has no reporter or tier.** A dispute on `(sac, as_of)` covers every
  report for that asset with that `as_of`, whoever posted it.
- **The report need not exist.** `dispute_report` does not look for a report at
  `as_of`, so a dispute can precede the report it stops.
- **A new report is not disputed.** The reporter can post a corrected figure
  with a later `as_of`, which counts immediately. The old dispute stays with
  the old `as_of`.
- **Retraction** removes the report and leaves the dispute record.
- **The disputer is fixed.** Revoking the watcher does not withdraw a dispute,
  and a watcher cannot withdraw their own; only the admin ends one.
- **Pause** does not block either transition.

### Registry disputes

`dispute_report(watcher, report_id)` records `watcher` against `report_id`. The
first dispute creates `DisputeRecord { report_id, watchers, opened_at, status:
Held }`. The holding period is `DISPUTE_HOLDING_PERIOD_SECS = 86_400` seconds
from `opened_at`, inclusive, and is not configurable.

| From | Call | To |
| --- | --- | --- |
| no record | first dispute, quorum above `1` | `Held` |
| no record | first dispute, quorum `1` | `Rejected` |
| `Held` | distinct address, count below quorum | `Held` |
| `Held` | distinct address, count reaches quorum | `Rejected` |
| `Held` | address already recorded | refused, `DuplicateDispute` |
| `Held` | after the holding period | refused, `HoldingPeriodElapsed` |
| `Rejected` | any | refused, `DisputeAlreadyRejected` |

Every accepted dispute emits `report_disputed {report_id} watcher,
dispute_count`; the one that reaches quorum then emits `report_rejected
{report_id} dispute_count`. `Rejected` is terminal. A record still `Held` when
the period ends stays `Held` permanently: that `report_id` can be neither
rejected nor disputed afresh. The quorum is read at each dispute, so
`set_dispute_quorum` affects open records at their next dispute and never
changes a status by itself.

The contract does not check `Role::Watcher` here, nor that `report_id` names a
real report. Readers should weigh `watchers` accordingly.

### What disputes do not do

- They do not move or slash stake, and do not change a reporter's role.
- They do not change the reputation score. The ledger reports `+1` for an
  accepted post and `-1` for a retraction, and nothing for a dispute.
- They do not cover supply figures; see
  [Out of scope](#out-of-scope-for-v01).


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
| Dashboard shows how concentrated an asset's reporting is | `coverage-ledger.reporter_contribution_bps` |
| Lending pool refuses an under-backed asset | `coverage-ledger.is_covered` (see `covered-vault`) |
| Front end shows whether the vault is taking deposits | `covered-vault.can_deposit` |
| Someone freezes the current coverage view on-chain | `coverage-ledger.snapshot_coverage` |
| Maintainer moves vault balances and tokens to a new vault address | `covered-vault.migrate` |

## Out of scope for v0.1

- Soroban-native SEP-41 tokens (no standard total-supply function).
- On-chain dispute of supply figures. Watchers recompute off-chain; disputes
  are tracked as an open issue.
- Zero-knowledge proof of individual holder inclusion.

## Reserve quality weighting, key rotation, and vault accounting

These rules extend the `coverage-ledger`, `reporter-registry`, and
`covered-vault` behavior above.

### Weighted reserve coverage (issue #311)

The ledger continues to select the freshest counting report at the strongest
eligible tier. Before calculating coverage, it discounts that report by a
fixed quality weight:

| Tier | Weight |
| --- | ---: |
| `Transcribed` | 5,000 bps (50%) |
| `IssuerSigned` | 7,500 bps (75%) |
| `AuditorSigned` | 10,000 bps (100%) |

`weighted_reserves = report.amount * tier_weight_bps / 10_000`, rounded down.
`Coverage.bps` uses `weighted_reserves`; `Coverage.reserves` returns that
weighted amount. The original, undiscounted figure remains available through
`get_report` and `get_reports`. The same weighting applies to live coverage,
historical coverage, coverage status, and every `is_covered` query. The
weights are protocol constants and do not require an admin transaction.

### Reporter signing-key rotation (issue #309)

`rotate_reporter_key(old_reporter, new_reporter)` requires authorization from
both addresses. It rejects identical addresses, an unregistered/retired old
key, or a new address that is already registered. The new key takes the old
key's role, name, metadata, display name, expiry, and tracked stake. The old
registration remains stored as a retired historical identity, but is removed
from the active reporter index and cannot post new supply snapshots or reserve
reports. Its existing report records are not rewritten or deleted: registry
role lookups continue to recognize them for coverage and report-history reads.
`is_current_key(reporter)` distinguishes a current signing key from a retired
historical identity.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `rotate_reporter_key(old_reporter: Address, new_reporter: Address)` | old and new reporters | `()` | `InvalidKeyRotation` | `reporter_key_rotated {old_reporter} new_reporter` |
| `is_current_key(reporter: Address)` | — | `bool` | — | — |

The coverage ledger checks `is_current_key` before accepting a new post. A
retired key's previously stored reports continue to count while its role and
report remain valid.

### Vault reconciliation and reserve-overflow stake (issues #310 and #301)

The vault tracks total depositor liabilities and previously staked overflow.
Pending withdrawals remain liabilities until executed. `reconciliation()`
returns `BalanceReconciliation { liabilities, overflow_staked, expected,
actual, difference }`, where `expected = liabilities + overflow_staked`,
`actual` is the configured SAC balance held by the vault, and
`difference = actual - expected`. A positive difference is unallocated
surplus; a negative difference is a deficit. The query is read-only.

The vault admin configures an overflow-stake target with
`configure_overflow_stake(registry, reporter)`. The registry admin must first
trust the vault as a stake source with `set_trusted_stake_source(vault, true)`.
The registry stake asset must equal the vault asset, and the target reporter
must be registered.

`top_up_stake_from_overflow()` is permissionless and credits all positive
surplus to the configured reporter's tracked stake through
`top_up_stake_from_vault`; it records the amount in `overflow_staked`, leaving
the tokens in the vault as collateral. The vault also runs this operation
after each successful deposit when a stake target is configured. A deficit is
never treated as overflow. With no target configured, the automatic deposit
path does not sweep; a direct call fails with `StakeTargetNotConfigured`.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `set_trusted_stake_source(source: Address, trusted: bool)` | registry admin | `()` | — | `stake_source_set {source} trusted` |
| `top_up_stake_from_vault(reporter: Address, amount: i128)` | trusted vault caller | `i128` new stake | `ReporterNotFound`, `InvalidStakeAmount`, `UntrustedStakeSource` | `stake_changed {reporter} old_stake, new_stake` |
| `configure_overflow_stake(registry: Address, reporter: Address)` | vault admin | `()` | `InvalidStakeTarget` | — |
| `reconciliation()` | — | `BalanceReconciliation` | — | — |
| `top_up_stake_from_overflow()` | — | `i128` credited amount | `StakeTargetNotConfigured` | registry `stake_changed` event when amount is positive |

`InvalidKeyRotation = 10` and `UntrustedStakeSource = 11` are appended to
`RegistryError`. `InvalidStakeTarget = 7` and
`StakeTargetNotConfigured = 8` are appended to `VaultError`.
## Coverage floor, endorsements, and aggregation strategies (issues #284, #296, #299)

### Covered vault: configurable coverage floor and at-risk state (issue #284)

The vault can track a coverage floor independently of its deposit gate. The
floor defaults to the vault's `min_bps` until an admin sets a separate value,
so existing vaults keep their behaviour without a migration.

**Storage**

| Key | Storage | Value |
| --- | --- | --- |
| `CoverageFloor` | instance | `u32`: minimum coverage ratio in bps. Absent means `Config.min_bps` |
| `AtRisk` | instance | `bool`: true while the asset is marked at-risk. Absent means healthy |

**Functions**

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `set_coverage_floor(floor_bps: u32)` | admin | `()` | `InvalidCoverageFloor` (`floor_bps == 0`) | `coverage_floor_updated old_floor_bps, new_floor_bps` |
| `coverage_floor_bps()` | — | `u32` (the effective floor) | — | — |
| `sync_at_risk()` | none (permissionless) | `bool` (at-risk after sync) | — | `asset_at_risk {asset} bps` on transition to at-risk; `asset_recovered {asset} bps` on recovery |
| `is_at_risk()` | — | `bool` | — | — |

Rules:

- An asset is at-risk when the coverage `coverage-ledger.coverage(asset,
  min_tier)` reports is below the floor, or when no qualifying coverage exists
  (treated as `0` bps).
- `sync_at_risk` reads the ledger's current `coverage`, compares `bps` with the
  floor, and updates the marker. It is idempotent: an event is published only
  when the state changes. Any address can call it, so a keeper does not need
  the admin key. The marker lives in instance storage and is read by
  `is_at_risk` without a cross-contract call.
- `set_coverage_floor` rejects `0` with the new `InvalidCoverageFloor = 9`
  error (appended to `VaultError`). A positive floor above 10,000 bps is valid
  and means the asset must stay over-collateralised to avoid the at-risk mark.
- Changing the floor affects later `sync_at_risk` calls. A successful
  `deposit` also refreshes the marker when the floor is stricter than `min_bps`
  or when the asset is already marked, while a healthy vault with the default
  floor costs no extra ledger call. Deposits and withdrawals still use the
  existing `min_bps`/`max_age`/`min_tier` gate, so at-risk marking never blocks
  a withdrawal.

### Reporter registry: reporter endorsements (issue #296)

Existing registered reporters can vouch for pending applicants before they
confirm their registration.

**Storage**

| Key | Storage | Value |
| --- | --- | --- |
| `Endorsements(Address)` | persistent, TTL extended on write and read | `Vec<Address>`: endorsers in endorsement order |
| `EndorsementThreshold` | instance | `u32`: required endorsements before confirmation. Absent means `0` (disabled) |

**Functions**

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `set_endorsement_threshold(threshold: u32)` | admin | `()` | — | `endorsement_threshold_set {threshold}` |
| `endorsement_threshold()` | — | `u32` (`0` when disabled) | — | — |
| `endorse(endorser: Address, applicant: Address)` | endorser | `u32` (valid endorsement count) | `ReporterNotFound` (endorser not registered), `SelfEndorsement`, `PendingRegistrationNotFound`, `RegistrationExpired`, `AlreadyEndorsed`, `TooManyEndorsements` | `reporter_endorsed {applicant, endorser} endorsement_count` |
| `withdraw_endorsement(endorser: Address, applicant: Address)` | endorser | `u32` (remaining count) | `EndorsementNotFound` | `endorsement_withdrawn {applicant, endorser} endorsement_count` |
| `endorsements_of(applicant: Address)` | — | `Vec<Address>` (currently valid endorsers) | — | — |
| `endorsement_count(applicant: Address)` | — | `u32` (valid endorsers) | — | — |

Rules:

- `endorse` requires a registered endorser and a live `PendingReporter` entry
  for `applicant`. An address cannot endorse itself. Each endorser appears once
  per applicant; at most `MAX_ENDORSEMENTS_PER_APPLICANT = 16` valid
  endorsements are kept.
- Only endorsements from currently registered reporters count. When an endorser
  is revoked, their endorsement stops counting without a second admin action;
  the stale entry is dropped from the valid list and overwritten on the next
  write.
- When `endorsement_threshold` is greater than zero, `confirm_registration`
  fails with `InsufficientEndorsements` until the applicant has at least that
  many valid endorsements. Threshold `0` (the default) disables the requirement,
  so an upgraded registry keeps its existing onboarding flow.
- `withdraw_endorsement` removes the caller's stored endorsement and decreases
  the count. Calling it without an endorsement fails with
  `EndorsementNotFound`.
- New error codes appended to `RegistryError`: `AlreadyEndorsed = 19`,
  `EndorsementNotFound = 20`, `TooManyEndorsements = 21`,
  `InsufficientEndorsements = 22`, `SelfEndorsement = 23`.

### Coverage ledger: aggregation strategy selector (issue #299)

An admin can choose how `coverage` combines the counting reserve reports of an
asset across reporters.

**Storage**

| Key | Storage | Value |
| --- | --- | --- |
| `Aggregation(Address)` | persistent, TTL extended on write and read | `AggregationStrategy`: absent means `Freshest` |

**Functions**

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `set_aggregation_strategy(sac: Address, strategy: AggregationStrategy)` | admin | `()` | `AssetNotListed` | `aggregation_strategy_set {sac} strategy` |
| `aggregation_strategy(sac: Address)` | — | `AggregationStrategy` (`Freshest` by default) | — | — |

Rules:

- `Freshest` (the default) preserves the original rule: pick the counting,
  non-disputed report with the latest `as_of`, ties to the stronger tier, then
  first-post order.
- `Median`, `Mean` and `Min` collect every counting, non-disputed report at or
  above `min_tier` (issuer-signed reports need the issuer or its delegate;
  auditor and transcriber reports need the matching registry role). They
  combine the reserve amounts: `Min` takes the lowest, `Mean` the arithmetic
  mean rounded down, and `Median` the middle value (mean of the two middle
  values for an even count, rounded down). Amounts are non-negative, so no
  aggregation can overflow.
- An aggregated `Coverage` reports the combined reserve amount and its `bps`
  against the supply figure, with the weakest tier among the included reports
  and their oldest `as_of`. This makes freshness and tier checks conservative.
- The selector applies to `coverage`, `is_covered`, `coverage_status`,
  `coverage_bps`, `is_covered_at`, `historical_coverage_bps` and
  `get_coverage_snapshot`. Historical aggregate queries require every included
  report to satisfy the same posting-ledger age bound.
- `set_aggregation_strategy` requires the asset to be listed; an unlisted
  address fails with `AssetNotListed`. The setting is stored per asset, so
  aliases follow the successor asset like other coverage queries.

## Coverage insights

- Covered vault `health_score() -> Option<u32>` is informational. Cap coverage at 10,000 bps and weight by source assurance (auditor 100%, issuer 80%, transcribed 60%), rounding down. Return None for missing, future-dated or stale supply or reserve observations, nonpositive supply or negative reserves. This never authorizes withdrawals.
- Ledger `report_page(cursor: Option<(u32, u32)>, limit: u32) -> (Vec<ReserveReport>, Option<(u32, u32)>)` starts at (0, 0) by default. The cursor identifies the next asset index and the offset into that asset's distinct reporters in descending tier order, with first occurrence winning. Resume directly at that asset. Each call visits at most MAX_PAIRS_PER_CALL assets and at most min(limit, MAX_PAIRS_PER_CALL) distinct pairs. An expired report consumes a pair slot. Continue even after an empty page if the cursor is present. None ends traversal, including a zero limit. Read against a stable ledger or restart after index changes. Existing offset-based methods are unchanged.
- Registry `set_contact(reporter: Address, uri: String)` requires the registered reporter's signature. A public HTTPS or IPFS pointer up to MAX_WEBSITE_URI_LEN bytes replaces the previous pointer. The destination must be nonempty and contain only visible ASCII (percent-encode other characters). Unsupported or oversized values fail with InvalidMetadata. Empty clears it. `contact(reporter: Address) -> Option<String>` is public and returns None for unregistered reporters. Use an indirect contact page, never personal details. Treat links as untrusted.
