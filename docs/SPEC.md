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
| `ReporterMetadata` | struct | `name: Option<Symbol>`, `website_uri: Option<String>`, `contact_hash: Option<Bytes>` |
| `ReporterEntry` | struct | `reporter: Address`, `role: Role`, `name: String` |
| `ReportPost` | struct | `sac: Address`, `amount: i128`, `as_of: u64`, `doc_hash: BytesN<32>`, `doc_uri: String` |
| `AssetRecord` | struct | `sac: Address`, `code: String`, `issuer: Address`, `listed_at: u64` |
| `SupplySnapshot` | struct | `amount: i128`, `ledger: u32`, `timestamp: u64`, `breakdown_hash: BytesN<32>`, `poster: Address` |
| `ReserveReport` | struct | `amount: i128`, `as_of: u64`, `posted_at: u64`, `tier: Tier`, `reporter: Address`, `doc_hash: BytesN<32>`, `doc_uri: String`, `protocol_version: u32` |
| `Coverage` | struct | `bps: u32`, `supply: i128`, `reserves: i128`, `tier: Tier`, `supply_ledger: u32`, `supply_timestamp: u64`, `report_as_of: u64` |
| `ReserveEntry` | struct | `sac: Address`, `amount: i128`, `as_of: u64`, `doc_hash: BytesN<32>`, `doc_uri: String` |
| `PendingUpgrade` | struct | `wasm_hash: BytesN<32>`, `executable_at_ledger: u32` |
| `CoverageSnapshot` | struct | `sac: Address`, `min_tier: Tier`, `coverage: Coverage`, `ledger: u32`, `timestamp: u64` |
| `VaultBalance` | struct | `holder: Address`, `amount: i128` |
| `VaultMigration` | struct | `from: Address`, `ledger: Address`, `asset: Address`, `min_bps: u32`, `max_age: u64`, `min_tier: Tier`, `balances: Vec<VaultBalance>` |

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
| `Config` (instance) | `__constructor`, `deposit`, `withdraw`, `migrate`, `import_migration` |
| `Balance(Address)` (persistent) | `deposit` (write), `withdraw` (write), `migrate`, `import_migration`, `balance` (read) |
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
| `StakeAsset` | instance | `Address` (native XLM SAC) |
| `MinStakeStroops` | instance | `i128` |
| `MaxReporters` | instance | `u32` (default `20`) |
| `DisputeQuorum` | instance | `u32` (absent means `1`) |
| `ProbationPeriod` | instance | `u64` seconds (absent means `0`: probation disabled) |
| `MaxReporters` | instance | `u32` (default `20`) |
| `PendingUpgrade` | instance | `PendingUpgrade` |
| `Reporter(Address)` | persistent, TTL extended on write and read | `ReporterInfo` |
| `Revoked(Address)` | persistent, TTL extended on write and read | `u32`: the ledger sequence when the address was revoked |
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
| `reporter_count()` | — | `u32` | — | — |
| `reporters(start: u32, limit: u32)` | — | `Vec<Address>` | — | — |
| `max_reporters()` | — | `u32` | — | — |
| `set_max_reporters(max: u32)` | admin | `()` | `InvalidMaxReporters` (zero) | `max_reporters_set {max}` |
| `set_probation_period(period_secs: u64)` | admin | `()` | — | `probation_period_set period_secs` |
| `probation_period()` | — | `u64` | — | — |
| `is_on_probation(reporter: Address)` | — | `bool` | — | — |
| `set_reporter_name(reporter: Address, name: Symbol)` | reporter | `()` | `ReporterNotFound` | — |
| `get_reporter_name(reporter: Address)` | — | `Option<Symbol>` | — | — |
| `set_dispute_quorum(quorum: u32)` | admin | `()` | `InvalidQuorum` (`quorum == 0`) | `dispute_quorum_set quorum` |
| `dispute_quorum()` | — | `u32` | — | — |
| `dispute_report(watcher: Address, report_id: BytesN<32>)` | watcher | `DisputeStatus` | `DuplicateDispute`, `DisputeAlreadyRejected`, `HoldingPeriodElapsed` | `report_disputed {report_id} watcher, dispute_count`, plus `report_rejected {report_id} dispute_count` when quorum is met |
| `get_dispute(report_id: BytesN<32>)` | — | `Option<DisputeRecord>` | — | — |
| `max_reporters()` | — | `u32` | — | — |
| `set_max_reporters(max: u32)` | admin | `()` | `InvalidMaxReporters` (zero) | `max_reporters_set {max}` |
| `set_reporter_name(reporter: Address, name: Symbol)` | reporter | `()` | `ReporterNotFound` | — |
| `get_reporter_name(reporter: Address)` | — | `Option<Symbol>` | — | — |
| `reporter_count()` | — | `u32` (reporters with a live registration) | — | — |
| `batch_deregister(addresses: Vec<Address>)` | admin | `()` | — | one `reporter_revoked {reporter}` per address that was registered |
| `update_reporter_uri(reporter: Address, new_uri: String)` | reporter | `()` | `ReporterNotFound`, `InvalidUri` | `reporter_metadata_updated {reporter}` |
| `update_reporter_tags(reporter: Address, tags: Vec<Symbol>)` | reporter | `()` | `ReporterNotFound`, `TooManyTags` (over `MAX_TAGS`) | `reporter_tags_updated {reporter} tags` |
| `get_reporter_tags(reporter: Address)` | — | `Vec<Symbol>` (empty when none) | — | — |
| `get_reporters_by_category(tag: Symbol)` | — | `Vec<Address>` | — | — |
| `assign_role(assignee: Address, tier: RegistryRole)` | admin | `()` | — | `role_assigned {assignee} tier` |
| `revoke_role(assignee: Address)` | admin | `()` | — | `role_revoked {assignee}` |
| `access_tier(address: Address)` | — | `Option<RegistryRole>` (explicit tier first, else `Reporter` for a registered reporter, else `None`) | — | — |
| `set_ledger(ledger: Address)` | admin | `()` | — | `ledger_set {ledger}` |
| `ledger()` | — | `Option<Address>` | — | — |
| `record_report_outcome(ledger: Address, reporter: Address, accepted: bool)` | the trusted ledger contract | `()` | `NotLedger`, `ReporterNotFound` | `reporter_score_changed {reporter} score` |
| `get_reporter_score(reporter: Address)` | — | `i32` (the stored score less one point per whole decay window of silence; `0` when no outcome was ever recorded) | — | — |
| `stored_reporter_score(reporter: Address)` | — | `i32` (the score before decay) | — | — |
| `last_report_ledger(reporter: Address)` | — | `Option<u32>` (ledger of the last accepted report) | — | — |
| `set_score_decay_ledgers(decay_ledgers: u32)` | admin | `()` | — | `score_decay_updated decay_ledgers` |
| `score_decay_ledgers()` | — | `u32` (`0` when decay is off) | — | — |
| `transfer_admin(new_admin: Address)` | admin and new_admin | `()` | — | `admin_transferred {new_admin}` |
| `propose_upgrade(wasm_hash: BytesN<32>)` | admin | `()` | — | `upgrade_proposed {wasm_hash} executable_at_ledger` |
| `execute_upgrade()` | admin | `()` | `UpgradeNotProposed`, `UpgradeDelayNotElapsed` | `upgrade_executed {wasm_hash}` |
| `cancel_upgrade()` | admin | `()` | `UpgradeNotProposed` | `upgrade_cancelled {wasm_hash}` |
| `pending_upgrade()` | — | `Option<PendingUpgrade>` | — | — |

