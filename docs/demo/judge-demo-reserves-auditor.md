# DEMO reserve attestation, auditor-signed — TESTNET DEMO

**This is a demonstration document for Stellar testnet. DEMO is a throwaway
asset created by `scripts/demo.sh`, and nothing here describes real money.**

| Field | Value |
| --- | --- |
| Asset | DEMO, issued by the account `scripts/demo.sh` creates for its run |
| Signed by | An account registered in the reporter registry as an Auditor (tier 3) |
| Reserves held | 1,260,000.00 USD-equivalent |

After the run mints a further 200,000 DEMO, 1,200,000 are in circulation. These
reserves cover that at 105%, so coverage at tier 2 or stronger is back above
100% and the vault accepts deposits again. The auditor's report outranks the
issuer's own (tier 3 against tier 2) and is the fresher of the two.

The `doc_hash` posted on chain is the SHA-256 of this file's bytes. Recompute
it from the `doc_uri` in the `reserve_posted` event:

```bash
curl -s "<doc_uri>" | sha256sum
```
