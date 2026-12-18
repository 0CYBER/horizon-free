#!/usr/bin/env bash
# Route rustc through sccache, falling back to an uncached compile on a cache outage.
# Keep clippy-driver direct for hand-written workspace linting.
# Cargo nests RUSTC_WORKSPACE_WRAPPER (clippy-driver) inside RUSTC_WRAPPER.
set -euo pipefail
case "${1##*/}" in
  clippy-driver | clippy-driver.exe) exec "$@" ;;
esac
# Releases and game builds set HORIZON_NO_SCCACHE=1 (tools/ci/install_rust.sh
# honours it too): never cache there, even if a wrapper was configured first.
if [ -n "${HORIZON_NO_SCCACHE:-}" ]; then
  exec "$@"
fi
# The GHA backend requested (SCCACHE_GHA_ENABLED, or SCCACHE_GHA_VERSION which
# enables it on its own in sccache 0.21.0) but this step has neither its cache
# URL nor its runtime token (only some steps inherit them): fall back to the
# local disk backend rather than failing server startup on every compile.
if [ -n "${SCCACHE_GHA_VERSION:-}" ]; then
  gha_requested=1
else
  case "${SCCACHE_GHA_ENABLED:-}" in
    on | true | 1 | yes) gha_requested=1 ;;
    *) gha_requested= ;;
  esac
fi
if [ -n "$gha_requested" ]; then
  if [ -z "${SCCACHE_GHA_CACHE_URL:-${ACTIONS_RESULTS_URL:-${ACTIONS_CACHE_URL:-}}}" ] \
     || [ -z "${SCCACHE_GHA_RUNTIME_TOKEN:-${ACTIONS_RUNTIME_TOKEN:-}}" ]; then
    unset SCCACHE_GHA_ENABLED SCCACHE_GHA_VERSION
  fi
fi
unset gha_requested
# Cargo has already selected incremental compilation in rustc's arguments.
# sccache refuses CARGO_INCREMENTAL=1 even for non-incremental dependencies.
unset CARGO_INCREMENTAL
# sccache 0.18.0 src/lib.rs: an internal error prints this prefix and exits 2.
# commands.rs::handle_compile_finished forwards compiler stderr and its exit code.
# The exit code alone cannot distinguish the two (rustc can also exit 2).
if ! command -v sccache > /dev/null; then
  echo '::warning::sccache is unavailable; compiling uncached.' >&2
  exec "$@"
fi
errors=$(mktemp) || { echo '::warning::Cannot capture sccache diagnostics; compiling uncached.' >&2; exec "$@"; }
trap 'rm -f "$errors"' EXIT
for attempt in 1 2; do
  status=0
  sccache "$@" 2> "$errors" || status=$?
  cat "$errors" >&2
  if [ "$status" -ne 2 ] || ! grep -q '^sccache: error:' "$errors"; then
    exit "$status"
  fi
done
echo '::warning::sccache failed twice; compiling uncached.' >&2
rm -f "$errors"
trap - EXIT
exec "$@"