Rules:

- `set_reporter` appends the reporter to `ReporterIndex` if it is not already
  there. Changing an existing reporter's role or name leaves its position
  unchanged.
- `revoke` removes the reporter from `ReporterIndex`; the reporters after it
  move up one place, so the order stays first-indexed order.
- `reporter_count()` counts the addresses in `ReporterIndex` whose
  `Reporter(Address)` entry is still present.
- `reporters(start, limit)` returns up to `min(limit, 100)` addresses from
  `ReporterIndex` starting at position `start`, and an empty list when `start`
  is past the end.
- Soroban cannot enumerate storage keys, so a deployment upgraded from a
  version without `ReporterIndex` starts with an empty index. Reporters
  registered before the upgrade join it when the admin calls `set_reporter`
  for them again with their current role and name.
- `version()` returns the contract's `VERSION` constant, raised on every
  behavioural change. The wasm also carries `description` and `repository`
  entries in its contract metadata.

Errors (`RegistryError`): `ReporterNotFound = 1`, `InvalidName = 2`,
`UpgradeNotProposed = 3`, `UpgradeDelayNotElapsed = 4`, `InvalidMetadata = 5`,
`InvalidStakeAmount = 6`, `InsufficientStake = 7`, `InvalidMaxReporters = 8`,
`EmptyBatch = 9`, `InvalidConfirmWindow = 10`,
`PendingRegistrationNotFound = 11`, `RegistrationExpired = 12`,
`InvalidQuorum = 13`, `DuplicateDispute = 14`, `DisputeAlreadyRejected = 15`,
`HoldingPeriodElapsed = 16`, `TooManyTags = 17`, `UntrustedLedger = 18`.

Rules:

- `set_stake_requirement` configures the native XLM Stellar Asset Contract and
  a non-negative minimum balance in stroops. The admin supplies the network's
  native XLM SAC address.
- `register_reporter` checks that the proposed reporter's current XLM balance
  meets `MinStakeStroops`.
- `has_minimum_stake` compares the reporter's current XLM balance with the
  configured minimum. `coverage-ledger.post_supply` checks it on every post,
  so a reporter that later falls below the requirement cannot submit a
  snapshot. This is a balance requirement, not a transfer or custody of XLM.

The display name is stored separately from `ReporterInfo` so existing reporter
records remain decodable. Soroban `Symbol` values are limited to 32 characters.

Errors (`RegistryError`): `ReporterNotFound = 1`, `InvalidName = 2`,
`UpgradeNotProposed = 3`, `UpgradeDelayNotElapsed = 4`,
`InsufficientStake = 5`, `InvalidStakeAmount = 6`, `InvalidMetadata = 7`,
`InvalidMaxReporters = 8`, `EmptyBatch = 9`, `InvalidQuorum = 10`,
`DuplicateDispute = 11`, `DisputeAlreadyRejected = 12`,
`HoldingPeriodElapsed = 13`, `InvalidConfirmWindow = 14`,
`PendingRegistrationNotFound = 15`, `RegistrationExpired = 16`,
`TooManyTags = 17`, `UntrustedLedger = 18`,
`TransferToAlreadyRegisteredReporter = 19`, `SelfTransfer = 20`.

