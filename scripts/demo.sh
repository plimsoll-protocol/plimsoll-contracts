#!/usr/bin/env bash
# End-to-end demo on Stellar testnet, from this checkout, in one command.
#
#   ./scripts/demo.sh
#
# Builds the three contracts from source, deploys a fresh copy of Plimsoll
# with throwaway Friendbot-funded identities, issues a brand-new asset, and
# then shows a vault gated on `is_covered` reacting to its backing:
#
#   1. supply 1,000,000 / issuer-signed reserves 1,020,000 -> 102%  deposit ACCEPTED
#   2. issuer mints 200,000 more, supply is reposted     ->  85%  deposit REFUSED
#      (withdrawals are never coverage-gated, so a holder can still leave)
#   3. an independent auditor signs reserves 1,260,000    -> 105%  deposit ACCEPTED
#   4. the asset is switched to the lowest signed figure  ->  85%  deposit REFUSED
#      (issuer and auditor disagree, and a keeper marks the asset at risk)
#   5. the issuer signs 1,260,000 too, so they agree      -> 105%  deposit ACCEPTED
#
# Steps 4 and 5 use entry points added during the hackathon
# (set_aggregation_strategy and sync_at_risk).
#
# Every transaction hash is printed with a Stellar Expert link and written to
# demo-receipt.json, so each step can be checked on chain. Nothing here needs a
# key you do not already have: the script generates its own identities, named
# pdemo-<run>-*, and leaves them in your Stellar CLI keystore.
#
# Requirements: bash, curl, sha256sum (or shasum), Stellar CLI 28+, and the
# Rust toolchain from rust-toolchain.toml (for `stellar contract build`).
# Takes about three minutes after the first build.
set -euo pipefail

cd "$(dirname "$0")/.."

NETWORK=testnet
HORIZON=${HORIZON:-https://horizon-testnet.stellar.org}
EXPERT=https://stellar.expert/explorer/testnet
WASM_DIR=${WASM_DIR:-target/wasm32v1-none/release}
RECEIPT=${RECEIPT:-demo-receipt.json}
RAW=https://raw.githubusercontent.com/plimsoll-protocol/plimsoll-contracts/main
RUN=${RUN:-$(date +%s)}
P="pdemo-$RUN"
CODE=${CODE:-DEMO}

# Vault policy: fully backed (100%), figures at most a day old, and a reserve
# report signed by the issuer or someone stronger.
MIN_BPS=10000
MAX_AGE=86400
MIN_TIER=2
STRATEGY_MIN=3 # AggregationStrategy::Min: the lowest counting reserve figure

UNIT=10000000 # stroops per whole token
ISSUED=1000000
MINTED=200000
ISSUER_RESERVES=1020000
AUDITOR_RESERVES=1260000
DEPOSIT=1000

for tool in stellar curl; do
  command -v "$tool" > /dev/null 2>&1 || {
    echo "error: $tool is not on PATH" >&2
    exit 1
  }
done
if command -v sha256sum > /dev/null 2>&1; then
  sha() { sha256sum "$1" | cut -d' ' -f1; }
else
  sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

STEPS=()
say() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }

# run <label> <command...>: run a transaction-sending CLI command, print its
# hash and explorer link, and remember it for the receipt. Prints the
# command's stdout (a contract id, a return value) on fd 3's behalf via $OUT.
OUT=""
run() {
  local label=$1
  shift
  local err="$WORK/err"
  if ! OUT=$("$@" 2> "$err"); then
    cat "$err" >&2
    echo "error: step failed: $label" >&2
    exit 1
  fi
  OUT=$(printf '%s' "$OUT" | tr -d '\r')
  local hash
  hash=$(grep -oE '/tx/[0-9a-f]{64}' "$err" | tail -1 | cut -d/ -f3 || true)
  if [ -z "$hash" ]; then
    hash=$(grep -oiE 'transaction[^0-9a-f]*[0-9a-f]{64}' "$err" | grep -oE '[0-9a-f]{64}' | tail -1 || true)
  fi
  if [ -n "$hash" ]; then
    printf '    %-44s %s/tx/%s\n' "$label" "$EXPERT" "$hash"
    STEPS+=("{\"step\": \"$label\", \"tx\": \"$hash\"}")
  else
    printf '    %-44s (no transaction)\n' "$label"
  fi
}

invoke() { stellar contract invoke --network "$NETWORK" "$@"; }
view() { stellar contract invoke --network "$NETWORK" --send=no "$@" 2> /dev/null | tr -d '\r'; }

