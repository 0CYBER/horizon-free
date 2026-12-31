#!/usr/bin/env bash
# Usage: tools/ci/install_rust.sh [PACKAGE...]
# A verify part's setup: the stable toolchain with rustfmt and clippy and, on Blacksmith's runners (HOSTED=true), the
# Debian packages named. The two run side by side: one after the other they took ~14 s of each Rust part (2026-11-20:
# apt ~7.5 s, rustup ~6.5 s). `apt-get update` stays: the image's package lists name the libudev-dev that matches its
# own libudev1, and the mirror had already dropped that version (#18843). But only the binary indexes a
# noninteractive install reads are fetched (#20384): translations, AppStream Components (DEP-11), command-not-found
# (CNF) and deb-src Sources are switched off below, leaving InRelease + Packages; downloading the rest took a cold
# Blacksmith runner's update past its bound while fetching nothing the install consumes.
# Each apt-get is bounded (APT_TIMEOUT seconds, 300 by default; the tests shorten it), so a stalled mirror can't use up
# the job's time, and apt is always reaped: if rustup fails first, the script still waits for it and shows its output.
# `sudo timeout`, not `timeout sudo`: run as root, timeout can signal apt-get and the dpkg it starts (its process group);
# as the runner's user it could only signal sudo, and a root descendant could outlive it holding the dpkg lock.
# Dpkg::Use-Pty=false: with a pty apt starts dpkg in a session of its own, outside the group timeout signals.
set -euo pipefail
apt=
log=
finish_apt() {
  [ -n "$apt" ] || return 0
  local status=0
  wait "$apt" || status=$?
  apt=
  echo "::group::apt-get (exit $status)"
  cat "$log"
  echo "::endgroup::"
  return "$status"
}
# A pre-provisioned runner needs no package index update. Require every
# requested package to be configured. Missing dpkg or a partial install
# takes the existing bounded update and install path.
provisioned() {
  local states
  states=$(dpkg-query -W -f='${db:Status-Status}\n' -- "$@" 2>/dev/null) || return 1
  [ "$(grep -cx installed <<< "$states")" -eq "$#" ]
}
if [ "${HOSTED:-false}" = true ] && [ $# -gt 0 ] && ! provisioned "$@"; then
  log=$(mktemp)
  apt_get() {
    local status=0
    sudo timeout -k 30 "${APT_TIMEOUT:-300}" apt-get "$@" || status=$?
    # GNU timeout reports a stopped command as 124, BusyBox timeout as 143 (128+SIGTERM): one stall, one status.
    [ "$status" = 143 ] && status=124
    return "$status"
  }
  { apt_get update -o Acquire::Languages=none \
      -o Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false \
      -o Acquire::IndexTargets::deb::CNF::DefaultEnabled=false \
      -o Acquire::IndexTargets::deb-src::Sources::DefaultEnabled=false \
    && apt_get install -y --no-install-recommends -o Dpkg::Use-Pty=false "$@"; } >"$log" 2>&1 &
  apt=$!
  # rustup's failure ends the script here (set -e); the trap keeps its status.
  trap 'finish_apt || true' EXIT
fi
# SDK checks use the same release as the prebuilt game. Other verify jobs use stable.
rustup toolchain install "${VERIFY_TOOLCHAIN:-stable}" --profile minimal --component rustfmt --component clippy
trap - EXIT
finish_apt
# sccache for Blacksmith verify parts (HOSTED=true here; the release and game
# builds never call this script, and HORIZON_NO_SCCACHE=1 says no wherever one
# does). Each part is its own VM with its own sticky build disk, so a local
# disk cache shares only within one job; the GitHub Actions cache backend --
# used only when this step's env carries its URL and runtime token -- shares
# compiled dependencies across parts. Saves are main-only, as with ci.yml's
# build disks: a push or schedule of refs/heads/main writes, everything else
# (pull requests, the merge queue, dispatches) reads read-only through
# tools/ci/compiler-cache.sh. Client-side mode only: in server mode its socket
# transfers made warm runs slower than compiling at all on a 16-vCPU testbox
# (2026-12-15: protocol build 12.3 s cached vs 10.4 s cold, client-side
# 4.6 s; client-lib check 58 s vs 55 s, client-side 24 s vs 55 s). The testbox
# workflow is skipped: its SSH sessions never see $GITHUB_ENV (testbox.yml),
# so the exports below would do nothing there.
if [ "${HOSTED:-false}" = true ] && [ -z "${HORIZON_NO_SCCACHE:-}" ] \
   && [ -n "${GITHUB_ENV:-}" ] && [ "${GITHUB_WORKFLOW:-}" != testbox ] \
   && [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ]; then
  shared=false
  if { [ -n "${SCCACHE_GHA_CACHE_URL:-}" ] || [ -n "${ACTIONS_RESULTS_URL:-}" ] || [ -n "${ACTIONS_CACHE_URL:-}" ]; } \
     && { [ -n "${SCCACHE_GHA_RUNTIME_TOKEN:-}" ] || [ -n "${ACTIONS_RUNTIME_TOKEN:-}" ]; }; then
    shared=true
  elif [ "${SCCACHE_SHARED_ONLY:-}" = 1 ]; then
    echo "sccache: no shared backend, using Cargo's build folder alone." >&2
    exit 0
  fi
  sccache_version=0.21.0
  sccache_bin="${CARGO_HOME:-$HOME/.cargo}/bin/sccache"
  if ! { [ -x "$sccache_bin" ] && "$sccache_bin" --version 2>/dev/null | grep -q "$sccache_version"; }; then
    asset="sccache-v$sccache_version-x86_64-unknown-linux-musl.tar.gz"
    tmp=$(mktemp -d)
    if curl -fsSL --retry 3 --max-time 120 -o "$tmp/$asset" \
         "https://github.com/mozilla/sccache/releases/download/v$sccache_version/$asset" \
       && [ "$(sha256sum "$tmp/$asset" | cut -d' ' -f1)" = 178e37c0b0d48f8f95f72b6ea9e1f2c1327be93822dc98de36d25c851dc65c80 ] \
       && tar xzf "$tmp/$asset" -C "$tmp" "sccache-v$sccache_version-x86_64-unknown-linux-musl/sccache"; then
      mkdir -p "$(dirname "$sccache_bin")"
      install -m 755 "$tmp/sccache-v$sccache_version-x86_64-unknown-linux-musl/sccache" "$sccache_bin"
    else
      echo "::warning::sccache $sccache_version download failed; compiling uncached."
    fi
    rm -rf "$tmp"
  fi
  if [ -x "$sccache_bin" ] && "$sccache_bin" --version 2>/dev/null | grep -q "$sccache_version"; then
    {
      echo "RUSTC_WRAPPER=$(pwd)/tools/ci/compiler-cache.sh"
      echo "SCCACHE_CLIENT_SIDE=1"
      if [ "$shared" = true ]; then
        echo "CARGO_INCREMENTAL=0"
        echo "SCCACHE_GHA_ENABLED=on"
        echo "SCCACHE_GHA_VERSION=horizon-sccache-v1"
        case "${GITHUB_EVENT_NAME:-} ${GITHUB_REF:-}" in
          "push refs/heads/main" | "schedule refs/heads/main") ;;
          *) echo "SCCACHE_GHA_RW_MODE=READ_ONLY" ;;
        esac
        echo "sccache: GitHub Actions cache backend for the rest of this job." >&2
      else
        echo "SCCACHE_DIR=$HOME/.cache/sccache"
        echo "sccache: local disk cache for the rest of this job (no shared cache token in this step)." >&2
      fi
    } >> "$GITHUB_ENV"
  fi
fi