A reporter who rotates keys moves their registration with
`transfer_identity(from, to)`. Both addresses must authorise it: `from`
because the registration and its stake are theirs to move, and `to` because
the stake, and the slashing exposure that comes with it, must not be forced
onto an unwilling address. Everything keyed to the reporter moves across —
role, name, `added_at`, stake, score, expiry, display name, metadata hash,
contact URI, access role and category tags, with the category reverse index
re-pointed — so no standing is lost. The source address is left unregistered
and any half-finished registration on it is dropped. `from == to` is rejected
with `SelfTransfer`, and a `to` that is already registered with
`TransferToAlreadyRegisteredReporter`.

Two-factor reporter activation splits onboarding into `register_reporter`
(admin creates a `PendingReporter` entry expiring at `current_ledger +
confirm_window_ledgers`) and `confirm_registration` (the reporter themselves
accepts before expiry, moving the entry to `Reporter(Address)`). While pending,
`role_of` and `get_reporter` return `None`, so pending entries cannot be used
for `post_reserve` or `post_supply`. Expired pending entries are cleaned up by
`cleanup_expired_registration`, which removes the entry and emits
`reporter_registration_expired`.
Errors (`RegistryError`): `ReporterNotFound = 1`, `InvalidName = 2`, `UpgradeNotProposed = 3`,
`UpgradeDelayNotElapsed = 4`, `InsufficientStake = 5`,
`InvalidStakeAmount = 6`, `InvalidMetadata = 7`, `InvalidMaxReporters = 8`,
`EmptyBatch = 9`, `InvalidQuorum = 10`, `DuplicateDispute = 11`,
`DisputeAlreadyRejected = 12`, `HoldingPeriodElapsed = 13`,
`InvalidConfirmWindow = 14`, `PendingRegistrationNotFound = 15`,
`RegistrationExpired = 16`, `TooManyTags = 17`, `UntrustedLedger = 18`,
`TransferToAlreadyRegisteredReporter = 19`, `SelfTransfer = 20`,
`AlreadyEndorsed = 21`, `EndorsementNotFound = 22`,
`TooManyEndorsements = 23`, `InsufficientEndorsements = 24`,
`SelfEndorsement = 25`, `InvalidInactivityPolicy = 26`,
`NotWhitelisted = 27`, `ReporterBanned = 28`.

A banned reporter is blocked from every registration path for good: there is
no `unban`. `ban_reporter` records `Banned(Address)` and, when the address is
registered, removes the registration exactly as `revoke` does (entry, metadata,
display name and stake, with the same events). `set_reporter` refuses a banned
address with `ReporterBanned` after the name check. Banning an address that was
never registered is allowed and idempotent, so an admin can block a known bad
actor before it tries to join. `is_banned` is a public view; a ban entry
follows the persistent TTL policy, so it is restored rather than forgotten if
archived.

Reporter metadata is optional and lives under its own `Metadata(Address)` key,
not in `ReporterInfo`. A reporter registered before metadata existed therefore
keeps its stored entry, and `get_reporter` keeps its old shape. `revoke`
removes both entries (and clears any tracked `Stake(Address)` entry, emitting
`stake_changed` to `0` when the previous stake was positive). `update_reporter_metadata` replaces the whole metadata
record: a `None` field clears that field, and the reporter must be registered.
`set_reporter` does not touch metadata or stake.

A reporter may pin a longer metadata document on IPFS and commit to it with
`set_reporter_metadata_hash`; `None` clears the commitment, and `revoke`
removes it. `verify_reporter_metadata` returns whether
`sha256(metadata)` equals the commitment, and `false` when there is none.
Contracts cannot fetch from IPFS, so the caller fetches the document and passes
its exact bytes; a document too large for a transaction can be checked
off-chain against `get_reporter_metadata_hash`. A match proves the bytes are
what the reporter committed to, not that the claims are true or that the
document is still pinned.

The commitment is the digest of the document, not a CID. The two correspond
only for a document stored as a single raw block (CIDv1, `raw` codec,
sha2-256), where the CID's multihash digest is this hash. A CIDv0 (`Qm...`), or
a document split into chunks, hashes a DAG node instead and will not match.

A reporter's on-chain display name is optional and lives under its own
`ReporterDisplayName(Address)` key, so entries stored before it existed are
unaffected and `get_reporter` keeps its shape. Only the registered reporter
can set it, with `set_reporter_name`; calling it again replaces the name.
The 32-character maximum is enforced by the `Symbol` type itself (a longer
symbol cannot be constructed or passed in). `get_reporter_name` returns
`None` until a name is set, and `revoke` removes the name with the other
entries. `set_reporter` does not touch it.

