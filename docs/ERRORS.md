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
| 5 | [`CooldownActive`](#5-cooldownactive) | [`NotReporter`](#5-notreporter) | [`InvalidMigration`](#5-invalidmigration) |
| 6 | | [`InvalidAmount`](#6-invalidamount) | |
| 7 | | [`FutureLedger`](#7-futureledger) | |
| 8 | | [`StaleLedger`](#8-staleledger) | |
| 9 | | [`FutureTimestamp`](#9-futuretimestamp) | |
| 10 | | [`StaleReport`](#10-stalereport) | |
| 11 | | [`InvalidUri`](#11-invaliduri) | |
| 12 | | [`ImplausibleAmount`](#12-implausibleamount) | |
| 13 | | [`TooManyReporters`](#13-toomanyreporters) | |
| 14 | | `UpgradeNotProposed` | |
| 15 | | `UpgradeDelayNotElapsed` | |
| 16 | | [`NoCoverage`](#16-nocoverage) | |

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

### 5 `InsufficientStake`

- **Raised by:** `register_reporter(reporter, name)`.
- **Cause:** The reporter's current balance of the configured native XLM SAC
  is below `min_stake_stroops`.
- **Remedy:** Fund the reporter with the required XLM balance, then retry.

### 6 `InvalidStakeAmount`

- **Raised by:** `set_stake_requirement(stake_asset, min_stake_stroops)`.
- **Cause:** The configured minimum is negative.
- **Remedy:** Set a non-negative number of stroops.

### 7 `ReporterAlreadyRegistered`

- **Raised by:** `register_reporter(reporter, name)`.
- **Cause:** The address already has a role. Self-registration only creates a
  new supply-poster entry and cannot replace an admin-managed role.
- **Remedy:** Continue using the existing role, or ask the registry admin to
  change it with `set_reporter`.

### 5 `InsufficientStake`

- **Raised by:** `register_reporter(reporter, name)`.
- **Cause:** The reporter's current balance of the configured native XLM SAC
  is below `min_stake_stroops`.
- **Remedy:** Fund the reporter with the required XLM balance, then retry.

### 6 `InvalidStakeAmount`

- **Raised by:** `set_stake_requirement(stake_asset, min_stake_stroops)`.
- **Cause:** The configured minimum is negative.
- **Remedy:** Set a non-negative number of stroops.

### 7 `ReporterAlreadyRegistered`

- **Raised by:** `register_reporter(reporter, name)`.
- **Cause:** The address already has a role. Self-registration only creates a
  new supply-poster entry and cannot replace an admin-managed role.
- **Remedy:** Continue using the existing role, or ask the registry admin to
  change it with `set_reporter`.

### 7 `InvalidMetadata`

- **Raised by:** `update_reporter_metadata(reporter, name, website_uri,
  contact_hash)`.
- **Cause:** `Some(website_uri)` is empty or longer than 256 bytes, or
  `Some(contact_hash)` is empty or longer than 64 bytes. A `None` field is not
  an error; it clears that field.
- **Remedy:** Shorten the URL or omit those fields. The `name` field is a
  `Symbol` and is already limited to 32 bytes by the host.

### 14 `InvalidConfirmWindow`

- **Raised by:** `register_reporter(reporter, role, name, confirm_window_ledgers)`.
- **Cause:** `confirm_window_ledgers` is `0`.
- **Remedy:** Pass a positive confirmation window in ledgers.

### 15 `PendingRegistrationNotFound`

- **Raised by:** `confirm_registration(reporter)`.
- **Cause:** No pending registration exists for `reporter`.
- **Remedy:** Have the admin call `register_reporter` first.

### 16 `RegistrationExpired`

- **Raised by:** `confirm_registration(reporter)`.
- **Cause:** The current ledger sequence is past `expires_at_ledger`.
- **Remedy:** Clean up with `cleanup_expired_registration` and have the admin
  re-register the reporter.
### 6 `InvalidStakeAmount`

- **Raised by:** `top_up_stake(reporter, amount)`, `reduce_stake(reporter, amount)`,
  `set_stake_requirement(stake_asset, min_stake_stroops)`.
- **Cause:** `amount` is zero or negative, or adding `amount` to the existing
  stake, or to the total receipt supply, would overflow `i128`; or the configured minimum is negative.
- **Remedy:** Pass a strictly positive `amount` within `i128` bounds.

### 5 `InsufficientStake`

- **Raised by:** `reduce_stake(reporter, amount)`,
  `register_reporter(reporter, role, name, confirm_window_ledgers)`.
- **Cause:** `amount` exceeds the reporter's currently tracked stake
  (`stake_of`); or the proposed reporter's balance of the configured native
  XLM SAC is below `min_stake_stroops`.
- **Remedy:** Query `stake_of(reporter)` and reduce by at most that amount; or
  fund the reporter with the required XLM balance, then retry.

### 8 `InvalidMaxReporters`

- **Raised by:** `set_max_reporters(max)`.
- **Cause:** `max` is zero, which would stop every asset taking a new
  reporter.
- **Remedy:** Set at least 1. The default is 20, above what the per-tier caps
  allow, so a value only changes anything when the admin lowers it.

### 9 `EmptyBatch`

- **Raised by:** `batch_register(reporters)`.
- **Cause:** the list is empty, so the call would do nothing. It is refused
  rather than succeeding silently, because an empty list is usually a bug in
  the caller that built it.
- **Remedy:** Pass at least one entry. A single reporter can also go through
  `set_reporter`.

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
| `post_supply` | auth, `NotSupplyPoster`, `AssetNotListed`, `InsufficientStake`, `InvalidAmount`, `FutureLedger`, `StaleLedger` |
| `post_supply` | auth, `Paused`, `NotSupplyPoster`, `AssetNotListed`, `InvalidAmount`, `InvalidHash`, `FutureLedger`, `LedgerTooOld`, `StaleLedger` |
| `post_reserve` | auth, `Paused`, `AssetNotListed`, `NotReporter`, `InvalidAmount`, `InvalidHash`, `InvalidUri`, `UriTooShort`, `FutureTimestamp`, `ImplausibleAmount`, `StaleReport`, `RateLimited`, `TooManyReporters`, `TooManyReportersPerAsset` |
| `set_supply_feed` | auth, `AssetNotListed`, `InvalidFeedKey` |
| `clear_supply_feed` | auth, `AssetNotListed` |
| `is_covered_at` | `FutureLedger`, `Paused` |
| `get_coverage_snapshot` | `FutureLedger` |
| `post_reserve` | auth, `Paused`, `AssetNotListed`, `NotReporter`, `ReporterOnProbation`, `InvalidAmount`, `InvalidUri`, `UriTooShort`, `FutureTimestamp`, `ImplausibleAmount`, `StaleReport`, `TooManyReporters`, `TooManyReportersPerAsset` |
| `batch_post_report` | auth, `Paused`, `EmptyBatch`, then the per-entry `post_reserve` checks; any failure reverts the whole batch |
| `amend_report` | auth, `Paused`, `AssetNotListed`, `NotReporter`, `ReporterOnProbation`, `InvalidAmount`, `InvalidUri`, `UriTooShort`, `ImplausibleAmount`, `NoReportToAmend`, `AmendmentWindowExpired` |
| `set_min_doc_uri_len` | auth, `InvalidUri` (above `MAX_URI_LEN`) |
| `retract_reserve` | auth, `AssetNotListed`, `NotReporter`, `NoReportToRetract` |
| `enable_native_supply` | auth, `AssetNotListed` |
| `post_reserves` | auth, `EmptyBatch`, then the `post_reserve` order for each entry in order |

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

### 16 `NoCoverage`

- **Raised by:** `execute_upgrade`, `cancel_upgrade`.
- **Cause:** Nothing is awaiting execution. The proposal was never made, was
  already executed, or was cancelled. A new proposal also replaces the old
  one, so only the latest hash is ever pending.
- **Remedy:** Read `pending_upgrade()`. If it is `None`, call
  `propose_upgrade(wasm_hash)` and wait `UPGRADE_DELAY_LEDGERS` before
  executing.

### 15 `UpgradeDelayNotElapsed`

- **Raised by:** `execute_upgrade`.
- **Cause:** The pending proposal's `executable_at_ledger` has not been
  reached yet. The delay is `UPGRADE_DELAY_LEDGERS` ledgers from the proposal.
- **Remedy:** Wait until the current ledger sequence is at least
  `pending_upgrade().executable_at_ledger`, then execute. Watching
  `upgrade_proposed` is the intended signal to raise an alarm before that
  ledger closes.

### 20 `Paused`

- **Raised by:** `post_supply`, `post_reserve`, `is_covered`.
- **Cause:** An admin called `pause()` and has not called `unpause()` yet.
  Pausing stops new figures from being recorded and stops `is_covered` from
  answering, so a consumer never reads a pause as an under-backed asset.
- **Remedy:** Nothing is wrong with the caller's request. Wait for the admin
  to `unpause()`, or read `is_paused()` and `coverage_status(...)` first and
  show the paused state in the UI. `coverage`, `get_supply`, `get_reports`
  and `coverage_status` keep working while paused.

### 22 `LedgerTooOld`

- **Raised by:** `post_supply(poster, sac, amount, ledger, breakdown_hash)`.
- **Cause:** `ledger` is more than 720 ledgers behind the current ledger
  (approximately one hour at Stellar's usual five-second ledger cadence).
  `post_supply` stores the submission time, so without this sequence bound an
  old figure could be presented as a fresh snapshot.
- **Remedy:** Recompute supply from a recent ledger and post its sequence.
  Exactly 720 ledgers of lag is accepted.

### 23 `NoReportToRetract`

- **Raised by:** `retract_reserve(reporter, sac)`.
- **Cause:** The authorised reporter has no stored report for the tier their
  identity currently resolves to. This includes signing with a different
  reporter address, even when another reporter has a report at that tier.
- **Remedy:** Sign with the address that posted the report, and confirm the
  report still exists at the reporter's current tier.

### 24 `TooManyReportersPerAsset`

- **Raised by:** `post_reserve`.
- **Cause:** the asset already holds reports from
  `reporter-registry.max_reporters()` distinct reporters, and this reporter
  has no report for it at any tier. The default is 20. Before failing, the
  ledger drops the entries of reporters who no longer count (revoked, or
  moved to another role) at every tier, so this error means the cap is full
  of reporters that still count. The asset's issuer occupies a slot like
  anyone else, and a v0.1 report counts until its tier is migrated.
- **Remedy:** A reporter already speaking for the asset can keep posting new
  figures. A new reporter needs a maintainer to revoke one of the reporters
  holding a slot, or to raise the cap with
  `reporter-registry.set_max_reporters(n)`. With the default cap this error is
  unreachable, because the per-tier caps allow at most twelve entries per
  asset and `TooManyReporters` is checked first.
### 26 `NoReportToAmend`

- **Raised by:** `amend_report`.
- **Cause:** The caller has no stored report for this asset at the tier their
  current identity resolves to.
- **Remedy:** Post a report with `post_reserve` first; `amend_report` only
  corrects an existing report and never creates one.

### 27 `AmendmentWindowExpired`

- **Raised by:** `amend_report`.
- **Cause:** More than `REPORT_AMENDMENT_WINDOW_SECS` (3,600 seconds) have
  passed since the report's `posted_at`. The window is anchored to the
  original posting time and does not restart on a correction.
- **Remedy:** Post a fresh report with a later `as_of`; the expired report
  remains in force until then.

### 28 `EmptyBatch`

- **Raised by:** `batch_post_report`.
- **Cause:** The list of reports is empty, so the call would do nothing.
- **Remedy:** Pass at least one `ReportPost`. A single report can use
  `post_reserve`.

### 29 `ReporterOnProbation`

- **Raised by:** `post_reserve`, `batch_post_report`, `amend_report`,
  `can_post_report`.
- **Cause:** The registry has a non-zero probation period configured and the
  reporter's `added_at` is less than that many seconds ago. New auditors and
  transcribers may not publish reserve figures until probation ends; the
  issuer account and its delegate are exempt, and supply posters can keep
  posting supply snapshots.
- **Remedy:** Wait until `current timestamp >= added_at + probation_period()`,
  then post again. Read `is_on_probation(reporter)` on the registry to check.

### 20 `UriTooShort`

- **Raised by:** `post_reserve`.
- **Cause:** `doc_uri` is non-empty but shorter than the configured minimum,
  `min_doc_uri_len()`, which is 10 bytes until an admin changes it. It exists
  to refuse placeholders such as `TODO` that would otherwise look like a
  source document.
- **Remedy:** Post the real location of the document. If the scheme genuinely
  needs fewer bytes, ask the maintainer to lower the floor with
  `set_min_doc_uri_len` (`0` disables it, and an empty URI is then still
  `InvalidUri`). `doc_hash` is what proves the content, so a stable, short
  link is fine.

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

- **Raised by:** `deposit`, `withdraw`, `request_withdraw`.
- **Cause:** `amount` is zero or negative, or a deposit would overflow `i128`.
- **Remedy:** Send a positive amount in the asset's smallest unit.

### 2 `NotCovered`

- **Raised by:** `deposit`.
- **Cause:** The ledger's `is_covered` returned `false` for the vault's stored
  config (missing, stale, or below `min_bps`).
- **Remedy:** Wait for fresh covered figures; call `can_deposit()` before
  depositing. Withdrawals are never coverage-gated.

### 3 `InsufficientBalance`

- **Raised by:** `request_withdraw`, `withdraw`, `execute_withdraw`.
- **Cause:** `amount` is more than the caller's vault balance.
- **Remedy:** Read `balance(of)` and withdraw at most that.

### 4 `Migrated`

- **Raised by:** the vault constructor.
- **Cause:** `large_withdrawal_threshold` is negative.
- **Remedy:** Configure a non-negative amount in the asset's smallest unit.

### 7 `NoPendingWithdrawal`

- **Raised by:** `execute_withdraw`.
- **Cause:** The caller has no queued withdrawal.
- **Remedy:** Call `request_withdraw` and execute after its available time.

### 8 `WithdrawalDelayNotElapsed`

- **Raised by:** `execute_withdraw`.
- **Cause:** The queued withdrawal's `available_at` is later than the current
  timestamp.
- **Remedy:** Retry at or after `available_at`.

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
