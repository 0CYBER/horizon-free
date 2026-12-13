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
if [ "${HOSTED:-false}" = true ] && [ $# -gt 0 ]; then
  log=$(mktemp)
  apt_get() { sudo timeout -k 30 "${APT_TIMEOUT:-300}" apt-get "$@"; }
  { apt_get update -o Acquire::Languages=none \
      -o Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false \
      -o Acquire::IndexTargets::deb::CNF::DefaultEnabled=false \
      -o Acquire::IndexTargets::deb-src::Sources::DefaultEnabled=false \
    && apt_get install -y --no-install-recommends -o Dpkg::Use-Pty=false "$@"; } >"$log" 2>&1 &
  apt=$!
  # rustup's failure ends the script here (set -e); the trap keeps its status.
  trap 'finish_apt || true' EXIT
fi
rustup toolchain install stable --profile minimal --component rustfmt --component clippy
trap - EXIT
finish_apt