The `ReporterIndex` is what makes `reporter_count` possible without an
enumeration primitive: `set_reporter` appends an address the first time it is
registered (a later role or name change is not a second reporter), and
`revoke` removes it. The index entry is deleted with the last reporter, so an
empty registry leaves no index behind. `reporter_count` counts the indexed
addresses whose `Reporter(Address)` entry is still present, so the answer
follows the registrations rather than the index. TTL expiry does not remove a
reporter: an archived persistent entry is restored when a transaction touches
it (see [storage.md](storage.md)), so `revoke` is the only way a registration
stops counting.

Tracked stake lives under `Stake(Address)` and defaults to `0` when absent.
`top_up_stake` and `reduce_stake` require positive `amount` (`> 0`), and
`reduce_stake` removes the key when the balance reaches `0`. Both emit
`stake_changed {reporter} old_stake, new_stake` after the state change.

### Deposit receipts (issue #356)

A reporter holds one deposit receipt per unit of tracked stake, so a reader can
check a stake, and the total across all reporters, from the registry alone.

- **Mint and burn.** Receipts have no entry point of their own. Every stake
  change settles the reporter's receipts to the new stake: `top_up_stake`
  mints, `reduce_stake` burns, and `revoke` and `batch_deregister` burn all of
  them. The receipt event follows `stake_changed` in the same transaction.
- **No double mint or burn.** The amount is the difference between the new
  stake and the receipts already held, not the caller's `amount`, so the same
  stake cannot be receipted twice, and a reporter listed twice in one
  `batch_deregister` is burned once.
- **Totals.** `receipt_supply()` is always the sum of every
  `receipt_balance`. A top-up that would push it past `i128` fails with
  `InvalidStakeAmount`.
- **Not transferable, not redeemable.** The registry holds no money and tracked
  stake is a figure the admin records. A receipt proves that record; it is not
  a SEP-41 token and gives no claim on funds. There is no transfer or approve.
- **Stake from before receipts.** A registry upgraded with stake already
  recorded reads `receipt_balance = 0` for it. The reporter's next stake change
  mints the full new stake, even when that change is a reduction; a revoke
  emits no `receipt_burned`, because nothing was minted.

Rules:

- **Batch registration.** `batch_register` is `set_reporter` for a list: the
  same name rule per entry, the same upsert (an existing reporter keeps its
  `added_at` and changes role and name), and one `reporter_set` event per
  entry. Every entry is validated before the first is written, and a failed
  call reverts the transaction, so the batch is all or nothing. An empty list
  is refused with `EmptyBatch` rather than silently doing nothing. Duplicate
  addresses in one batch apply in order; the last entry wins. Metadata and
  stake are untouched, exactly as with `set_reporter`.
- **Probation for new reporters.** `set_probation_period(period_secs)` sets how
  many seconds a newly registered reporter is on probation; `0` (the default)
  disables it. `is_on_probation(reporter)` returns `true` while
  `current timestamp < added_at + period_secs`. Probation limits posting
  rights: a probationary auditor or transcriber cannot post or amend reserve
  reports (`coverage-ledger` returns `ReporterOnProbation`), while supply
  posters keep posting supply snapshots and issuer-signed reports are exempt.
  Changing an existing reporter's role or name keeps `added_at`; revoking and
  re-adding starts a fresh probation.
