#!/usr/bin/env bash
# Stage public release inputs only. No registry package code runs here.
set -euo pipefail

root=$1
candidate=$2
sha=$3
mode=${4:-live}
[[ "$mode" == live || "$mode" == smoke ]]
repo=${GITHUB_REPOSITORY:-horizon-rust/horizon}
snapshot="$root/baseline-index"
if [[ "$mode" == smoke ]]; then
    repo=horizon-rust/horizon
    bash "$(dirname "$0")/snapshot.sh" "$snapshot" "$repo"
fi
baseline=$(cat "$snapshot/baseline")
[[ "$baseline" =~ ^nightly-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9a-f]{7}$ ]]
mirror="$root/mirror"
mkdir -p "$mirror/$baseline"
cp "$snapshot/sdk.json" "$snapshot"/SHA256SUMS{,.v2.sig} "$mirror/$baseline/"
previous=$(python3 -c '
import json, sys
with open(sys.argv[1]) as stream:
    print(json.load(stream)["build"]["commit"])
' "$mirror/$baseline/sdk.json")
[[ "$previous" =~ ^[0-9a-f]{40}$ && "$baseline" == *"${previous:0:7}" ]]

if [[ "$mode" == smoke ]]; then
    # A branch dry run tests the worker with a real, signed public SDK. It
    # cannot vouch for the unpublished, throwaway-signed candidate.
    candidate=$baseline
    sha=$previous
else
    [[ "$sha" =~ ^[0-9a-f]{40}$ ]]
    [[ "$candidate" =~ ^nightly-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9a-f]{7}$ && "$candidate" == *"${sha:0:7}" ]]
    # A forced rebuild can have the same commit, even the same dated name.
    # Do not overwrite the retained baseline with a different build under that name.
    if [[ "$candidate" == "$baseline" ]]; then
        if [[ "$previous" != "$sha" ]] || ! cmp -s "$snapshot/sdk.json" "$root/candidate-index/sdk.json"; then
            echo 'Conflicting SDKs under the same Nightly version.' >&2
            exit 1
        fi
    else
        mkdir -p "$mirror/$candidate"
        cp "$root/candidate-index/sdk.json" "$mirror/$candidate/sdk.json"
        cp "$root/candidate-signature"/SHA256SUMS{,.v2.sig} "$mirror/$candidate/"
    fi
fi
for commit in $(printf '%s\n' "$previous" "$sha" | sort -u); do
    mkdir -p "$mirror/sdk-$commit"
    gh release download "sdk-$commit" --repo "$repo" --dir "$mirror/sdk-$commit" \
        --pattern sdk.json --pattern SHA256SUMS --pattern SHA256SUMS.sig \
        --pattern '*-x86_64-unknown-linux-gnu.tar.xz' \
        --pattern surface.json --pattern calls.json \
        --pattern build-data.tar.xz --pattern api-source.tar.xz
done
printf '%s\n' "$baseline" > "$root/baseline"
printf '%s\n' "$candidate" > "$root/candidate"
