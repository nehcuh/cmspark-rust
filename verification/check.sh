#!/usr/bin/env bash
# Offline pilot. No product profile or running Companion is needed.
set -euo pipefail
cd "$(dirname "$0")"
command -v jq >/dev/null
src=../lease/src/revision.rs
digest() { shasum -a 256 "$1" | cut -d' ' -f1; }

check_positive() {
  jq -e --arg rust "$(digest "$src")" --arg spec "$(digest Spec.lean)" \
    --arg proof "$(digest Proof.lean)" '
    .schema_version == 3 and .status == "selected_unit_verified" and
    .sources == [{"relative_path":"revision.rs","sha256":$rust}] and
    .scope.kind == "selected_unit" and .scope.roots == ["matches_revision"] and
    .taint_reasons == [] and .audit.replay == true and .audit.sorryDeclarations == [] and
    any(.audit.sources[]; .module == "Spec" and .role == "specification" and .sourceSha256 == $spec) and
    any(.audit.sources[]; .module == "Proof" and .role == "proof" and .sourceSha256 == $proof) and
    (.elaboration_sandbox == "linux_bwrap" or .elaboration_sandbox == "linux_landlock_seccomp")
  ' "$1" >/dev/null
}

check_negative() {
  jq -e '
    .schema_version == 3 and .status == "proof_failed" and .taint_reasons == [] and
    .phase == "audit" and .reason == null and
    (.detail | contains("Proof.lean") and contains("BinOp.eq") and contains("BinOp.le"))
  ' "$1" >/dev/null
}

if [[ $# == 1 && $1 == --check-receipts ]]; then
  check_positive receipts/verified.json
  check_negative receipts/mutant.json
  echo 'Stored receipt checks passed. No new proof was run.'
  exit 0
fi
if [[ $# != 0 || "$(cargo anneal --version)" != 'cargo-anneal 0.2.0-alpha.18' ]]; then
  echo 'Expected cargo-anneal 0.2.0-alpha.18. See rust/verification/README.md.' >&2
  exit 2
fi
out=$(mktemp -d "${TMPDIR:-/tmp}/cmspark-anneal.XXXXXXXX")
echo "Anneal receipts in $out"
cargo anneal verify --request request.json --receipt-out "$out/verified.json"
check_positive "$out/verified.json"

# Widen equality to accept a future revision. Keep the specification unchanged.
mkdir -p "$out/lease/src" "$out/verification"
cp request.json Spec.lean Proof.lean "$out/verification/"
mutant="$out/lease/src/revision.rs"
sed 's/current == requested/current <= requested/' "$src" >"$mutant"
if cmp -s "$src" "$mutant"; then
  echo 'Mutation did not apply' >&2
  exit 1
fi
status=0
cargo anneal verify --request "$out/verification/request.json" \
  --receipt-out "$out/mutant.json" || status=$?
[[ "$status" == 1 ]]
check_negative "$out/mutant.json"
echo 'Verified matches_revision. The <= mutant failed its proof as expected.'