- **The per-asset reporter cap.** `max_reporters()` is the registry-level cap
  on how many reporters one asset may hold, default
  `DEFAULT_MAX_REPORTERS_PER_ASSET = 20`, set with `set_max_reporters` and read
  by the coverage ledger when a reporter posts for an asset for the first
  time. The registry does not know which assets a reporter will speak for, so
  it stores the setting and does not enforce it: `set_reporter` and
  `batch_register` cannot bypass it, because the ledger applies it at post
  time. See [the coverage-ledger rules](#rules-1).

Rules:

- **Whitelist mode.** While whitelist mode is on, `set_reporter` rejects a
  new reporter whose address is not whitelisted with `NotWhitelisted`.
  Changing the role or name of an already registered reporter still works, so
  turning the mode on does not freeze existing reporters. Whitelist entries
  are kept apart from registrations: approving an address does not register
  it, and unwhitelisting an address does not revoke it; it only blocks that
  address from being registered again.
- **Delegated stake.** `delegate_stake` lets any address lock tracked stake
  on a registered reporter's behalf. The delegator authorises the call and
  the amount is added both to `Stake(reporter)` and to
  `Delegation(reporter, delegator)`. `withdraw_delegated_stake` returns only
  what that delegator locked for that reporter, and fails with
  `InsufficientStake` when the amount exceeds it. Both functions require a
  positive `amount` and fail with `InvalidStakeAmount` if the addition would
  overflow `i128`. `revoke` leaves stake and delegation entries in place, so
  a delegator can withdraw even after the reporter is revoked. Stake is
  tracked accounting; the registry holds no money.

Errors (`RegistryError`): `ReporterNotFound = 1`, `InvalidName = 2`,
`UpgradeNotProposed = 3`, `UpgradeDelayNotElapsed = 4`, `NotWhitelisted = 5`,
`InvalidStakeAmount = 6`, `InsufficientStake = 7`.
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
| `IssuerDelegate(Address)` | persistent | `Address`: the account the asset's issuer appointed to post `IssuerSigned` reports for it; absent when none is set |
| `RecentReports` | persistent | `Vec<RecentReport>`: the most recently posted reports across all assets, newest first, capped at 50 |
| `Dispute(Address, u64)` | persistent | `DisputeRecord`: an active dispute keyed by `(sac, as_of)` |
| `DisputeHold` | instance | `u32`: number of ledgers a disputed report is frozen for (default: `DAY_IN_LEDGERS`) |
| `AssetDisputes(Address)` | persistent | `Vec<u64>`: active dispute `as_of` values for the asset, removed on delist |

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
| `post_supply(poster: Address, sac: Address, amount: i128, ledger: u32, breakdown_hash: BytesN<32>)` | poster | `()` | `NotSupplyPoster`, `AssetNotListed`, `InsufficientStake`, `InvalidAmount`, `InvalidHash`, `FutureLedger`, `StaleLedger`, `LedgerTooOld` | `supply_posted {sac} amount, ledger, breakdown_hash, poster` |
| `batch_delist(assets: Vec<Address>)` | admin | `()` | — | `asset_delisted {sac}` for each listed asset removed |
| `batch_post_report(reporter: Address, reports: Vec<ReportPost>)` | reporter | `Vec<Tier>` | `EmptyBatch`, plus every `post_reserve` error per entry | `reserve_posted` per entry |
| `amend_report(reporter: Address, sac: Address, amount: i128, doc_hash: BytesN<32>, doc_uri: String)` | reporter | `Tier` | `AssetNotListed`, `NotReporter`, `ReporterOnProbation`, `InvalidAmount`, `InvalidUri`, `UriTooShort`, `ImplausibleAmount`, `NoReportToAmend`, `AmendmentWindowExpired` | `reserve_amended {sac, tier} amount, previous_amount, as_of, reporter, doc_hash, doc_uri` |
| `post_supply(poster: Address, sac: Address, amount: i128, ledger: u32, breakdown_hash: BytesN<32>)` | poster | `()` | `NotSupplyPoster`, `AssetNotListed`, `InvalidAmount`, `FutureLedger`, `StaleLedger`, `LedgerTooOld` | `supply_posted {sac} amount, ledger, breakdown_hash, poster` |
| `post_reserve(reporter: Address, sac: Address, amount: i128, as_of: u64, doc_hash: BytesN<32>, doc_uri: String)` | reporter | `Tier` | `NotReporter`, `AssetNotListed`, `InvalidAmount`, `FutureTimestamp`, `StaleReport`, `InvalidUri`, `ImplausibleAmount`, `TooManyReporters`, `TooManyReportersPerAsset` | `reserve_posted {sac, tier} amount, as_of, reporter, doc_hash, doc_uri` |
| `post_reserve(reporter: Address, sac: Address, amount: i128, as_of: u64, doc_hash: BytesN<32>, doc_uri: String)` | reporter | `Tier` | `NotReporter`, `AssetNotListed`, `InvalidAmount`, `FutureTimestamp`, `StaleReport`, `InvalidUri`, `ImplausibleAmount`, `TooManyReporters` | `reserve_posted {sac, tier} amount, as_of, reporter, doc_hash, doc_uri` |
| `set_issuer_delegate(sac: Address, delegate: Option<Address>)` | asset's issuer | `()` | `AssetNotListed` | `issuer_delegate_set {sac} delegate` when `Some`, `issuer_delegate_cleared {sac}` when `None` |
| `get_issuer_delegate(sac: Address)` | — | `Option<Address>` | — | — |
| `can_post_report(reporter: Address, sac: Address, amount: i128, as_of: u64, doc_hash: BytesN<32>, doc_uri: String)` | — | `Result<(), LedgerError>` | `Paused`, `AssetNotListed`, `NotReporter`, `InvalidAmount`, `InvalidUri`, `FutureTimestamp`, `ImplausibleAmount`, `StaleReport`, `TooManyReporters` | — |
| `post_reserve(reporter: Address, sac: Address, amount: i128, as_of: u64, doc_hash: BytesN<32>, doc_uri: String)` | reporter | `Tier` | `NotReporter`, `AssetNotListed`, `ReporterOnProbation`, `InvalidAmount`, `FutureTimestamp`, `StaleReport`, `InvalidUri`, `UriTooShort`, `ImplausibleAmount`, `TooManyReporters` | `reserve_posted {sac, tier} amount, as_of, reporter, doc_hash, doc_uri` |
| `post_reserve` | reporter | `Tier` | also `TooManyReportersPerAsset` |
| `amend_report(reporter: Address, sac: Address, amount: i128, doc_hash: BytesN<32>, doc_uri: String)` | reporter | `Tier` | `NotReporter`, `AssetNotListed`, `ReporterOnProbation`, `InvalidAmount`, `StaleReport`, `InvalidUri`, `UriTooShort`, `ImplausibleAmount`, `NoReportToAmend`, `AmendmentWindowExpired` | `reserve_amended {sac, tier} ...` |
| `retract_reserve(reporter: Address, sac: Address)` | reporter | `()` | `AssetNotListed`, `NotReporter`, `NoReportToRetract` | `reserve_retracted {sac, tier} reporter, as_of` |
| `can_post_reserve(reporter: Address, sac: Address, amount: i128, as_of: u64, doc_hash: BytesN<32>, doc_uri: String)` | — | `Result<(), LedgerError>` | `Paused`, `AssetNotListed`, `NotReporter`, `InvalidAmount`, `InvalidUri`, `FutureTimestamp`, `ImplausibleAmount`, `StaleReport`, `TooManyReporters` | — |
| `post_reserves(reporter: Address, entries: Vec<ReserveEntry>)` | reporter | `Vec<Tier>` (one per entry, in order) | `EmptyBatch`, plus every error `post_reserve` can raise for any entry | one `reserve_posted {sac, tier} ...` per entry |
| `get_asset(sac)` | — | `Option<AssetRecord>` | — | — |
| `get_supply(sac)` | — | `Option<SupplySnapshot>` | — | — |
| `get_report(sac, tier: Tier)` | — | `Option<ReserveReport>` (the freshest report at that tier that counts) | — | — |
| `get_reports(sac)` | — | `Vec<ReserveReport>` (every stored report that counts: strongest tier first, then first-post order within a tier) | — | — |
| `coverage(sac, min_tier: Tier)` | — | `Option<Coverage>` | — | — |
| `is_covered(sac, min_bps: u32, max_age: u64, min_tier: Tier)` | — | `bool` | — | — |
| `snapshot_coverage(sac, min_tier: Tier)` | none (permissionless) | `CoverageSnapshot` | `AssetNotListed`, `NoCoverage` | `coverage_snapshotted {sac} min_tier, coverage, ledger, timestamp` |
| `get_snapshot(sac)` | — | `Option<CoverageSnapshot>` | — | — |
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

Errors (`LedgerError`): `NotAStellarAsset = 1`, `AlreadyListed = 2`,
`AssetNotListed = 3`, `NotSupplyPoster = 4`, `NotReporter = 5`,
`InvalidAmount = 6`, `FutureLedger = 7`, `StaleLedger = 8`,
`FutureTimestamp = 9`, `StaleReport = 10`, `InvalidUri = 11`,
`ImplausibleAmount = 12`, `TooManyReporters = 13`,
`UpgradeNotProposed = 14`, `UpgradeDelayNotElapsed = 15`, `NotAWatcher = 16`,
`AlreadyDisputed = 17`, `DisputeNotFound = 18`, `SelfAlias = 19`,
`Paused = 20`, `InsufficientStake = 21`, `LedgerTooOld = 22`,
`NoReportToRetract = 23`, `TooManyReportersPerAsset = 24`,
`UriTooShort = 25`, `InvalidHash = 26`, `AliasCycle = 27`,
`AliasMaxDepthExceeded = 28`, `NoPreviousReport = 29`,
`InvalidFeedKey = 30`, `RateLimited = 31`, `EmptyBatch = 32`.

`ImplausibleAmount = 12`, `TooManyReporters = 13`, `UpgradeNotProposed = 14`,
`UpgradeDelayNotElapsed = 15`, `SelfAlias = 16`, `Paused = 17`,
`LedgerTooOld = 18`, `NoReportToRetract = 19`,
`TooManyReportersPerAsset = 20`.

The error enum as shipped in this revision also carries `InsufficientStake = 16`,
`SelfAlias = 17`, `Paused = 18`, `LedgerTooOld = 19`,
`NoReportToRetract = 20`, `TooManyReportersPerAsset = 21`,
`UriTooShort = 22`, `NotAWatcher = 23`, `AlreadyDisputed = 24`,
`DisputeNotFound = 25`, `NoReportToAmend = 26`,
`AmendmentWindowExpired = 27`, `EmptyBatch = 28`,
`ReporterOnProbation = 29`; codes are append-only.
`LedgerTooOld = 18`, `NoReportToRetract = 19`, `UriTooShort = 20`.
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
| `deposit(from: Address, amount: i128)` | from | `i128` new balance | `InvalidAmount`, `NotCovered` | `deposited {from} amount` |
| `withdraw(to: Address, amount: i128)` | to | `i128` new balance | `InvalidAmount`, `InsufficientBalance` | `withdrawn {to} amount` |
| `balance(of: Address)` | — | `i128` | — | — |
| `config()` | — | `VaultConfig` | — | — |
| `can_deposit()` | — | `bool` | — | — |
| `migrate(new_vault: Address, holders: Vec<Address>)` | ledger admin | `()` | `Migrated`, `InvalidMigration` | `vault_migrated {new_vault} total, accounts` |
| `import_migration(from_vault: Address, migration: VaultMigration)` | ledger admin and from_vault | `()` | `Migrated`, `InvalidMigration` | `migration_imported {from_vault} total, accounts` |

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
- `migrate` records `MigratedTo(new_vault)`, clears the listed balances,
  transfers the summed tokens to `new_vault`, and calls
  `new_vault.import_migration(old_vault, migration)` with the config and the
  non-zero balances. The new vault checks the config matches its own, records
  `MigratedFrom(old_vault)`, and writes the balances.
- After migration the old vault refuses `deposit` and `withdraw` with
  `Migrated` (a second `migrate` also fails with `Migrated`). `balance` on the
  old vault reads zero for the migrated holders. A new vault can import only
  once. Users continue on the new vault address.

`set_withdrawal_tiers(small_delay, large_delay)` stores a fast delay for
withdrawals at or below `large_withdrawal_threshold` and a slow delay for
withdrawals above it. `small_delay` must not exceed `large_delay`, and neither
may overflow the current timestamp; otherwise `InvalidDelay` is raised. Calling
`set_withdrawal_delay` clears the tier overrides, and `withdrawal_delays()`
returns the effective `(small_delay, large_delay)` pair.

Errors (`VaultError`): `InvalidAmount = 1`, `NotCovered = 2`,
`InsufficientBalance = 3`, `InvalidThreshold = 4`, `NoPendingWithdrawal = 5`,
`WithdrawalDelayNotElapsed = 6`, `NoPendingAdmin = 7`, `InvalidDelay = 8`,
`Unauthorized = 9`, `InvalidSlashConfig = 10`, `DisputeNotConfirmed = 11`,
`InvalidSlashAmount = 12`, `AlreadySlashed = 13`. Causes and remedies, and the
asset-contract errors a vault call can surface: [ERRORS.md](ERRORS.md#vaulterror).

### Emergency withdrawal override (issue #248)

A vault admin needs a way to move a depositor's funds out in an incident --
a compromised depositor key, a frozen asset, a wind-down -- without the
normal coverage gate and withdrawal approver standing in the way. Giving the
admin that power outright would make them a custodian, so it is time-locked
instead.

`propose_emergency_withdrawal` records one pending withdrawal and returns the
timestamp at which it may run: always `EMERGENCY_WITHDRAWAL_DELAY_SECS`
(48 hours) ahead. The delay is a constant, not a setting, so an admin cannot
shorten the window on the withdrawal they are about to make. Only one may be
pending at a time, so the withdrawal depositors were told about by
`emergency_withdrawal_proposed` is the one that runs, and
`cancel_emergency_withdrawal` abandons it.

`execute_emergency_withdrawal` rechecks the balance before transferring: a
withdrawal the owner has since spent down through the normal path cannot
overdraw them. It is deliberately **not** gated on the pause, because an
incident is exactly when this path is needed; the 48-hour notice, not the
vault's operating state, is what protects depositors.

### Audit log

The vault keeps an append-only log of its mutations in persistent storage. No
function updates or removes an entry. `AuditEntry` holds `seq` (from 0),
`action`, `actor`, `amount` (0 when no asset amount applies) and `timestamp`.

Actions: `Initialized`, `ThresholdsUpdated`, `Deposit`, `WithdrawalRequested`,
`WithdrawalExecuted`, `WithdrawalQueued`, `WithdrawalDelaySet`,
`AdminProposed`, `AdminTransferred`. A call that fails records nothing.

- `get_audit_log(start: u64, limit: u32) -> Vec<AuditEntry>`: oldest first,
  at most 50 entries. No auth.
- `audit_log_count() -> u64`: entries written so far. No auth.

### Delta reporting, reserve whitelist and reserve snapshots (issues #297, #307, #280)

`post_reserve_delta(reporter, sac, delta, as_of, doc_hash, doc_uri)` restates
the reporter's own latest figure at the tier they speak at now by a signed
`delta`, instead of resubmitting the whole amount. The resulting figure goes
through every `post_reserve` check (tier, plausibility, staleness, reporter
caps, document floor) and is stored as a full `ReserveReport`, emitting
`reserve_posted` with the resulting amount followed by
`reserve_delta_posted {sac, tier} delta, amount_after, reporter, as_of`.
`delta == 0`, a result below zero, and overflow are `InvalidAmount`; a
reporter with no stored figure at their current tier (including after a role
change) gets `NoPreviousReport = 29` and must post a full figure first. The
document attests the resulting figure, not just the change.

The covered vault gains an opt-in reserve denomination whitelist.
`set_approved_reserve(asset, approved)` (admin, idempotent, returning
whether the set changed) maintains the approved set;
`set_reserve_whitelist_enabled(bool)` (admin) turns enforcement on. It is off
by default, including on vaults deployed before it existed, so enabling it is
the deliberate step that starts refusing deposits whose configured asset is
not approved, with `ReserveAssetNotApproved = 9`. Removal never affects
existing balances or withdrawals. `can_deposit()` reflects the whitelist as
well as coverage. Events: `reserve_approval_changed {asset} approved`,
`reserve_whitelist_toggled enabled`.

For auditors, the vault records reserve snapshots: `ReserveSnapshot { asset,
total_reserves, ledger, timestamp }`, where `total_reserves` is the vault's
whole token balance. Deposits and withdrawals record one automatically;
`record_reserve_snapshot()` (admin) records one on demand. Storage is a
bounded ring of the most recent `MAX_RESERVE_SNAPSHOTS = 32` ledgers (a second
record in one ledger replaces the first), emitting
`reserve_snapshot_recorded {asset} total_reserves, ledger`.
`reserve_snapshot_at(ledger)` returns the snapshot recorded at or before that
ledger, or `None` when the ring holds nothing that old;
`latest_reserve_snapshot()` reads the newest entry. Soroban
cannot reconstruct state at a past ledger, so snapshots answer only from when
this feature was deployed and only for retained ledgers; older history lives
in events, off-chain. Both contracts' `version()` is now 2.

The vault has an admin, set in the constructor, who configures the coverage
fee. `set_fee(fee_bps, recipient)` stores the fee in basis points and the
address that receives it; `MAX_FEE_BPS = 1_000` (10%) is the ceiling, and a
larger value fails with `InvalidFee`. Both values are stored together. A
vault that never called `set_fee` takes no fee and has no recipient; a rate
of `0` takes no fee and leaves the last recipient stored. `fee_bps()` and
`fee_recipient()` are public views.

On a successful `deposit`, the vault takes
`fee = amount * fee_bps / 10_000` (rounded down) from the deposited amount and
sends it from the vault to the recipient in the same transaction. The
depositor is credited with `amount - fee`, while `deposited {from} amount`
records the gross amount transferred in, unchanged from before the fee
existed. When `fee > 0` the vault also publishes
`fee_charged {from, recipient} fee, net`, where `net = amount - fee`, so an
indexer can reconcile the two figures without knowing the current rate. A fee
that rounds down to zero publishes no `fee_charged` event. The coverage gate
is checked on the gross amount, exactly as before.

Errors (`VaultError`): `InvalidAmount = 1`, `NotCovered = 2`,
`InsufficientBalance = 3`, `InvalidFee = 4`. Causes and remedies, and the
asset-contract errors a vault call can surface:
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

### Reporter suspension (issue #239)

An admin can temporarily lock a registered reporter without revoking them.
The reporter stays in the registry, keeps their role, name, metadata and stake,
and remains in the reporter index. While a suspension is active:

- `role_of(reporter)` returns `None`, so `coverage-ledger` refuses new posts.
- `is_reporter_active(reporter)` returns `false`.
- `is_reporter_suspended(reporter)` returns `true` and
  `suspension_until(reporter)` returns the expiry timestamp.

The suspension is stored under `Suspension(Address)` (persistent, TTL extended
on write and active reads) as a Unix timestamp. It ends automatically when the
ledger timestamp reaches that value; an admin can also lift it early with
`unsuspend_reporter`. Revoking the reporter removes the suspension entry too.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `suspend_reporter(reporter: Address, duration_secs: u64)` | admin | `()` | `ReporterNotFound`, `InvalidSuspensionDuration` (zero) | `reporter_suspended {reporter} until` |
| `unsuspend_reporter(reporter: Address)` | admin | `()` | `ReporterNotFound` | `reporter_unsuspended {reporter}` (when a suspension was removed) |
| `is_reporter_suspended(reporter: Address)` | — | `bool` | — | — |
| `suspension_until(reporter: Address)` | — | `Option<u64>` | — | — |

`InvalidSuspensionDuration = 19`.

### Asset freeze (issue #240)

An admin can halt new supply and reserve posts for one listed asset without
delisting it. Existing reports remain readable, and coverage queries keep
answering from the stored figures.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `freeze_asset(sac: Address)` | admin | `()` | `AssetNotListed` | `asset_frozen {sac}` |
| `unfreeze_asset(sac: Address)` | admin | `()` | `AssetNotListed` | `asset_unfrozen {sac}` |
| `is_asset_frozen(sac: Address)` | — | `bool` | — | — |

`AssetFrozen = 26`. `post_supply` and `post_reserve` fail with `AssetFrozen`
while the asset is frozen. Delisting an asset removes its freeze entry.

### Per-asset coverage window (issue #241)

An admin can override the caller-supplied `max_age` for one listed asset.
The override applies to `coverage_status`, `is_covered`, `is_covered_at` and
`coverage_bps` until it is cleared.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `set_asset_coverage_window(sac: Address, max_age_secs: u64)` | admin | `()` | `AssetNotListed`, `InvalidCoverageWindow` (zero) | `asset_coverage_window_set {sac} max_age_secs` |
| `clear_asset_coverage_window(sac: Address)` | admin | `()` | `AssetNotListed` | `asset_coverage_window_cleared {sac}` |
| `asset_coverage_window(sac: Address)` | — | `Option<u64>` | — | — |

`InvalidCoverageWindow = 27`.

### Vault slashing (issue #242)

A confirmed dispute in the registry can penalise the reporter's tracked stake.
The registry's admin names the vault as its slash authority with
`set_slash_authority`. The vault admin sets a slash fraction between 1 and
10,000 basis points, then calls `slash_reporter` for a reporter and a report
id whose registry dispute reached the rejection quorum. The vault calls
`registry.slash_stake` and records the report id so it cannot be slashed twice.

| Function | Auth | Returns | Errors | Event |
| --- | --- | --- | --- | --- |
| `set_slash_config(slash_bps: u32)` | vault admin | `()` | `InvalidSlashConfig` | `slash_config_set slash_bps` |
| `get_slash_bps()` | — | `u32` | — | — |
| `slash_reporter(reporter: Address, report_id: BytesN<32>)` | vault admin | `i128` remaining stake | `InvalidSlashConfig`, `AlreadySlashed`, `DisputeNotConfirmed`, `InvalidSlashAmount` | `reporter_slashed {reporter, report_id} amount, remaining_stake` |

The registry appends `NotSlashAuthority = 20` and exposes `slash_authority() ->
Option<Address>` and `dispute_confirmed(report_id) -> bool`.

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
