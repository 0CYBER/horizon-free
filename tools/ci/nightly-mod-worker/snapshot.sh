#!/usr/bin/env bash
# Save the previous Nightly's name and signed index before the release can rotate.
set -euo pipefail

dest=$1
repo=$2
title=$(gh release view nightly --repo "$repo" --json name --jq .name)
if [[ ! "$title" =~ ^Nightly\ ([0-9]{4}-[0-9]{2}-[0-9]{2})\ ·\ ([0-9a-f]{7})$ ]]; then
    echo 'No previous published Nightly with an exact build name.' >&2
    exit 1
fi
baseline="nightly-${BASH_REMATCH[1]}-${BASH_REMATCH[2]}"
mkdir -p "$dest"
gh release download nightly --repo "$repo" --dir "$dest" \
    --pattern sdk.json --pattern SHA256SUMS --pattern SHA256SUMS.v2.sig
for file in sdk.json SHA256SUMS SHA256SUMS.v2.sig; do
    [[ -s "$dest/$file" ]] || { echo "Previous Nightly has no $file." >&2; exit 1; }
done
printf '%s\n' "$baseline" > "$dest/baseline"