identity() {
  stellar keys generate "$P-$1" --network "$NETWORK" --fund > /dev/null 2>&1 ||
    stellar keys fund "$P-$1" --network "$NETWORK" > /dev/null 2>&1
  stellar keys address "$P-$1" | tr -d '\r'
}

# Circulating supply exactly as plimsoll-indexer computes it: every balance
# bucket from Horizon's /assets record, at the ledger named by its
# Latest-Ledger header, as the canonical breakdown JSON whose sha256 goes on
# chain. Sets SUPPLY (stroops), SUPPLY_LEDGER and BREAKDOWN_HASH.
stroops() {
  local whole=${1%.*} frac=${1#*.}
  echo $((10#$whole * UNIT + 10#$frac))
}
field() { grep -oE "\"$1\": *\"[0-9.]+\"" "$2" | head -1 | grep -oE '[0-9]+\.[0-9]+'; }
read_supply() {
  local body="$WORK/asset.json" hdr="$WORK/asset.hdr" tries=0
  while :; do
    curl -fsS -D "$hdr" -o "$body" "$HORIZON/assets?asset_code=$CODE&asset_issuer=$ISSUER"
    SUPPLY_LEDGER=$(grep -i '^latest-ledger:' "$hdr" | tr -dc '0-9')
    local a m u cb lp ct
    a=$(stroops "$(field authorized "$body")")
    if [ "$a" -eq "${1:-$a}" ] || [ $tries -ge 10 ]; then break; fi
    tries=$((tries + 1))
    sleep 3 # Horizon has not ingested the last payment yet
  done
  m=$(stroops "$(field authorized_to_maintain_liabilities "$body")")
  u=$(stroops "$(field unauthorized "$body")")
  cb=$(stroops "$(field claimable_balances_amount "$body")")
  lp=$(stroops "$(field liquidity_pools_amount "$body")")
  ct=$(stroops "$(field contracts_amount "$body")")
  SUPPLY=$((a + m + u + cb + lp + ct))
  printf '{"asset":"%s","ledger":%s,"authorized":"%s","authorized_to_maintain_liabilities":"%s","unauthorized":"%s","claimable_balances":"%s","liquidity_pools":"%s","contracts":"%s","total":"%s"}' \
    "$CODE:$ISSUER" "$SUPPLY_LEDGER" "$a" "$m" "$u" "$cb" "$lp" "$ct" "$SUPPLY" > "$WORK/breakdown.json"
  BREAKDOWN_HASH=$(sha "$WORK/breakdown.json")
}

post_supply() {
  read_supply "${1:-}"
  # post_supply refuses a ledger the RPC has not closed yet.
  sleep 6
  run "$2" invoke --source "$P-poster" --id "$LEDGER" -- post_supply \
    --poster "$POSTER" --sac "$SAC" --amount "$SUPPLY" --ledger "$SUPPLY_LEDGER" \
    --breakdown_hash "$BREAKDOWN_HASH"
}

status() {
  local cov covered
  cov=$(view --source "$P-holder" --id "$LEDGER" -- coverage --sac "$SAC" --min_tier "$MIN_TIER" || true)
  covered=$(view --source "$P-holder" --id "$LEDGER" -- is_covered --sac "$SAC" \
    --min_bps "$MIN_BPS" --max_age "$MAX_AGE" --min_tier "$MIN_TIER" || true)
  local bps
  bps=$(printf '%s' "$cov" | grep -oE '"bps": *[0-9]+' | grep -oE '[0-9]+' || true)
  if [ -n "$bps" ]; then
    printf '    coverage %d.%02d%%   is_covered(%s bps, %ss, tier>=%s) = %s\n' \
      $((bps / 100)) $((bps % 100)) "$MIN_BPS" "$MAX_AGE" "$MIN_TIER" "$covered"
  else
    printf '    coverage: %s   is_covered = %s\n' "$cov" "$covered"
  fi
  IS_COVERED=$covered
}

try_deposit() {
  local label=$1 err="$WORK/deposit.err"
  if OUT=$(invoke --source "$P-holder" --id "$VAULT" -- deposit --from "$HOLDER" \
    --amount $((DEPOSIT * UNIT)) 2> "$err"); then
    local hash
    hash=$(grep -oE '/tx/[0-9a-f]{64}' "$err" | tail -1 | cut -d/ -f3 || true)
    printf '    %-44s ACCEPTED  %s/tx/%s\n' "$label" "$EXPERT" "$hash"
    STEPS+=("{\"step\": \"$label\", \"result\": \"accepted\", \"tx\": \"$hash\"}")
    DEPOSIT_RESULT=accepted
  else
    local why
    why=$(grep -oE 'Error\(Contract, #[0-9]+\)' "$err" | head -1 || true)
    printf '    %-44s REFUSED   %s (VaultError::NotCovered is #2)\n' "$label" "${why:-$(tail -1 "$err")}"
    STEPS+=("{\"step\": \"$label\", \"result\": \"refused\", \"error\": \"${why}\"}")
    DEPOSIT_RESULT=refused
  fi
}

# Permissionless keeper call: the vault re-reads coverage against its floor and
# records the result on chain, emitting an event when the state changes.
sync_at_risk() {
  run "sync_at_risk (keeper, anyone can call)" invoke --source "$P-holder" --id "$VAULT" \
    --send=yes -- sync_at_risk
  AT_RISK=$(view --source "$P-holder" --id "$VAULT" -- is_at_risk)
  printf '    vault is_at_risk = %s\n' "$AT_RISK"
}

expect() {
  if [ "$1" != "$2" ]; then
    echo "error: expected $3 to be $2, got $1" >&2
    exit 1
  fi
}

say "Build the contracts from this checkout"
stellar contract build > /dev/null
for w in reporter_registry coverage_ledger covered_vault; do
  printf '    %-20s sha256 %s\n' "$w.wasm" "$(sha "$WASM_DIR/$w.wasm")"
done

say "Create and fund throwaway identities ($P-*)"
ADMIN=$(identity admin)
POSTER=$(identity poster)
ISSUER=$(identity issuer)
AUDITOR=$(identity auditor)
HOLDER=$(identity holder)
printf '    admin %s\n    supply poster %s\n    issuer %s\n    auditor %s\n    holder %s\n' \
  "$ADMIN" "$POSTER" "$ISSUER" "$AUDITOR" "$HOLDER"

say "Deploy Plimsoll"
run "deploy reporter-registry" stellar contract deploy --network "$NETWORK" --source "$P-admin" \
  --wasm "$WASM_DIR/reporter_registry.wasm" -- --admin "$ADMIN"
REGISTRY=$OUT
run "deploy coverage-ledger" stellar contract deploy --network "$NETWORK" --source "$P-admin" \
  --wasm "$WASM_DIR/coverage_ledger.wasm" -- --admin "$ADMIN" --registry "$REGISTRY"
LEDGER=$OUT
printf '    registry %s\n    ledger   %s\n' "$REGISTRY" "$LEDGER"

say "Register who may speak"
run "register supply poster (role 3)" invoke --source "$P-admin" --id "$REGISTRY" -- \
  set_reporter --reporter "$POSTER" --role 3 --name "Demo supply poster"
run "register auditor (role 1)" invoke --source "$P-admin" --id "$REGISTRY" -- \
  set_reporter --reporter "$AUDITOR" --role 1 --name "Demo auditor"

say "Issue a new asset, $CODE, and list it"
run "holder trusts $CODE" stellar tx new change-trust --network "$NETWORK" --source "$P-holder" \
  --line "$CODE:$ISSUER"
run "issue $ISSUED $CODE to holder" stellar tx new payment --network "$NETWORK" --source "$P-issuer" \
  --destination "$HOLDER" --asset "$CODE:$ISSUER" --amount $((ISSUED * UNIT))
run "deploy the Stellar Asset Contract" stellar contract asset deploy --network "$NETWORK" \
  --source "$P-issuer" --asset "$CODE:$ISSUER"
SAC=$OUT
run "list_asset (permissionless)" invoke --source "$P-holder" --id "$LEDGER" -- list_asset --sac "$SAC"
printf '    %s SAC %s\n' "$CODE" "$SAC"

say "Deploy a vault that only takes $CODE while it is covered"
run "deploy covered-vault" stellar contract deploy --network "$NETWORK" --source "$P-admin" \
  --wasm "$WASM_DIR/covered_vault.wasm" -- --admin "$ADMIN" --ledger "$LEDGER" --asset "$SAC" \
  --min_bps "$MIN_BPS" --max_age "$MAX_AGE" --min_tier "$MIN_TIER" --approver "$ADMIN" \
  --large_withdrawal_threshold $((ISSUED * UNIT))
VAULT=$OUT
printf '    vault %s\n' "$VAULT"

# The reserve statements are committed documents, so their sha256 on chain can
# be recomputed from the URI anyone can fetch.
DOC1=docs/demo/judge-demo-reserves-issuer.md
DOC2=docs/demo/judge-demo-reserves-auditor.md
DOC3=docs/demo/judge-demo-reserves-issuer-updated.md

say "1. Supply $ISSUED, issuer-signed reserves $ISSUER_RESERVES"
post_supply $((ISSUED * UNIT)) "post_supply ($ISSUED)"
AS_OF=$(($(date -u +%s) - 120))
run "post_reserve by the issuer (tier 2)" invoke --source "$P-issuer" --id "$LEDGER" -- post_reserve \
  --reporter "$ISSUER" --sac "$SAC" --amount $((ISSUER_RESERVES * UNIT)) --as_of "$AS_OF" \
  --doc_hash "$(sha "$DOC1")" --doc_uri "$RAW/$DOC1"
status
expect "$IS_COVERED" true "is_covered after step 1"
try_deposit "deposit $DEPOSIT $CODE"
expect "$DEPOSIT_RESULT" accepted "the deposit in step 1"

say "2. The issuer mints $MINTED more and the supply is reposted"
run "issue $MINTED more $CODE" stellar tx new payment --network "$NETWORK" --source "$P-issuer" \
  --destination "$HOLDER" --asset "$CODE:$ISSUER" --amount $((MINTED * UNIT))
# Supply is unchanged by the deposit (the vault's balance is in the contracts
# bucket), so after the mint it is the issued total plus the new tokens.
post_supply $(((ISSUED + MINTED - DEPOSIT) * UNIT)) "post_supply ($((ISSUED + MINTED)))"
status
expect "$IS_COVERED" false "is_covered after step 2"
try_deposit "deposit $DEPOSIT $CODE"
expect "$DEPOSIT_RESULT" refused "the deposit in step 2"
run "withdraw 500 $CODE (never gated)" invoke --source "$P-holder" --id "$VAULT" -- withdraw \
  --to "$HOLDER" --amount $((500 * UNIT))

say "3. An independent auditor signs reserves of $AUDITOR_RESERVES"
AS_OF=$(($(date -u +%s) - 60))
run "post_reserve by the auditor (tier 3)" invoke --source "$P-auditor" --id "$LEDGER" -- post_reserve \
  --reporter "$AUDITOR" --sac "$SAC" --amount $((AUDITOR_RESERVES * UNIT)) --as_of "$AS_OF" \
  --doc_hash "$(sha "$DOC2")" --doc_uri "$RAW/$DOC2"
status
expect "$IS_COVERED" true "is_covered after step 3"
try_deposit "deposit $DEPOSIT $CODE"
expect "$DEPOSIT_RESULT" accepted "the deposit in step 3"

say "4. The signers disagree, so $CODE is held to the lowest signed figure"
run "set_aggregation_strategy (Min)" invoke --source "$P-admin" --id "$LEDGER" -- \
  set_aggregation_strategy --sac "$SAC" --strategy "$STRATEGY_MIN"
status
expect "$IS_COVERED" false "is_covered after step 4"
try_deposit "deposit $DEPOSIT $CODE"
expect "$DEPOSIT_RESULT" refused "the deposit in step 4"
sync_at_risk
expect "$AT_RISK" true "is_at_risk after step 4"

say "5. The issuer signs $AUDITOR_RESERVES too, so both signers agree"
AS_OF=$(($(date -u +%s) - 30))
run "post_reserve by the issuer (tier 2)" invoke --source "$P-issuer" --id "$LEDGER" -- post_reserve \
  --reporter "$ISSUER" --sac "$SAC" --amount $((AUDITOR_RESERVES * UNIT)) --as_of "$AS_OF" \
  --doc_hash "$(sha "$DOC3")" --doc_uri "$RAW/$DOC3"
status
expect "$IS_COVERED" true "is_covered after step 5"
try_deposit "deposit $DEPOSIT $CODE"
expect "$DEPOSIT_RESULT" accepted "the deposit in step 5"
sync_at_risk
expect "$AT_RISK" false "is_at_risk after step 5"

{
  printf '{\n  "network": "%s",\n  "run": "%s",\n' "$NETWORK" "$RUN"
  printf '  "contracts": {"reporterRegistry": "%s", "coverageLedger": "%s", "coveredVault": "%s", "assetSac": "%s"},\n' \
    "$REGISTRY" "$LEDGER" "$VAULT" "$SAC"
  printf '  "asset": "%s:%s",\n  "steps": [\n' "$CODE" "$ISSUER"
  for i in "${!STEPS[@]}"; do
    sep=","
    [ "$i" -eq $((${#STEPS[@]} - 1)) ] && sep=""
    printf '    %s%s\n' "${STEPS[$i]}" "$sep"
  done
  printf '  ]\n}\n'
} > "$RECEIPT"

say "Done: the vault opened and closed as the backing, and who vouched for it, changed"
printf '    ledger %s/contract/%s\n    vault  %s/contract/%s\n    receipt %s\n' \
  "$EXPERT" "$LEDGER" "$EXPERT" "$VAULT" "$RECEIPT"
