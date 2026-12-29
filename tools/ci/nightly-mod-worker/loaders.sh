#!/usr/bin/env bash
# Build the loader from each exact revision, after saving the registry cache.
set -euo pipefail
root=$1
prepare_source() {
    local src=$1 sha
    sha=$(cat "$root/$src.sha")
    mkdir -p "$root/src-$src"
    git archive "$sha" | tar -x -C "$root/src-$src"
    mkdir -p "$root/src-$src/crates/horizon-mod-wasm/examples"
    cp crates/horizon-mod-wasm/examples/catalog_load.rs "$root/src-$src/crates/horizon-mod-wasm/examples/"
}
build_loader() {
    local src=$1 dest=$2
    cmp -s tools/ci/rust-version "$src/tools/ci/rust-version" || return 1
    cargo build --manifest-path "$src/Cargo.toml" --locked --profile fast -p horizon-mod-wasm --example catalog_load || return 1
    cp "$src/target/fast/examples/catalog_load" "$dest/catalog_load"
}
head=$(cat "$root/candidate")
base=$(cat "$root/baseline")
prepare_source candidate
build_loader "$root/src-candidate" "$root/mirror/$head"
cp "$root/horizon-wasm-std.wasm" "$root/mirror/$head/"
if [[ $(cat "$root/baseline.sha") == "$(cat "$root/candidate.sha")" ]]; then
    # The same SDK cannot introduce a regression against itself.
    exit 0
fi
prepare_source baseline
if build_loader "$root/src-baseline" "$root/mirror/$base"; then
    (cd "$root/src-baseline" && cargo run --locked -p cargo-horizon-mod -- wasm-std "$root/mirror/$base/horizon-wasm-std.wasm") ||
        echo "::warning::Baseline Wasm std unavailable."
else
    echo "::warning::Baseline Wasm loader unavailable."
fi
