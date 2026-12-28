# Error reference

Every error the three Plimsoll contracts can raise: its number, what triggers
it, and what the caller should do about it. Front ends and SDKs should map
errors from this page rather than keep their own tables.

The variants are defined in each contract's `lib.rs` (`RegistryError`,
`LedgerError`, `VaultError`). [SPEC.md](SPEC.md) says which function may
raise which error. This page explains each one.

## Reading an error

A failed call or simulation reports a contract error as
`Error(Contract, #N)`. **N only means something together with the contract
that raised it.** The three contracts number their errors independently, so
`#2` is `InvalidName` from the registry, `AlreadyListed` from the ledger and
`NotCovered` from the vault. Take the contract id from the failed invocation
(the diagnostic events name it) before you look N up.

When a contract calls another and the callee fails, the callee's error is the
one that comes back. In practice:

- `covered-vault.deposit` and `withdraw` move tokens through the asset's
  Stellar Asset Contract (SAC). If the transfer fails, the caller sees the
  **SAC's** error code, not a vault code. See
  [Errors from the asset contract](#errors-from-the-asset-contract).
- `coverage-ledger` calls `reporter-registry.role_of` and the SAC's `name`,
  but neither can fail on a valid deployment, so a ledger call only ever
  fails with a ledger code.
- `coverage-ledger.is_covered` and `coverage` never fail. Every reason an
  asset might not qualify comes back as `false` or `None`.

### Numbers are never reused or renumbered

The indexer, the web app and third-party front ends decode errors by number.
So a variant's number is fixed for good once it ships:

- New errors are **appended** with the next free number.
- A variant that stops being raised keeps its number, which is not given to
  anything else.
- No existing variant is renumbered, whatever the reason.

[AGENTS.md](../AGENTS.md) makes this a rule for every change, and the
end-to-end test in [tests/e2e](../tests/e2e/tests/scenario.rs) asserts several
codes as literal numbers, so a renumbering fails CI.

## Quick lookup

| N | reporter-registry | coverage-ledger | covered-vault |
| ---: | --- | --- | --- |
| 1 | [`ReporterNotFound`](#1-reporternotfound) | [`NotAStellarAsset`](#1-notastellarasset) | [`InvalidAmount`](#1-invalidamount) |
| 2 | [`InvalidName`](#2-invalidname) | [`AlreadyListed`](#2-alreadylisted) | [`NotCovered`](#2-notcovered) |
| 3 | `UpgradeNotProposed` | [`AssetNotListed`](#3-assetnotlisted) | [`InsufficientBalance`](#3-insufficientbalance) |
| 4 | `UpgradeDelayNotElapsed` | [`NotSupplyPoster`](#4-notsupplyposter) | [`Migrated`](#4-migrated) |
| 5 | `InvalidMetadata` | [`NotReporter`](#5-notreporter) | [`InvalidMigration`](#5-invalidmigration) |
| 6 | `InvalidStakeAmount` | [`InvalidAmount`](#6-invalidamount) | [`BelowMinimumDeposit`](#6-belowminimumdeposit) |
| 7 | `InsufficientStake` | [`FutureLedger`](#7-futureledger) | [`InvalidMaturity`](#7-invalidmaturity) |
| 8 | `TooManyTags` | [`StaleLedger`](#8-staleledger) | |
| 9 | `UntrustedLedger` | [`FutureTimestamp`](#9-futuretimestamp) | |
| 7 | | [`FutureLedger`](#7-futureledger) | |
| 8 | | [`StaleLedger`](#8-staleledger) | |
| 9 | | [`FutureTimestamp`](#9-futuretimestamp) | |
| 10 | | [`StaleReport`](#10-stalereport) | |
| 11 | | [`InvalidUri`](#11-invaliduri) | |
| 12 | | [`ImplausibleAmount`](#12-implausibleamount) | |
| 13 | | [`TooManyReporters`](#13-toomanyreporters) | |
| 14 | | `UpgradeNotProposed` | |
| 15 | | `UpgradeDelayNotElapsed` | |
| 16 | | `SelfAlias` | |
| 17 | | `Paused` | |
| 18 | | `LedgerTooOld` | |
| 19 | | `NoReportToRetract` | |
| 20 | | [`NoCoverage`](#20-nocoverage) | |

## RegistryError

Raised by `reporter-registry`. Every function that can fail is admin-only,
so these errors reach maintainers rather than end users.

### 1 `ReporterNotFound`

- **Raised by:** `revoke(reporter)`.
- **Cause:** `reporter` has no entry in the registry. Either it was never
  added or it has already been revoked.
- **Remedy:** Check `get_reporter(reporter)` first. If it returns `None`, the
  address already has no role and nothing needs revoking. Make sure you passed
  the reporter's address, not their name.

### 2 `InvalidName`

- **Raised by:** `set_reporter(reporter, role, name)`.
- **Cause:** `name` is empty or longer than 64 bytes. The limit is in UTF-8
  bytes, not characters, so a 30-character name in a non-Latin script can
  exceed it.
- **Remedy:** Use a short, non-empty display name of 1 to 64 bytes.

### 10 `CooldownActive`

- **Raised by:** `set_reporter(reporter, role, name)`.
- **Cause:** `reporter` was revoked in the last
  `RE_REGISTER_COOLDOWN_LEDGERS` (17,280) ledgers, and the address has no
  active entry. A role or name change on an active reporter is not blocked.
- **Remedy:** Wait until the cooldown has elapsed, then register the address
  again. Read the current ledger sequence and compare it with the ledger at
  which the `reporter_revoked` event was emitted.

### 11 `InvalidApiKeyHash`

- **Raised by:** `set_reporter_api_key(reporter, api_key_hash)`.
- **Cause:** `api_key_hash` is all zeros. A zero hash is what a caller sends
  when it forgot to compute the hash, and it would let anyone who submits 32
  zero bytes pass verification.
- **Remedy:** Compute SHA-256 over the API key bytes and pass the 32-byte
  digest. To remove a key, call `clear_reporter_api_key` instead.

### 19 `InvalidSuspensionDuration`

- **Raised by:** `suspend_reporter(reporter, duration_secs)`.
- **Cause:** `duration_secs` is zero, so the suspension would end immediately.
- **Remedy:** Pass a positive duration in seconds, or use
  `unsuspend_reporter` to lift an existing suspension.

### 20 `NotSlashAuthority`

- **Raised by:** `reporter-registry.slash_stake(caller, reporter, amount)`.
- **Cause:** `caller` is not the slash authority configured by the registry
  admin with `set_slash_authority`, or no authority is configured.
- **Remedy:** Have the registry admin set the vault as slash authority first,
  and call through that vault.

## LedgerError

Raised by `coverage-ledger`. Each write checks its errors in a fixed order, so
when several apply the caller sees the first:

| Function | Order checked |
| --- | --- |
| `list_asset` | `NotAStellarAsset` (not a SAC), `AlreadyListed`, `NotAStellarAsset` (SAC name has no issuer) |
| `post_supply` | auth, `NotSupplyPoster`, `AssetNotListed`, `InvalidAmount`, `FutureLedger`, `StaleLedger` |
| `post_reserve` | auth, `AssetNotListed`, `NotReporter`, `InvalidAmount`, `InvalidUri`, `FutureTimestamp`, `ImplausibleAmount`, `StaleReport`, `TooManyReporters` |
| `snapshot_coverage` | `AssetNotListed`, `NoCoverage` |

### 1 `NotAStellarAsset`

- **Raised by:** `list_asset(sac)`.
- **Cause:** `sac` is not the built-in Stellar Asset Contract of an issued
  asset. Any of these:
  - The address is a Wasm contract, such as a custom SEP-41 token. Those are
    out of scope for v0.1 because they have no standard total-supply source.
  - The address is an account (`G...`), or a contract that does not exist.
  - The address is the SAC for native XLM, whose `name()` is `native`. XLM has
    no issuer and no reserves.
- **Remedy:** Pass the SAC address of a classic issued asset. Derive it with
  `stellar contract id asset --asset CODE:ISSUER --network <network>`, and
  deploy it with `stellar contract asset deploy` if nobody has yet.

### 2 `AlreadyListed`

- **Raised by:** `list_asset(sac)`.
- **Cause:** The asset is already listed. Listing is permissionless and
  happens once per asset.
- **Remedy:** Nothing is wrong. Treat it as success and read the existing
  record with `get_asset(sac)`.

### 3 `AssetNotListed`

- **Raised by:** `post_supply`, `post_reserve`, `snapshot_coverage`.
- **Cause:** No asset record exists for `sac`.
- **Remedy:** Call `list_asset(sac)` (anyone can), then post again. Check that
  `sac` is the asset's SAC address and not the issuer's account address.

### 4 `NotSupplyPoster`

- **Raised by:** `post_supply`.
- **Cause:** `poster` does not hold the `SupplyPoster` role in the registry.
  It was never added, was revoked, or holds a different role. An auditor
  cannot post supply.
- **Remedy:** Sign with the registered supply-poster account. A maintainer can
  grant the role with `reporter-registry.set_reporter(poster, SupplyPoster, name)`.

### 5 `NotReporter`

- **Raised by:** `post_reserve`.
- **Cause:** `reporter` is not the asset's issuer account and holds neither
  the `Auditor` nor the `Transcriber` role. A `SupplyPoster`, a revoked
  reporter and an unknown address all land here.
- **Remedy:** Sign with the issuer account (gives the `IssuerSigned` tier), or
  ask a maintainer to register the address as an auditor or transcriber.
  Issuer-signed reports must come from the exact issuer account in
  `get_asset(sac).issuer`, not from a distribution account.

### 6 `InvalidAmount`

- **Raised by:** `post_supply`, `post_reserve`.
- **Cause:** `amount` is negative.
- **Remedy:** Post a non-negative figure in the asset's smallest unit. Zero is
  allowed for both: zero supply means nothing is circulating, and zero
  reserves is a statement the protocol exists to be able to carry.

### 7 `FutureLedger`

- **Raised by:** `post_supply`.
- **Cause:** `ledger` is greater than the ledger the transaction executes in.
- **Remedy:** Post the sequence number of the ledger the supply was actually
  computed at, which is in the past by the time the transaction lands.

### 8 `StaleLedger`

- **Raised by:** `post_supply`.
- **Cause:** `ledger` is not greater than the stored snapshot's `ledger`.
  Snapshots must move strictly forward. A retried submission whose first
  attempt actually succeeded also lands here.
- **Remedy:** Read `get_supply(sac)`. If its `ledger` is the one you were
  posting, your figure is already on chain. Otherwise recompute at a later
  ledger and post that.

### 9 `FutureTimestamp`

- **Raised by:** `post_reserve`.
- **Cause:** `as_of` is later than the ledger's close time. The ledger clock
  can lag wall-clock time by several seconds, so "now" from your machine can
  be in the ledger's future.
- **Remedy:** Set `as_of` to the date the reserve statement speaks for, which
  is in the past. If you mean "now", use the latest ledger's close time, not
  your local clock.

### 10 `StaleReport`

- **Raised by:** `post_reserve`, `batch_post_report`.
- **Cause:** `as_of` is not later than the `as_of` of this reporter's stored
  report at this tier. Staleness is per reporter: another reporter's report,
  however recent, never causes it. A retried submission whose first attempt
  succeeded also lands here. Within the amendment window, use `amend_report`
  to correct the figure instead of restating it.
- **Remedy:** Check `get_reports(sac)` for your existing report. If it is
  there, your figure is already on chain. Restating needs a later `as_of`
  than the one you posted before, or `amend_report` before the window closes.

### 11 `InvalidUri`

- **Raised by:** `post_reserve`.
- **Cause:** `doc_uri` is empty or longer than 256 bytes.
- **Remedy:** Point at the source document with a URI of 1 to 256 bytes. Use a
  stable, shorter link, or content-addressed storage such as `ipfs://...`. The
  `doc_hash` is what proves the content, so the URI only has to find it.

### 12 `ImplausibleAmount`

- **Raised by:** `post_reserve`.
- **Cause:** The figure would put coverage outside 1 bps (0.01%) to
  1,000,000 bps (10,000%) of the stored supply. The usual reason is a unit
  slip: amounts are in the smallest unit, 7 decimals for classic assets, so a
  figure typed in whole units is 10,000,000 times too small. The check is
  skipped when `amount` is zero, when there is no supply snapshot yet, and
  when the stored supply is zero.
- **Remedy:** Multiply whole units by `10_000_000` (for 7 decimals) and post
  again. If the figure really is correct, compare it with `get_supply(sac)`:
  a wrong supply snapshot needs correcting by the supply poster, since the
  check judges the report against it.

### 13 `TooManyReporters`

- **Raised by:** `post_reserve`.
- **Cause:** The asset already holds reports from
  `MAX_REPORTERS_PER_TIER = 4` reporters at this tier, every one of them still
  counts, and this reporter is not one of them. Before failing, the ledger
  frees the slots of reporters who were revoked or changed role, so this
  error means all four are active.
- **Remedy:** Reporters already holding a slot can keep posting. A new
  reporter needs a maintainer to revoke one of the four with
  `reporter-registry.revoke`. Their slot is reclaimed by the next
  `post_reserve` at that tier.

### 20 `NoCoverage`

- **Raised by:** `snapshot_coverage`.
- **Cause:** `coverage(sac, min_tier)` returned `None`: there is no supply
  snapshot, or no counting report at `min_tier` or above. There is no coverage
  view to freeze.
- **Remedy:** Post supply and a qualifying reserve report first, or call
  `snapshot_coverage` with a lower `min_tier` when a weaker report exists.

### 26 `AssetFrozen`

- **Raised by:** `post_supply`, `post_reserve`.
- **Cause:** An admin froze the asset with `freeze_asset`, halting new reports.
- **Remedy:** Wait for `unfreeze_asset`, or ask the admin to lift the freeze.

### 27 `InvalidCoverageWindow`

- **Raised by:** `set_asset_coverage_window`.
- **Cause:** `max_age_secs` is zero, which would make every figure stale.
- **Remedy:** Pass a positive number of seconds, or clear the override with
  `clear_asset_coverage_window`.

## VaultError

Raised by `covered-vault`, the reference consumer. These are the errors end
users meet most.

### 1 `InvalidAmount`

- **Raised by:** `deposit`, `withdraw`.
- **Cause:** `amount` is zero or negative. On `deposit` it is also raised if
  the new balance would overflow `i128`, which no real asset can reach.
- **Remedy:** Send a positive amount in the asset's smallest unit.

### 2 `NotCovered`

- **Raised by:** `deposit`.
- **Cause:** `coverage-ledger.is_covered(asset, min_bps, max_age, min_tier)`
  answered `false` with the vault's stored config. This error covers all of
  the following, which the vault does not tell apart:
  - No supply snapshot exists, or no report counts at `min_tier` or above.
  - The supply snapshot was posted more than `max_age` seconds ago.
  - The chosen report's `as_of` is more than `max_age` seconds ago.
  - Coverage is below `min_bps`.
- **Remedy:** Users should wait. The asset will be accepted again once fresh
  figures show it is covered, and withdrawals are never blocked. Front ends
  should call `can_deposit()` before offering a deposit, and to explain the
  refusal, read `config()` and then
  `coverage-ledger.coverage(asset, min_tier)`:
  - `None` means a figure is missing.
  - `bps < min_bps` means the asset is under-backed.
  - `now - supply_timestamp > max_age` or `now - report_as_of > max_age`
    means the figures are out of date.

### 3 `InsufficientBalance`

- **Raised by:** `withdraw`.
- **Cause:** `amount` is more than the caller's balance in the vault.
- **Remedy:** Read `balance(of)` and withdraw at most that.

### 4 `Migrated`

- **Raised by:** `deposit`, `withdraw`, `migrate`, `import_migration`.
- **Cause:** The vault has already been migrated to a new address (`migrate`
  or `withdraw`/`deposit` on the old vault), or the destination vault has
  already imported a migration (`import_migration`).
- **Remedy:** For the old vault, use the new vault address recorded in the
  `vault_migrated` event. For a destination vault, deploy a fresh vault; one
  vault imports at most once.

### 6 `BelowMinimumDeposit`

- **Raised by:** `deposit` (and `deposit_locked`).
- **Cause:** `amount` is positive but smaller than the vault's stored
  `min_deposit()`. The default minimum is zero, so this error only appears
  after the ledger admin calls `set_min_deposit` with a positive value.
- **Remedy:** Deposit at least `min_deposit()` in the asset's smallest unit,
  or have the ledger admin lower the minimum with `set_min_deposit`.

### 7 `InvalidMaturity`

- **Raised by:** `deposit_locked`.
- **Cause:** `unlock_at` is not in the future relative to the ledger's close
  time. A lot that is already unlocked would be liquid from the moment it is
  recorded, so use `deposit` instead.
- **Remedy:** Pass an `unlock_at` timestamp strictly greater than the current
  ledger timestamp.

### 5 `InvalidMigration`

- **Raised by:** `migrate`, `import_migration`.
- **Cause:** On `migrate`: the target is not a Wasm contract, is the vault
  itself, or the listed holders' balances do not sum to the vault's token
  balance (a missing, duplicated, or wrong holder). On `import_migration`: the
  source is not a valid other vault, the supplied config does not match the
  destination vault's config, a balance is negative, or a balance would
  overflow `i128`.
- **Remedy:** Deploy the destination vault with the same config. Pass the
  complete list of holders, each once, whose balances sum to the vault's token
  balance.

### 7 `NoPendingAdmin`

- **Raised by:** `accept_admin`, `accept_vault_admin`.
- **Cause:** No admin transfer has been proposed.
- **Remedy:** Call `propose_admin(new_admin)` first.

### 8 `InvalidDelay`

- **Raised by:** `set_withdrawal_delay`, `request_withdraw`.
- **Cause:** Adding the delay to the current timestamp overflows `u64`.
- **Remedy:** Configure a delay that fits in the remaining timestamp range.

### 9 `Unauthorized`

- **Raised by:** `update_thresholds`.
- **Cause:** The caller is not the stored vault admin.
- **Remedy:** Call with the current vault admin and their auth.

### 10 `InvalidSlashConfig`

- **Raised by:** `set_slash_config`, `slash_reporter`.
- **Cause:** `slash_bps` is zero or above 10,000, or slashing is called before
  a config is set.
- **Remedy:** Call `set_slash_config` with 1..=10,000 basis points.

### 11 `DisputeNotConfirmed`

- **Raised by:** `slash_reporter`.
- **Cause:** The report id has no dispute, or its dispute has not reached the
  registry rejection quorum.
- **Remedy:** Wait until `registry.dispute_confirmed(report_id)` is true.

### 12 `InvalidSlashAmount`

- **Raised by:** `slash_reporter`.
- **Cause:** The computed slash amount rounds down to zero or overflows `i128`.
- **Remedy:** Use a reporter with stake large enough for the configured slash
  fraction.

### 13 `AlreadySlashed`

- **Raised by:** `slash_reporter`.
- **Cause:** The same report id was already slashed.
- **Remedy:** Nothing; each report id can be slashed once.

## Errors from the asset contract

`covered-vault` moves tokens with the asset's SAC, so these SAC codes can
surface from `deposit` and `withdraw`. They come from the Soroban host's
built-in token. The ones a vault user can hit:

| N | SAC error | When | What to do |
| ---: | --- | --- | --- |
| 10 | `BalanceError` | `deposit` of more than the wallet holds | Deposit at most the wallet's token balance. |
| 11 | `BalanceDeauthorizedError` | The issuer has not authorized, or has frozen, the account's trustline | Contact the issuer; the trustline must be authorized. |
| 13 | `TrustlineMissingError` | The account has no trustline to the asset (`deposit` from, or `withdraw` to, it) | Add a trustline to the asset first. |

The end-to-end test asserts that an oversized deposit fails with `#10` from
the SAC.

## Errors that are not contract errors

These carry no Plimsoll code. They come from the host and look the same for
every contract:

- **`Error(Auth, InvalidAction)`**: the address whose authority the call uses
  did not sign. That is the admin for registry writes, `transfer_admin` and
  `upgrade`; the poster or reporter for ledger posts; `from` or `to` for vault
  calls.
- **`Error(Budget, ExceededLimit)`**: the transaction ran out of CPU or
  memory. Re-simulate to get current resource figures.
- **A footprint or archived-entry failure**: the transaction was built without
  restoring an archived entry it needs. Re-simulate and submit what
  simulation returns. See [SPEC.md](SPEC.md#archival-behaviour).


## Errors added by #247, #248, #249

- Ledger: `GroupNotFound = 26`, `GroupAlreadyExists = 27`,
  `AlreadyGroupMember = 28`, `NotGroupMember = 29`,
  `CoverageWindowTooShort = 30`.
- Vault: `EmergencyWithdrawalPending = 9`, `NoEmergencyWithdrawal = 10`,
  `EmergencyLocked = 11`.
