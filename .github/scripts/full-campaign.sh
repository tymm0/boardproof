#!/usr/bin/env bash
# A skipped nightly can be green. Require the fuzz job itself to have passed.
set -euo pipefail
head=$(git rev-parse HEAD)
case "$1" in
  nightly) filter="branch=main" ;;
  release) filter="head_sha=$head" ;;
  *) exit 2 ;;
esac

api="repos/$GITHUB_REPOSITORY/actions"
runs=$(gh api "$api/workflows/corpus-parity.yml/runs?status=success&per_page=100&$filter" \
  --jq '.workflow_runs[] | select(.event == "schedule" or .event == "workflow_dispatch") | [.id, .head_sha] | @tsv')

while read -r id sha; do
  [[ -n "$id" ]] || continue
  passed=$(gh api "$api/runs/$id/jobs" \
    --jq '.jobs[] | select(.name == "Parser and geometry fuzzing") | .conclusion')
  [[ "$passed" == success ]] || continue
  echo "Successful full campaign $id on $sha"
  if [[ "$1" == release ]]; then
    [[ "$sha" == "$head" ]] && exit 0
    continue
  fi

  # Compare the complete change since the last full pass, even after missed nights.
  if git diff --quiet "$sha" "$head" -- \
      .cargo Cargo.toml Cargo.lock 'rust-toolchain*' crates fuzz tests xtask \
      .github/workflows/corpus-parity.yml .github/scripts/full-campaign.sh; then
    echo "No relevant changes since the last full campaign."
    echo "run=false" >> "$GITHUB_OUTPUT"
    exit 0
  fi
  break
done <<< "$runs"

if [[ "$1" == release ]]; then
  echo "::error::Run the full Real-Board Corpus & KiCad Parity workflow on $head before publishing."
  exit 1
fi
# With no usable baseline (including rewritten history), run the full suite.
echo "run=true" >> "$GITHUB_OUTPUT"
