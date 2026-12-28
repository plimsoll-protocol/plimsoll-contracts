# DEMO reserve statement, issuer-signed — TESTNET DEMO

**This is a demonstration document for Stellar testnet. DEMO is a throwaway
asset created by `scripts/demo.sh`, and nothing here describes real money.**

| Field | Value |
| --- | --- |
| Asset | DEMO, issued by the account `scripts/demo.sh` creates for its run |
| Signed by | The issuer account itself (tier 2, Issuer-signed) |
| Reserves held | 1,020,000.00 USD-equivalent |

Each run of `scripts/demo.sh` issues 1,000,000 DEMO, so this statement covers
it at 102% and a vault asking for `is_covered(DEMO, 10000, 86400, 2)` accepts
deposits. When the run then mints another 200,000 DEMO, the same reserves
cover only 85% and the vault refuses them.

The `doc_hash` posted on chain is the SHA-256 of this file's bytes. Recompute
it from the `doc_uri` in the `reserve_posted` event:

```bash
curl -s "<doc_uri>" | sha256sum
```
