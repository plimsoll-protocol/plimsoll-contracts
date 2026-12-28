# Event layouts

Every figure Plimsoll publishes reaches off-chain readers as a contract event.
The indexer rebuilds its tables from these alone, so their shape is part of the
protocol's surface: changing a topic order or a data key breaks every reader.
This file is the normative record of that shape.

Events are declared with `#[contractevent]` in each contract, and the field
order below is the declaration order. Two rules follow from how soroban-sdk 28
encodes them:

- **Topics** are the event name first (the struct name in `snake_case`), then
  each `#[topic]` field in declaration order. Topics are filterable; the data
  map is not.
- **Data** is an `ScMap` of the remaining fields, keyed by symbol. A map's
  entries are sorted by key, so **do not read the data map positionally** —
  key order in the encoded event is alphabetical, not declaration order.

`Address` appears as a strkey (`G…` for an account, `C…` for a contract),
`BytesN<32>` as 64 hex characters, `i128` as a decimal string (amounts are in
the asset's smallest unit, 7 decimals for a Stellar asset), `u64` timestamps as
seconds since the Unix epoch, and `Tier` / `Role` as the `u32` discriminants in
[SPEC.md](SPEC.md).

## coverage-ledger

`CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D` on testnet.

### `asset_listed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `asset_listed` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| data | `code` | `String` |
| data | `issuer` | `Address` (account) |

Raised once per asset by `list_asset`, which is permissionless. The code and
issuer are read from the asset's own Stellar Asset Contract, not supplied by the
caller, so a look-alike token cannot be listed under a real issuer.

Testnet: PUSD was listed in
[`4d000675…`](https://stellar.expert/explorer/testnet/tx/4d000675f11b64e0f699574a901f648724aae4e425646d20c388aeebc8c4a258),
with `code = "PUSD"` and
`issuer = GBIE3ANCRVCBWETUZXWYKRMP27LQVJHX757XXAQUT3LYHVTNFPPPXEY4`.

### `supply_posted`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `supply_posted` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| data | `amount` | `i128` |
| data | `ledger` | `u32` |
| data | `breakdown_hash` | `BytesN<32>` |
| data | `poster` | `Address` (account) |

`ledger` is the ledger the supply was counted at, which is behind the ledger the
event was emitted in. `breakdown_hash` is the SHA-256 of the canonical JSON
breakdown the poster computed; the indexer serves those exact bytes at
`/v1/breakdowns/{hash}` so anyone can recompute the hash and the total.

As `stellar events --output json` prints it, captured from testnet:

```json
{
  "id": "0023476291239972864-0000000000",
  "ledger": 5466000,
  "ledger_closed_at": "2026-10-30T09:47:20Z",
  "type": "contract",
  "contract_id": "CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D",
  "event_name": "SupplyPosted",
  "prefix_topics": ["supply_posted"],
  "params": {
    "sac": "CCHPT4TEJDPZQDSUVW3NP6A35ROGV4WEFZKT45SKWYCFZSUB7R5HIM7S",
    "amount": "9999000000000",
    "ledger": 5465998,
    "breakdown_hash": "2f54ff8cd9d84fa4f6f40a91f449de6fde92caa0b64b24d352e376d39f1384a5",
    "poster": "GDACI55IMI5DDZWMZ2EAXWK57AV75VE4626YYBAHQJYDV7QFPNNFK6HJ"
  }
}
```

The first supply post on testnet was
[`c3ae90c4…`](https://stellar.expert/explorer/testnet/tx/c3ae90c40b1dbf0575e0e9babaefd9ae20dee457fb5b37d2d40105f005f6b81b).

### `reserve_posted`

One `reserve_posted` is emitted for each stored entry of `post_reserves`, in
entry order.

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reserve_posted` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| topic 2 | `tier` | `Tier` (`u32`) |
| data | `amount` | `i128` |
| data | `as_of` | `u64` |
| data | `reporter` | `Address` (account) |
| data | `doc_hash` | `BytesN<32>` |
| data | `doc_uri` | `String` (at most 256 characters) |

The tier is a topic, so a reader can subscribe to auditor-signed reports alone.
The contract decides the tier from who signed: the asset's own issuer account,
a registered auditor, or a registered transcriber. `as_of` is the date the
reserve figure describes, which is what freshness is judged on; the ledger
timestamp when it was posted is stored on chain as `posted_at` but is not in the
event.

Testnet, issuer-signed, 10,200,000 PUSD as of 2026-10-05:
[`2b41a94e…`](https://stellar.expert/explorer/testnet/tx/2b41a94efe4cf881ab097ce9b8e0e14f4cf90f9cc4fe38958b9b9d18e7bb9c0c).
Auditor-signed, 10,150,000 as of 2026-10-04:
[`b434db8d…`](https://stellar.expert/explorer/testnet/tx/b434db8d240502176ef22f066a1d16ad3e9a4e9c35a283d0e2837bede3a811ce).

### `coverage_snapshotted`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `coverage_snapshotted` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| data | `min_tier` | `Tier` (`u32`) |
| data | `coverage` | `Coverage` |
| data | `ledger` | `u32` |
| data | `timestamp` | `u64` |

Raised by `snapshot_coverage`, which freezes the current `coverage(sac,
min_tier)` answer under `Snapshot(sac)`. A later call replaces the stored
snapshot and emits a new event; the event series is the history. The call
fails with `NoCoverage` when there is no supply snapshot or no qualifying
report to freeze.

### `report_proof_attached`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `issuer_delegate_set` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| data | `delegate` | `Address` |

Raised by `set_issuer_delegate` with `Some(delegate)`, which the asset's
issuer must authorise. From then on `delegate` posts at `IssuerSigned` for
`sac`, and a previous delegate's issuer-signed figures stop counting. No
testnet example yet.

### `issuer_delegate_cleared`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `issuer_delegate_cleared` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |

Raised by `set_issuer_delegate` with `None`. The cleared delegate can no longer
post for `sac`, and its issuer-signed figures stop counting. No testnet example
yet.
### `reserve_amended`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reserve_amended` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| topic 2 | `tier` | `Tier` (`u32`) |
| data | `amount` | `i128` |
| data | `previous_amount` | `i128` |
| data | `as_of` | `u64` |
| data | `reporter` | `Address` (account) |
| data | `doc_hash` | `BytesN<32>` |
| data | `doc_uri` | `String` (at most 256 characters) |

Raised by `amend_report` when a reporter corrects their own report within
`REPORT_AMENDMENT_WINDOW_SECS` of posting it. `as_of` and `posted_at` keep the
original values so freshness and the window are unchanged; `previous_amount`
records the figure that was replaced. No testnet example yet.

### `reserve_retracted`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reserve_retracted` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| topic 2 | `tier` | `Tier` (`u32`) |
| data | `reporter` | `Address` (account) |
| data | `proof_hash` | `BytesN<32>` |

Raised by `post_reserve_with_proof` or `set_report_proof` after the Merkle root
of reserve evidence is stored for that reporter's report.

### `report_challenged`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `report_challenged` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| topic 2 | `tier` | `Tier` (`u32`) |
| data | `reporter` | `Address` (account) |
| data | `challenger` | `Address` (account) |
| data | `challenged_at` | `u64` |

Raised by a third party's `challenge_report` against a stale report. The report
stops counting until its reporter posts a newer figure or retracts it.

### `admin_transferred`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `admin_transferred` | `Symbol` |
| topic 1 | `new_admin` | `Address` (account) |

Raised by `transfer_admin`, which requires both the outgoing and incoming
admin to authorise. No testnet example: admin has never been transferred on the
demo deployment.

### `upgrade_proposed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `upgrade_proposed` | `Symbol` |
| topic 1 | `wasm_hash` | `BytesN<32>` |
| data | `executable_at_ledger` | `u32` |

Raised by `propose_upgrade`. `executable_at_ledger` is the first ledger at
which `execute_upgrade` may succeed. A new proposal replaces any pending one
and restarts the clock.

### `upgrade_executed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `upgrade_executed` | `Symbol` |
| topic 1 | `wasm_hash` | `BytesN<32>` |

No data map. Raised when `execute_upgrade` installs the proposed wasm. If the
installation fails the transaction rolls back, so neither the event nor the
cleared proposal survives.

### `upgrade_cancelled`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `upgrade_cancelled` | `Symbol` |
| topic 1 | `wasm_hash` | `BytesN<32>` |

No data map. Raised by `cancel_upgrade`, which clears the pending proposal.

## reporter-registry

`CCZCBR7MGSW5LGIEUQR5TU5Z7JQWBDEESB3RGPTRPMCBUMOISRPY7GOB` on testnet.

### `max_reporters_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `max_reporters_set` | `Symbol` |
| data | `max` | `u32` |

Raised by the admin's `set_max_reporters`, which changes the per-asset reporter
cap enforced by the coverage ledger.

### `reporter_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reporter_set` | `Symbol` |
| topic 1 | `reporter` | `Address` (account) |
| data | `role` | `Role` (`u32`) |
| data | `name` | `String` (at most 64 characters) |

Raised both when a reporter is first registered and when its role or name
changes, so a reader should treat it as an upsert keyed on `reporter`.

Testnet: the indexer's supply poster was registered in
[`f4681dc3…`](https://stellar.expert/explorer/testnet/tx/f4681dc3ea065f770a1e715f1f43ae08171e40ef9cb6228c791d12c45a5b1c34)
(`role = 3`, `name = "Plimsoll indexer"`), the demo auditor in
[`44343a1e…`](https://stellar.expert/explorer/testnet/tx/44343a1e2ed5837159cc84b5a7cfd24b1d60ef12ce589b2b1a9d5ac7946dbc08)
(`role = 1`), and the demo transcriber in
[`6f9bce5a…`](https://stellar.expert/explorer/testnet/tx/6f9bce5af1b52dc53058c3d172591a36cb3b4e1839c726a56aca0a83ae3fd4ee)
(`role = 2`).

### `reporter_revoked`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reporter_revoked` | `Symbol` |
| topic 1 | `reporter` | `Address` (account) |

### `probation_period_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `probation_period_set` | `Symbol` |
| data | `period_secs` | `u64` |

Raised by reporter-registry `set_probation_period` when the admin sets the
probation window for newly registered reporters. Zero disables probation.

### `stake_changed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `stake_changed` | `Symbol` |
| topic 1 | `reporter` | `Address` (account) |
| data | `old_stake` | `i128` |
| data | `new_stake` | `i128` |

Raised by `top_up_stake` and `reduce_stake` whenever a reporter's tracked stake
is updated, and by `revoke` (with `new_stake = 0`) if the revoked reporter held
a positive tracked stake.

### `stake_source_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `stake_source_set` | `Symbol` |
| topic 1 | `source` | `Address` (contract) |
| data | `trusted` | `bool` |

Raised by the registry admin when a contract is enabled or disabled as a source
of overflow-backed stake updates.

No data map. Revocation does not delete the reports a reporter already posted,
but from that transaction on the coverage ledger stops counting them:
`coverage`, `is_covered`, `get_report` and `get_reports` skip an auditor or
transcriber report whose reporter no longer holds the matching role (see
SPEC.md). A key rotation is distinct from revocation: it retains the retired
key's role for previously posted reports while preventing further posts from
that key. The indexer leaves the history in place. No testnet example.

### `receipt_minted`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `receipt_minted` | `Symbol` |
| topic 1 | `reporter` | `Address` (account) |
| data | `amount` | `i128` |
| data | `balance` | `i128` |

Raised after `stake_changed` when a stake change leaves a reporter with more
deposit receipts than before. `amount` is what was minted and `balance` what
the reporter now holds, which equals their tracked stake. For stake recorded
before receipts existed, `amount` can differ from the change in stake.

### `receipt_burned`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `receipt_burned` | `Symbol` |
| topic 1 | `reporter` | `Address` (account) |
| data | `amount` | `i128` |
| data | `balance` | `i128` |

Raised after `stake_changed` by `reduce_stake`, and by `revoke` and
`batch_deregister` with `balance = 0` when the reporter held receipts.

### `admin_transferred`

Same layout as the coverage ledger's, above. The two are distinct events on
distinct contracts, so filter on `contract_id` as well as the topic.

### `admin_proposed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `admin_proposed` | `Symbol` |
| topic 1 | `proposer` | `Address` (account) |
| topic 2 | `candidate` | `Address` (account) |
| data | `created_at_ledger` | `u32` |

Raised by `propose_admin` when an active reporter opens a vote to admit a new
registry admin.

### `admin_vote_cast`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `admin_vote_cast` | `Symbol` |
| topic 1 | `voter` | `Address` (account) |
| topic 2 | `candidate` | `Address` (account) |
| data | `votes` | `u32` |

Raised by `vote_admin` for every accepted vote, including the one that reaches
quorum.

### `admin_admitted`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `admin_admitted` | `Symbol` |
| topic 1 | `candidate` | `Address` (account) |
| data | `votes` | `u32` |

Raised by `vote_admin`, after `admin_vote_cast`, when the candidate reaches
`admin_vote_quorum` and becomes the registry admin.

### `admin_vote_quorum_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `admin_vote_quorum_set` | `Symbol` |
| data | `quorum` | `u32` |

Raised by `set_admin_vote_quorum` after storing the new number of votes needed
to admit a new admin.

### `upgrade_proposed`, `upgrade_executed`, `upgrade_cancelled`

Same layouts as the coverage ledger's upgrade events, above. The two contracts
emit them independently, so filter on `contract_id` as well as the topic.

## covered-vault

`CC3SUECAJSAC4PBV4QLUII7X5Y4WNVL5YGTBAQ4CHCAH6R3QLRYJUZHQ` on testnet (PUSD),
and `CBURLBHWLWOTKJ5NVF574NAYFM7Y25JB366ZDO7WGJXCVC4C72UVKTO5` (QUSD, the
deliberately under-backed demo asset, where deposits are refused).

The vault is an example consumer, not part of the protocol. The indexer does not
ingest its events.

### `deposited`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `deposited` | `Symbol` |
| topic 1 | `from` | `Address` |
| data | `amount` | `i128` |

Raised only after `is_covered` returned true, which is the point of the example:
a deposit of an under-backed asset never reaches this event.

Testnet:
[`f86eecaa…`](https://stellar.expert/explorer/testnet/tx/f86eecaa2eb6252bd4e79708966fc510573b8a9878771641b8f8b514d2804b5b).

### `withdrawn`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `withdrawn` | `Symbol` |
| topic 1 | `to` | `Address` |
| data | `amount` | `i128` |

Withdrawal is not gated on coverage: a depositor can always leave. No testnet
example yet.

### `vault_migrated`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `vault_migrated` | `Symbol` |
| topic 1 | `new_vault` | `Address` (contract) |
| data | `total` | `i128` |
| data | `accounts` | `u32` |

Raised by `migrate` on the old vault after its balances and tokens move to
`new_vault`. The old vault refuses deposits and withdrawals from then on.

### `migration_imported`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `migration_imported` | `Symbol` |
| topic 1 | `from_vault` | `Address` (contract) |
| data | `total` | `i128` |
| data | `accounts` | `u32` |

Raised by `import_migration` on the destination vault after it accepts the
old vault's config and balances. Each vault imports at most once.

### `reserve_approval_changed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reserve_approval_changed` | `Symbol` |
| topic 1 | `asset` | `Address` |
| data | `approved` | `bool` |

Raised by `set_approved_reserve` when the approved set actually changes;
setting the state an asset already has emits nothing. No testnet example yet.

### `reserve_whitelist_toggled`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reserve_whitelist_toggled` | `Symbol` |
| data | `enabled` | `bool` |

Raised when the admin turns denomination-whitelist enforcement on or off.
No testnet example yet.

### `reserve_snapshot_recorded`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reserve_snapshot_recorded` | `Symbol` |
| topic 1 | `asset` | `Address` (contract) |
| data | `total_reserves` | `i128` |
| data | `ledger` | `u32` |

Raised whenever the vault records a reserve snapshot: after every deposit
and withdrawal, and on an admin's `record_reserve_snapshot()`. Only the most
recent 32 ledgers are retained on-chain. No testnet example yet.

### `paused`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `paused` | `Symbol` |
| topic 1 | `by` | `Address` |

No data map. Raised by the admin-only `pause`, which freezes this vault: deposits
and withdrawals are rejected with `VaultError::Paused` until `unpause` is called.
The pause is per-vault and does not touch the coverage ledger or any other vault.
Idempotent: calling `pause` while already paused still emits the event. No
testnet example yet.

### `unpaused`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `unpaused` | `Symbol` |
| topic 1 | `by` | `Address` |

No data map. Raised by the admin-only `unpause`, which lifts a previously
asserted freeze and restores deposits and withdrawals. Idempotent. No testnet
example yet.

## Additional coverage-ledger events (issue #299)

### `aggregation_strategy_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `aggregation_strategy_set` | `Symbol` |
| topic 1 | `sac` | `Address` (contract) |
| data | `strategy` | `u32` (`0` Freshest, `1` Median, `2` Mean, `3` Min) |

Raised by `coverage-ledger.set_aggregation_strategy`, which requires the admin
and a listed asset. It changes how `coverage` combines counting reports for
that asset; `Freshest` is the default and preserves the original behaviour.

## Additional reporter-registry events (issue #296)

### `reporter_endorsed`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `reporter_endorsed` | `Symbol` |
| topic 1 | `applicant` | `Address` (account) |
| topic 2 | `endorser` | `Address` (account) |
| data | `endorsement_count` | `u32` (valid endorsements after this call) |

Raised by `endorse` when a registered reporter vouches for a pending applicant.

### `endorsement_withdrawn`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `endorsement_withdrawn` | `Symbol` |
| topic 1 | `applicant` | `Address` (account) |
| topic 2 | `endorser` | `Address` (account) |
| data | `endorsement_count` | `u32` (valid endorsements after this call) |

Raised by `withdraw_endorsement` when an endorser removes their vouch.

### `endorsement_threshold_set`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `endorsement_threshold_set` | `Symbol` |
| topic 1 | `threshold` | `u32` |

Raised by `set_endorsement_threshold`; `0` disables the confirmation
requirement.

## Additional covered-vault events (issue #284)

### `coverage_floor_updated`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `coverage_floor_updated` | `Symbol` |
| data | `old_floor_bps` | `u32` |
| data | `new_floor_bps` | `u32` |

Raised by `set_coverage_floor`.

### `asset_at_risk`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `asset_at_risk` | `Symbol` |
| topic 1 | `asset` | `Address` (contract) |
| data | `bps` | `u32` (coverage when the asset was marked) |

Raised by `sync_at_risk` on the transition from healthy to at-risk: current
coverage is below the configured floor, or no figure exists.

### `asset_recovered`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `asset_recovered` | `Symbol` |
| topic 1 | `asset` | `Address` (contract) |
| data | `bps` | `u32` (coverage when the asset recovered) |

Raised by `sync_at_risk` on the transition from at-risk back to healthy.

### `stake_locked`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `stake_locked` | `Symbol` |
| topic 1 | `account` | `Address` |
| data | `until` | `u64` |

Emitted when the ledger admin locks an account's stake until `until`.

### `stake_unlocked`

| | Name | Type |
| --- | --- | --- |
| topic 0 | `stake_unlocked` | `Symbol` |
| topic 1 | `account` | `Address` |

No data map. Emitted when the ledger admin lifts a stake lock early.

## Reading these events

Soroban RPC serves roughly the last seven days of events, so an indexer cannot
rebuild history from RPC alone past that window — see
[plimsoll-indexer](https://github.com/plimsoll-protocol/plimsoll-indexer), which
keeps them in Postgres and reads current state back from the contracts to repair
gaps.

```bash
# every event from one contract, one JSON object per event
stellar events --network testnet \
  --id CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D \
  --start-ledger 5466000 --count 10 --output json
```

`--topic` segments are base64 XDR `ScVal`s, not plain text, and `*` matches one
segment. The encodings for the event names above are fixed, so they can be
pasted:

| Event name topic | Base64 `ScVal` |
| --- | --- |
| `asset_listed` | `AAAADwAAAAxhc3NldF9saXN0ZWQ=` |
| `supply_posted` | `AAAADwAAAA1zdXBwbHlfcG9zdGVkAAAA` |
| `reserve_posted` | `AAAADwAAAA5yZXNlcnZlX3Bvc3RlZAAA` |
| `reporter_set` | `AAAADwAAAAxyZXBvcnRlcl9zZXQ=` |
| `reporter_revoked` | `AAAADwAAABByZXBvcnRlcl9yZXZva2Vk` |
| `admin_transferred` | `AAAADwAAABFhZG1pbl90cmFuc2ZlcnJlZAAAAA==` |
| `upgrade_proposed` | `AAAADwAAABB1cGdyYWRlX3Byb3Bvc2Vk` |
| `upgrade_executed` | `AAAADwAAABB1cGdyYWRlX2V4ZWN1dGVk` |
| `upgrade_cancelled` | `AAAADwAAABF1cGdyYWRlX2NhbmNlbGxlZA==` |

```bash
# supply posts for any asset: name, then any sac
stellar events --network testnet \
  --id CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D \
  --start-ledger 5466000 --output json \
  --topic 'AAAADwAAAA1zdXBwbHlfcG9zdGVkAAAA,*'

# auditor-signed reports only: name, any sac, tier 3 (AAAAAwAAAAM= is u32 3)
stellar events --network testnet \
  --id CC2QQ7R4FLPHZP7KA5AO4IASXXICTG6N4GQXCXITTEBNYQEYTYXKMN4D \
  --start-ledger 5466000 --output json \
  --topic 'AAAADwAAAA5yZXNlcnZlX3Bvc3RlZAAA,*,AAAAAwAAAAM='
```
