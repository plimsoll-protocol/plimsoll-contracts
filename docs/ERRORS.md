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

- `covered-vault.deposit` and `execute_withdraw` move tokens through the asset's
  Stellar Asset Contract (SAC). If the transfer fails, the caller sees the
  **SAC's** error code, not a vault code. See
  [Errors from the asset contract](#errors-from-the-asset-contract).
- `coverage-ledger` calls `reporter-registry.role_of` and
  `has_minimum_stake`, and the SAC's `name` and `balance`. On a correctly
  configured deployment these calls succeed; an insufficient balance returns
  the ledger's `InsufficientStake` error.
- `coverage-ledger.is_covered` and `coverage` never fail. Every reason an
  asset might not qualify comes back as `false` or `None`.

- `coverage-ledger` calls `reporter-registry.role_of` and the SAC's `name`,
  but neither can fail on a valid deployment, so a ledger call only ever
  fails with a ledger code.
- `coverage-ledger` calls `reporter-registry.role_of`,
  `reporter-registry.max_reporters` and the SAC's `name`, but none of them can
  fail on a valid deployment, so a ledger call only ever fails with a ledger
  code. (A ledger upgraded ahead of its registry is not a valid deployment:
  see [SPEC.md](SPEC.md#upgrading-a-v01-deployment).)
- `coverage-ledger.is_covered` fails only with `Paused`, and only while an
  admin has paused the ledger. Every other reason an asset might not qualify
  comes back as `false`. `coverage` never fails; it returns `None`.
- `covered-vault.deposit` propagates the ledger's `Paused` error unchanged
  when the ledger is paused, so a pause is distinguishable from
  `NotCovered`.

### Numbers are never reused or renumbered

The indexer, the web app and third-party front ends decode errors by number.
So a variant's number is fixed for good once it ships:

- New errors are **appended** with the next free number.
- A variant that stops being raised keeps its number, which is not given to
  anything else.
- No existing variant is renumbered, whatever the reason.

[AGENTS.md](../AGENTS.md) makes this a rule for every change. The end-to-end
test in [tests/e2e](../tests/e2e/tests/scenario.rs) asserts several codes as
literal numbers, and CI runs [scripts/check_error_codes.py](../scripts/check_error_codes.py),
which compares every `#[contracterror]` enum with the base branch and fails on a
renumbering, a removal or a new variant that is not appended after the last
one. Run it yourself before pushing:

```bash
python3 scripts/check_error_codes.py --base origin/main
```

### Every code has a test

`cargo test` covers behaviour; a second check covers the list itself.
[`scripts/check_error_coverage.py`](../scripts/check_error_coverage.py) (the
**Error-code coverage** step in CI, or `python3
scripts/check_error_coverage.py` locally) reads every `#[contracterror]` enum
under `contracts/` and `examples/` and fails if some variant is named by no
test file in its package. It prints a per-enum covered count and every
uncovered `Type::Variant` with its number, so the failing output is the to-do
list. It also fails on a duplicate error number in one enum, because the
number is what the indexer decodes.

A code that genuinely cannot be reached from a test is listed with its reason
in `INTENTIONALLY_UNTESTED` at the top of that script. The check fails when a
listed entry has gone stale (the variant is gone, or a test now covers it), so
the list cannot be used to paper over a missing test. There are no such
entries today: every code below is covered.

## Quick lookup

| N | reporter-registry | coverage-ledger | covered-vault |
| ---: | --- | --- | --- |
| 1 | [`ReporterNotFound`](#1-reporternotfound) | [`NotAStellarAsset`](#1-notastellarasset) | [`InvalidAmount`](#1-invalidamount) |
| 2 | [`InvalidName`](#2-invalidname) | [`AlreadyListed`](#2-alreadylisted) | [`NotCovered`](#2-notcovered) |
| 3 | [`UpgradeNotProposed`](#3-upgradenotproposed) | [`AssetNotListed`](#3-assetnotlisted) | [`InsufficientBalance`](#3-insufficientbalance) |
| 4 | [`UpgradeDelayNotElapsed`](#4-upgradedelaynotelapsed) | [`NotSupplyPoster`](#4-notsupplyposter) | [`InvalidThreshold`](#4-invalidthreshold) |
| 5 | [`InsufficientStake`](#5-insufficientstake) | [`NotReporter`](#5-notreporter) | [`NoPendingAdmin`](#5-nopendingadmin) |
| 6 | [`InvalidStakeAmount`](#6-invalidstakeamount) | [`InvalidAmount`](#6-invalidamount) | [`InvalidDelay`](#6-invaliddelay) |
| 7 | [`InvalidMetadata`](#7-invalidmetadata) | [`FutureLedger`](#7-futureledger) | [`NoPendingWithdrawal`](#7-nopendingwithdrawal) |
| 8 | [`InvalidMaxReporters`](#8-invalidmaxreporters) | [`StaleLedger`](#8-staleledger) | [`WithdrawalDelayNotElapsed`](#8-withdrawaldelaynotelapsed) |
| 9 | [`EmptyBatch`](#9-emptybatch) | [`FutureTimestamp`](#9-futuretimestamp) | [`ReserveAssetNotApproved`](#9-reserveassetnotapproved) |
| 10 | [`InvalidQuorum`](#10-invalidquorum) | [`StaleReport`](#10-stalereport) | [`InvalidCoverageFloor`](#10-invalidcoveragefloor) |
| 11 | [`DuplicateDispute`](#11-duplicatedispute) | [`InvalidUri`](#11-invaliduri) | [`InvalidLockDuration`](#11-invalidlockduration) |
| 12 | [`DisputeAlreadyRejected`](#12-disputealreadyrejected) | [`ImplausibleAmount`](#12-implausibleamount) | [`StakeLocked`](#12-stakelocked) |
| 13 | [`HoldingPeriodElapsed`](#13-holdingperiodelapsed) | [`TooManyReporters`](#13-toomanyreporters) | [`NotLocked`](#13-notlocked) |
| 14 | [`InvalidConfirmWindow`](#14-invalidconfirmwindow) | [`UpgradeNotProposed`](#14-upgradenotproposed) | [`InvalidFee`](#14-invalidfee) |
| 15 | [`PendingRegistrationNotFound`](#15-pendingregistrationnotfound) | [`UpgradeDelayNotElapsed`](#15-upgradedelaynotelapsed) | [`Paused`](#15-paused) |
| 16 | [`RegistrationExpired`](#16-registrationexpired) | [`NotAWatcher`](#16-notawatcher) |  |
| 17 | [`TooManyTags`](#17-toomanytags) | [`AlreadyDisputed`](#17-alreadydisputed) |  |
| 18 | [`UntrustedLedger`](#18-untrustedledger) | [`DisputeNotFound`](#18-disputenotfound) |  |
| 19 | [`TransferToAlreadyRegisteredReporter`](#19-transfertoalreadyregisteredreporter) | [`SelfAlias`](#19-selfalias) |  |
| 20 | [`SelfTransfer`](#20-selftransfer) | [`Paused`](#20-paused) |  |
| 21 | [`AlreadyEndorsed`](#21-alreadyendorsed) | [`InsufficientStake`](#21-insufficientstake) |  |
| 22 | [`EndorsementNotFound`](#22-endorsementnotfound) | [`LedgerTooOld`](#22-ledgertooold) |  |
| 23 | [`TooManyEndorsements`](#23-toomanyendorsements) | [`NoReportToRetract`](#23-noreporttoretract) |  |
| 24 | [`InsufficientEndorsements`](#24-insufficientendorsements) | [`TooManyReportersPerAsset`](#24-toomanyreportersperasset) |  |
| 25 | [`SelfEndorsement`](#25-selfendorsement) | [`UriTooShort`](#25-uritooshort) |  |
| 26 | [`InvalidInactivityPolicy`](#26-invalidinactivitypolicy) | [`InvalidHash`](#26-invalidhash) |  |
| 27 | [`NotWhitelisted`](#27-notwhitelisted) | [`AliasCycle`](#27-aliascycle) |  |
| 28 | [`ReporterBanned`](#28-reporterbanned) | [`AliasMaxDepthExceeded`](#28-aliasmaxdepthexceeded) |  |
| 29 |  | [`NoPreviousReport`](#29-nopreviousreport) |  |
| 30 |  | [`InvalidFeedKey`](#30-invalidfeedkey) |  |
| 31 |  | [`RateLimited`](#31-ratelimited) |  |
| 32 |  | [`EmptyBatch`](#32-emptybatch) |  |

## RegistryError

Raised by `reporter-registry`. Writes are admin-only or require the reporter's
own auth, so these errors reach maintainers or the caller rather than end
users.

### 1 `ReporterNotFound`

- **Raised by:** `revoke(reporter)`.
- **Cause:** `reporter` has no entry in the registry. Either it was never
  added or it has already been revoked.
- **Remedy:** Check `get_reporter(reporter)` first. If it returns `None`, the
  address already has no role and nothing needs revoking. Make sure you passed
  the reporter's address, not their name.

### 2 `InvalidName`

- **Raised by:** `set_reporter(reporter, role, name)`,
  `batch_register(reporters)`,
  `register_reporter(reporter, role, name, confirm_window_ledgers)`.
- **Cause:** `name` is empty or longer than 64 bytes. The limit is in UTF-8
  bytes, not characters, so a 30-character name in a non-Latin script can
  exceed it.
- **Remedy:** Use a short, non-empty display name of 1 to 64 bytes. In a batch
  one bad name fails the whole call and nothing is written; the entry that
  caused it is the one to fix.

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

### 21 `AlreadyEndorsed`

- **Raised by:** `reporter-registry.endorse`.
- **Cause:** The endorser has already endorsed this pending applicant.
- **Remedy:** Read `endorsements_of(applicant)`; no second endorsement is
  needed. Withdraw the existing one with `withdraw_endorsement` first if you
  want to change your vote.

### 22 `EndorsementNotFound`

- **Raised by:** `reporter-registry.withdraw_endorsement`.
- **Cause:** The caller has no stored endorsement for that applicant.
- **Remedy:** Check `endorsements_of(applicant)` first; only withdraw an
  endorsement you gave.

### 23 `TooManyEndorsements`

- **Raised by:** `reporter-registry.endorse`.
- **Cause:** The applicant already has the maximum of 16 valid endorsements.
- **Remedy:** No more endorsements are needed. Ask an existing endorser to
  withdraw one before adding another.

### 24 `InsufficientEndorsements`

- **Raised by:** `reporter-registry.confirm_registration`.
- **Cause:** The endorsement threshold is greater than zero and the applicant
  has fewer valid endorsements than the threshold.
- **Remedy:** Wait for enough registered reporters to call `endorse`, then
  confirm again before the registration window expires.

### 25 `SelfEndorsement`

- **Raised by:** `reporter-registry.endorse`.
- **Cause:** The endorser and applicant are the same address.
- **Remedy:** Have a different registered reporter endorse the applicant.

### 26 `InvalidInactivityPolicy`

- **Raised by:** `set_inactivity_policy(threshold_secs, warning_secs)`.
- **Cause:** `warning_secs` is greater than `threshold_secs`, so the warning
  window would start before the reporter could ever be active. A threshold of
  `0` disables inactivity tracking and requires `warning_secs = 0`.
- **Remedy:** Pass `warning_secs <= threshold_secs`. Use `0, 0` to disable the
  policy, or a warning lead time shorter than or equal to the suspension
  threshold.

### 27 `NotWhitelisted`

- **Raised by:** `set_reporter(reporter, role, name)` while whitelist mode is
  on, and `unwhitelist_reporter(reporter)`.
- **Cause:** On `set_reporter`, the address is not already registered and is
  not on the whitelist. On `unwhitelist_reporter`, the address has no
  whitelist entry.
- **Remedy:** On registration, ask a maintainer to call
  `whitelist_reporter(reporter)` first. On removal, check
  `is_whitelisted(reporter)` before calling.

### 6 `InvalidStakeAmount`

- **Raised by:** `delegate_stake`, `withdraw_delegated_stake`.
- **Cause:** `amount` is zero or negative, or adding it to the reporter's
  total stake would overflow `i128`.
- **Remedy:** Use a positive amount that fits in the reporter's remaining
  stake headroom.

### 5 `InsufficientStake`

- **Raised by:** `withdraw_delegated_stake`.
- **Cause:** `amount` is more than this delegator locked for this reporter.
- **Remedy:** Read `delegated_stake_of(reporter, delegator)` and withdraw at
  most that amount.
### 28 `ReporterBanned`

- **Raised by:** `set_reporter(reporter, role, name)`.
- **Cause:** `reporter` is on the ban list. A ban is permanent:
  `ban_reporter` records it and there is no call that removes it.
- **Remedy:** Nobody can register that address again. Use a different
  address, and check `is_banned(reporter)` before asking an admin to register
  one.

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

- **Raised by:** `post_supply`, `post_reserve`.
- **Cause:** No asset record exists for `sac`.
- **Remedy:** Call `list_asset(sac)` (anyone can), then post again. Check that
  `sac` is the asset's SAC address and not the issuer's account address.

### 4 `NotSupplyPoster`

- **Raised by:** `post_supply`.
- **Cause:** `poster` does not hold the `SupplyPoster` role in the registry.
  It was never added, was revoked, or holds a different role. An auditor
  cannot post supply.
- **Remedy:** Sign with the registered supply-poster account. A maintainer can
  grant the role with `reporter-registry.set_reporter(poster, SupplyPoster, name)`;
  the poster must also keep the configured minimum XLM balance.

### 21 `InsufficientStake`

- **Raised by:** `post_supply`.
- **Cause:** The poster is registered as a supply poster but its current XLM
  balance is below the minimum configured in reporter-registry.
- **Remedy:** Restore the required XLM balance and retry. The check is live on
  every submission; registering once does not lock or custody the balance.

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

- **Raised by:** `post_supply`, `is_covered_at`.
- **Cause:** A supplied sequence (`ledger` or `as_of_ledger`) is greater than
  the ledger the transaction executes in.
- **Remedy:** For `post_supply`, use the sequence number the supply was
  computed at. For `is_covered_at`, query a ledger no later than the one the
  transaction executes in.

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

- **Raised by:** `post_reserve`, `set_min_doc_uri_len`.
- **Cause:** `doc_uri` is empty or longer than 256 bytes.
- **Remedy:** Point at the source document with a URI of 1 to 256 bytes. Use a
  stable, shorter link, or content-addressed storage such as `ipfs://...`. The
  `doc_hash` is what proves the content, so the URI only has to find it.
  A non-empty URI below the configured minimum gets `UriTooShort` instead; see
  below.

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

### 14 `UpgradeNotProposed`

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

### 26 `InvalidHash`

- **Raised by:** `post_supply`, `post_reserve`.
- **Cause:** `breakdown_hash` or `doc_hash` is all zeros (`[0u8; 32]`), which
  indicates an uncomputed hash and produces an unverifiable record.
- **Remedy:** Compute the SHA-256 digest of the off-chain breakdown or
  attestation document and pass the non-zero 32-byte hash.
### 29 `NoPreviousReport`

- **Raised by:** `post_reserve_delta`.
- **Cause:** The reporter has no stored figure for the asset at the tier
  they speak at now, so there is nothing to apply a delta to. This includes
  a reporter whose role changed since their last report.
- **Remedy:** Post a full figure with `post_reserve` first, then use deltas.

### 27 `AliasCycle`

- **Raised by:** `canonical_asset`.
- **Cause:** The asset's alias chain revisits an asset it has already passed
  through, so it never reaches a canonical asset. `alias_asset` only rejects
  `old == new`, so an admin can build a longer loop across several calls.
- **Remedy:** Re-point one of the aliases in the loop with `alias_asset` so
  the chain terminates. Until then the coverage views report no coverage for
  every asset on the loop.

### 28 `AliasMaxDepthExceeded`

- **Raised by:** `canonical_asset`.
- **Cause:** The alias chain is longer than `ALIAS_MAX_DEPTH` (15) hops, the
  ceiling that bounds how many storage reads one coverage query may make.
- **Remedy:** Collapse the chain by pointing the early aliases straight at the
  canonical asset.

### 30 `InvalidFeedKey`

- **Raised by:** `set_supply_feed(sac, feed_key)`.
- **Cause:** `feed_key` is empty, longer than 256 bytes, or contains a byte
  outside visible non-space ASCII (for example a space or a newline).
- **Remedy:** Pass the external Horizon supply feed key as 1 to 256 bytes of
  printable ASCII with no whitespace, or call `clear_supply_feed(sac)` to
  remove an anchor. The key is only a reference; the ledger never fetches it.

### 31 `RateLimited`

- **Raised by:** `post_reserve`, `can_post_reserve`, `can_post_report`.
- **Cause:** The ledger has a positive `report_rate_limit()` and this reporter
  already posted a reserve report for this asset less than that many seconds
  ago. The limit is per `(reporter, asset)` pair; another reporter or another
  asset is not blocked.
- **Remedy:** Wait until `last_post_timestamp + report_rate_limit()` seconds
  have passed for this reporter and asset, then post again. A post exactly at
  the boundary is accepted. The admin can lower or disable the limit with
  `set_report_rate_limit` (`0` disables it).
### 32 `EmptyBatch`

- **Raised by:** `post_reserves`.
- **Cause:** `entries` is empty.
- **Remedy:** Pass at least one `ReserveEntry`.

### 33 `CoverageAboveCeiling`

- **Raised by:** `post_reserve(reporter, sac, amount, as_of, doc_hash, doc_uri)`.
- **Cause:** the posted reserves would give the asset more coverage than the
  ledger admin's `max_coverage_bps` ceiling allows (for example 201% against a
  200% ceiling). The figure is refused so a typo or an inflated claim cannot
  be published as a misleading super-overcollateralisation number. A supply
  snapshot must exist for this check; without one there is no ratio to judge.
- **Remedy:** Recheck the amount and its smallest-unit scaling, or ask the
  ledger admin to raise `max_coverage_bps`. The current ceiling is readable
  with `max_coverage_bps()`; the default is `MAX_PLAUSIBLE_BPS` (10,000%).

## VaultError

Raised by `covered-vault`, the reference consumer. These are the errors end
users meet most.

### 1 `InvalidAmount`

- **Raised by:** `deposit`, `request_withdraw`.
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
  figures show it is covered, and withdrawals are never blocked. A paused
  ledger raises `Paused` from `deposit` instead of `NotCovered`, so check
  `coverage-ledger.is_paused()` to tell the two apart. Front ends should call
  `can_deposit()` before offering a deposit, and to explain the
  refusal, read `config()` and then
  `coverage-ledger.coverage(asset, min_tier)`:
  - `None` means a figure is missing.
  - `bps < min_bps` means the asset is under-backed.
  - `now - supply_timestamp > max_age` or `now - report_as_of > max_age`
    means the figures are out of date.

### 3 `InsufficientBalance`

- **Raised by:** `request_withdraw`, `execute_withdraw`.
- **Cause:** `amount` is more than the caller's balance in the vault.
- **Remedy:** Read `balance(of)` and withdraw at most that.

### 4 `InvalidThreshold`

- **Raised by:** the vault constructor.
- **Cause:** `large_withdrawal_threshold` is negative.
- **Remedy:** Configure a non-negative amount in the asset's smallest unit.
### 5 `NoPendingAdmin`

- **Raised by:** `accept_admin`.
- **Cause:** No admin transfer has been proposed with `propose_admin`.
- **Remedy:** Have the current vault admin call `propose_admin(new_admin)` first.
### 6 `InvalidDelay`

- **Raised by:** `set_withdrawal_delay`, `request_withdraw`.
- **Cause:** Adding the configured delay to the current ledger timestamp
  overflows `u64`.
- **Remedy:** Configure a delay that fits in the remaining timestamp range.

### 7 `NoPendingWithdrawal`

- **Raised by:** `execute_withdraw`.
- **Cause:** The caller has no queued withdrawal.
- **Remedy:** Call `request_withdraw` and execute it after its available time.

### 8 `WithdrawalDelayNotElapsed`

- **Raised by:** `execute_withdraw`.
- **Cause:** The queued withdrawal's `available_at` is later than the current
  ledger timestamp.
- **Remedy:** Retry at or after `available_at`.

### 9 `ReserveAssetNotApproved`

- **Raised by:** `deposit`.
- **Cause:** The reserve denomination whitelist is enabled and the vault's
  configured asset is not in the approved set.
- **Remedy:** The vault admin approves the asset with
  `set_approved_reserve(asset, true)`, or disables the whitelist. Withdrawals are
  never blocked by this error.

### 10 `InvalidCoverageFloor`

- **Raised by:** `covered-vault.set_coverage_floor`.
- **Cause:** The requested floor is `0` bps. A zero floor would mark nothing
  at-risk, so the vault requires a positive floor.
- **Remedy:** Pass a positive bps value, for example `10_000` for 100%.

### 11 `InvalidLockDuration`

- **Raised by:** `lock_stake`.
- **Cause:** `duration_secs` is zero.
- **Remedy:** Pass a positive duration in seconds.

### 12 `StakeLocked`

- **Raised by:** `withdraw`, `execute_withdraw`.
- **Cause:** The account has a stake lock whose `until` timestamp is later than
  the ledger timestamp.
- **Remedy:** Wait until `stake_lock_until(to)`, or ask the ledger admin to
  call `unlock_stake(to)` when the dispute is resolved.

### 13 `NotLocked`

- **Raised by:** `unlock_stake`.
- **Cause:** The account has no stake lock entry.
- **Remedy:** Check `stake_lock_until(account)` first; nothing needs clearing
  when it returns `None`.
### 14 `InvalidFee`

- **Raised by:** `set_fee(fee_bps, recipient)`.
- **Cause:** `fee_bps` is greater than `MAX_FEE_BPS = 1_000` (10%). The vault
  refuses a fee large enough to change what a deposit is really for.
- **Remedy:** Pass a fee between `0` and `1_000` basis points. `0` turns the
  fee off.

### 15 `Paused`

- **Raised by:** `deposit`, `withdraw`, `request_withdraw`, `execute_withdraw`.
- **Cause:** The vault admin has asserted a per-vault pause with `pause`, and
  freezing this vault rejects every fund-moving call until `unpause` is called.
  The pause does not touch the coverage ledger or any other vault.
- **Remedy:** Wait for the admin to call `unpause`, or check
  `coverage-ledger.is_paused()` / `vault.is_paused()` to tell a paused vault
  from an under-backed one (`NotCovered`).

### 16 `EmergencyWithdrawalPending`

- **Raised by:** `propose_emergency_withdrawal`.
- **Cause:** an emergency withdrawal is already scheduled. Only one may be
  pending, so the withdrawal depositors were told about is the one that runs.
- **Remedy:** `cancel_emergency_withdrawal` first, or wait for the pending one
  to execute. `pending_emergency_withdrawal()` shows what is scheduled.

### 17 `NoEmergencyWithdrawal`

- **Raised by:** `execute_emergency_withdrawal`, `cancel_emergency_withdrawal`.
- **Cause:** nothing is scheduled -- it was never proposed, or it has already
  executed or been cancelled.
- **Remedy:** Check `pending_emergency_withdrawal()`, and propose one if the
  withdrawal is still wanted.

### 18 `EmergencyLocked`

- **Raised by:** `execute_emergency_withdrawal`.
- **Cause:** the scheduled withdrawal has not served its 48-hour time-lock.
  The delay is a constant, not a setting, so it cannot be shortened.
- **Remedy:** Wait until `pending_emergency_withdrawal().unlock_at`.

## Errors from the asset contract

`covered-vault` moves tokens with the asset's SAC, so these SAC codes can
surface from `deposit` and `execute_withdraw`. They come from the Soroban host's
built-in token. The ones a vault user can hit:

| N | SAC error | When | What to do |
| ---: | --- | --- | --- |
| 10 | `BalanceError` | `deposit` of more than the wallet holds | Deposit at most the wallet's token balance. |
| 11 | `BalanceDeauthorizedError` | The issuer has not authorized, or has frozen, the account's trustline | Contact the issuer; the trustline must be authorized. |
| 13 | `TrustlineMissingError` | The account has no trustline to the asset (`deposit` from, or `execute_withdraw` to, it) | Add a trustline to the asset first. |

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
