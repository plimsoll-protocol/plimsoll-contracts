# DEMO reserve statement, issuer-signed, updated — TESTNET DEMO

**This is a demonstration document for Stellar testnet. DEMO is a throwaway
asset created by `scripts/demo.sh`, and nothing here describes real money.**

| Field | Value |
| --- | --- |
| Asset | DEMO, issued by the account `scripts/demo.sh` creates for its run |
| Signed by | The issuer account itself (tier 2, Issuer-signed) |
| Reserves held | 1,260,000.00 USD-equivalent |

This replaces the issuer's earlier statement of 1,020,000. The auditor had
already attested 1,260,000, and while the two figures differed an asset held to
the lowest signed figure (`AggregationStrategy::Min`) counted as 85% covered.
With both signers at 1,260,000 against 1,200,000 in circulation it is covered
at 105% under any strategy.

The `doc_hash` posted on chain is the SHA-256 of this file's bytes. Recompute
it from the `doc_uri` in the `reserve_posted` event:

```bash
curl -s "<doc_uri>" | sha256sum
```
