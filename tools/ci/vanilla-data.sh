#!/usr/bin/env bash
# The vanilla data for this checkout on the self-hosted runner. Horizon never downloads the game: the runner
# holds the maintainer's own copy, imported and decompiled once (HORIZON_SHARED_SOURCE, default
# ~/code/horizon-parity/shared-local; tools/ci/linux-runner.sh sets it on Linux). It is cloned once into the runner's
# work folder ($RUNNER_WORKSPACE/shared-local; APFS clones, or reflinks where the file system has them, so no second
# copy of the bytes), and .local/ links to it as in a parity worktree.
# .local/horizon-client and the exporter outputs beside it, what horizon-prepare makes, are prepared by this
# checkout's own preparer once per preparer version (its sources, the exporters and research-lock.json), so a
# change to the preparer is checked with what it prepares; the four newest preparations are kept on legacy runners.
# A runner pool that keeps HORIZON_PREPARED_CACHE between jobs (HORIZON_PERSISTENT_CACHE=true) reads a read-only
# HORIZON_SHARED_SOURCE; old keys stay until the pool collects them.
set -euo pipefail
shared="${HORIZON_PREPARED_CACHE:-${RUNNER_WORKSPACE:?}/shared-local}"
source="${HORIZON_SHARED_SOURCE:-$HOME/code/horizon-parity/shared-local}"
persistent="${HORIZON_PERSISTENT_CACHE:-false}"
version=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' research-lock.json | head -1)
version_json="$source/minecraft/$version/manifest.json"
if [ ! -f "$shared/minecraft/$version/prepared.json" ]; then
  [ -f "$source/minecraft/$version/prepared.json" ] || { echo "::error::no imported Minecraft $version"; exit 1; }
fi
[ -f "$version_json" ] || { echo "::error::no imported Minecraft version metadata"; exit 1; }
mkdir -p .local "$shared/prepared"

# The lock protects preparation; flock releases on death, mkdir is the portable fallback.
lock="$shared/prepared/.lock"
if command -v flock >/dev/null; then
  exec 9>"$shared/prepared/.lock-file"
  flock 9
else
  until mkdir "$lock" 2>/dev/null; do
    if [ -n "$(find "$lock" -maxdepth 0 -mmin +30 2>/dev/null)" ]; then rmdir "$lock" 2>/dev/null || true; fi
    sleep 5
  done
  trap 'rmdir "$lock" 2>/dev/null || true' EXIT
fi

# HORIZON_PREPARE_KEY: the same key, computed where the Git history is (tools/pr_ready.py on another machine).
sha256() { if command -v shasum > /dev/null; then shasum -a 256; else sha256sum; fi; }
key=${HORIZON_PREPARE_KEY:-$(python3 tools/ci/prepare_key.py)}
prepared="$shared/prepared/$key"
# .entries stores output names only, not a digest of the preparation that made them.
# The directory name is the expected lookup key, not independent found-key evidence.
export HORIZON_DIAGNOSTIC_EXPECTED_KEY="$key"
export HORIZON_DIAGNOSTIC_CACHE_STATE=missing-entry-list
if [ -f "$prepared/.entries" ]; then
  export HORIZON_DIAGNOSTIC_CACHE_STATE=missing-horizon-client
fi
report_prepared() {
  echo "prepared cache footprint KiB: $(du -sk "$prepared" | cut -f1)"
}
# A persistent cache keeps $prepared between jobs, so a job must never change it: it is only ever read here,
# against the digest of its files written when its preparation finished, and the job gets a private copy.
# Each file's digest, each link's target and each file's mode, then one digest of the list; the two manifest files at
# the root are left out. Every line is 64 characters, two spaces and the path, as sha256sum writes them.
file_digests() {
  (
    cd "$1"
    find . -type f ! -path ./.manifest ! -path ./.manifest-files -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum
    find . -type f ! -path ./.manifest ! -path ./.manifest-files -printf 'mode %-59m  %p\n' | LC_ALL=C sort -k 3
    find . -type l -print0 | LC_ALL=C sort -z | while IFS= read -r -d '' link; do
      printf '%s  %s\n' "$(readlink "$link" | sha256sum | cut -c1-64)" "$link"
    done
  )
}
digest() { file_digests "$1" | sha256 | cut -c1-16; }
extra_resources_ready() {
  local resources="$1"
  [ -s "$resources/assets/minecraft/sounds.json" ] &&
    [ -d "$resources/assets/minecraft/sounds" ] &&
    [ -s "$resources/assets/pack.mcmeta" ] &&
    find "$resources/assets/minecraft/lang" -type f -print -quit 2>/dev/null | grep -q .
}
asset_store="$shared/launcher-assets/$version"
# The job's own copy (reflinks where the file system has them): what tests write stays out of the kept tree.
use_private_copy() {
  local work="$shared/job"
  rm -rf "$work"
  if [ "$(uname)" = Darwin ]; then cp -ca "$prepared" "$work"; else cp -a --reflink=auto "$prepared" "$work"; fi
  for name in minecraft tools; do ln -sfn "$source/$name" ".local/$name"; done
  while read -r name; do ln -sfn "$work/$name" ".local/$name"; done < "$work/.entries"
  echo "prepared key $key: private copy for this job ($(find "$work" -type f | wc -l) files)"
}
if [ "$persistent" = true ] && [ -f "$prepared/.entries" ] && grep -qx horizon-client "$prepared/.entries"; then
  expected=$(cat "$prepared/.manifest" 2>/dev/null || echo none)
  found=$(digest "$prepared")
  if [ "$found" = "$expected" ] && extra_resources_ready "$prepared/horizon-client/$version"; then
    echo "prepared key $key fresh (manifest $found)"
    use_private_copy
    report_prepared
    exit 0
  fi
  # A tree an earlier job changed, or one kept from before manifests: never reused. Counts only, no names.
  echo "prepared key $key: kept tree does not match its manifest (expected $expected, found $found): preparing again"
  if [ -f "$prepared/.manifest-files" ]; then
    file_digests "$prepared" > "$RUNNER_TEMP/prepared-files-now"
    old_paths=$(cut -c67- "$prepared/.manifest-files" | LC_ALL=C sort -u)
    new_paths=$(cut -c67- "$RUNNER_TEMP/prepared-files-now" | LC_ALL=C sort -u)
    added=$(LC_ALL=C comm -13 <(echo "$old_paths") <(echo "$new_paths") | grep -c . || true)
    removed=$(LC_ALL=C comm -23 <(echo "$old_paths") <(echo "$new_paths") | grep -c . || true)
    changed=$(LC_ALL=C comm -13 <(LC_ALL=C sort "$prepared/.manifest-files") <(LC_ALL=C sort "$RUNNER_TEMP/prepared-files-now") | cut -c67- | LC_ALL=C sort -u | LC_ALL=C comm -12 - <(echo "$old_paths") | grep -c . || true)
    echo "prepared key $key: files added $added, removed $removed, changed $changed since its preparation"
  fi
  rm -rf "$prepared"
fi

if python3 tools/ci/preparation_step.py download-extras "$RUNNER_TEMP/vanilla-extras.log" \
  python3 tools/ci/prepare_vanilla_extras.py --version-json "$version_json" --assets-dir "$asset_store/assets"; then
  :
else
  status=$?
  rm -rf "$prepared"
  exit "$status"
fi
if [ "$persistent" = true ]; then
  echo "prepared key $key stale"
  # The preparer owns its scratch data; never let it write through the source mount.
  for name in minecraft tools; do ln -sfn "$source/$name" ".local/$name"; done
  # A killed preparation may have left private scratch that must not enter the next key.
  for name in datagen command-registries horizon-client horizon-client-motion horizon-client-health horizon-client-collision horizon-client-render; do
    if [ ! -L ".local/$name" ]; then rm -rf ".local/$name"; fi
  done
else
  for entry in "$source"/*; do
    name=$(basename "$entry")
    [ "$name" = horizon-client ] || [ -e "$shared/$name" ] && continue
    if [ "$(uname)" = Darwin ]; then cp -cR "$entry" "$shared/"; else cp -R --reflink=auto "$entry" "$shared/"; fi
  done
  for entry in "$shared"/*; do
    name=$(basename "$entry")
    case "$name" in prepared|sounds|languages|*.log) continue ;; esac
    if [ -L ".local/$name" ] || [ ! -e ".local/$name" ]; then ln -sfn "$entry" ".local/$name"; fi
  done
fi
# horizon-prepare writes .local/horizon-client and its exporters' outputs beside it: all of them live in
# $prepared, listed in $prepared/.entries, and .local/ links to them. A real folder of that kind in .local/ is
# what an older failed preparation left: it would hide the preparations (and a new one would not count it as its
# own output), so it goes.
outputs=$({ cat "$shared"/prepared/*/.entries; cd .local && ls -d horizon-client*; } 2>/dev/null || true)
for name in $(echo "$outputs" | LC_ALL=C sort -u); do
  if [ -e ".local/$name" ] && [ ! -L ".local/$name" ]; then
    rm -rf ".local/${name:?}"
    echo "Removed .local/$name, left by a failed preparation"
  fi
done
# A preparation made while such a folder was there did not list it (horizon-client above all), so it is made again.
if [ -f "$prepared/.entries" ] && ! grep -qx horizon-client "$prepared/.entries"; then
  echo "Preparation $key lacks horizon-client: preparing again"
  rm -rf "$prepared"
fi
if [ ! -f "$prepared/.entries" ]; then
  echo "Preparing resources with this checkout's horizon-prepare ($key)"
  rm -rf "$prepared" && mkdir -p "$prepared"
  # Links to another preparation's outputs go first, so what this one writes shows up as new entries.
  # The preparer's lock is named: `*` skips dotfiles, and a finished job leaves its link dangling.
  for entry in .local/* .local/.horizon-prepare.lock; do
    if [ -L "$entry" ] && [[ "$(readlink "$entry")" == "$shared/prepared/"* || "$(readlink "$entry")" == "$shared/job/"* ]]; then rm "$entry"; fi
  done
  before=$(ls -1A .local | LC_ALL=C sort)
  started=$SECONDS
  # In the job's turn at compiling on the self-hosted Mac (tools/compile_lock.py; a no-op elsewhere).
  # Its own name: `lock` is the preparation lock's folder, which the EXIT trap above removes.
  in_turn=""; [ ! -f tools/ci/compile-lock.sh ] || in_turn="bash tools/ci/compile-lock.sh ${HORIZON_COMPILE_LOCK_ROLE:-pr} --"
  # HORIZON_PREPARE_BINARY: this checkout's preparer, built where the data is not (parity-fuzz.yml's build job), so
  # no Cargo build and none of its build scripts run beside the data.
  preparer="${HORIZON_PREPARE_BINARY:-}"
  if [ -n "$preparer" ]; then
    [ -f "$preparer" ] && [ -x "$preparer" ] || { echo "::error::HORIZON_PREPARE_BINARY is not a program"; exit 1; }
  elif [ "$persistent" = true ]; then
    $in_turn python3 tools/ci/preparation_step.py preparer-build "$RUNNER_TEMP/prepare-build.log" cargo build --release --locked -p horizon-prepare
  else
    $in_turn cargo build --release --locked -p horizon-prepare
  fi
  [ -n "$preparer" ] || preparer="${CARGO_TARGET_DIR:-target}/release/horizon-prepare"
  if python3 tools/ci/preparation_step.py resource-export "$RUNNER_TEMP/prepare.log" "$preparer" --root "$PWD"; then
    :
  else
    status=$?
    # Nothing of a failed preparation stays in .local/: the next job prepares again.
    LC_ALL=C comm -13 <(echo "$before") <(ls -1A .local | LC_ALL=C sort) |
      while read -r name; do rm -rf ".local/${name:?}"; done
    rm -rf "$prepared"
    exit "$status"
  fi
  for kind in sounds languages; do
    if python3 tools/ci/preparation_step.py copy-extras "$RUNNER_TEMP/prepare-$kind.log" \
      "$preparer" "$kind" --root "$PWD" --version-json "$version_json" \
      --assets-dir "$asset_store/assets" --output ".local/horizon-client/$version"; then
      :
    else
      status=$?
      LC_ALL=C comm -13 <(echo "$before") <(ls -1A .local | LC_ALL=C sort) |
        while read -r name; do rm -rf ".local/${name:?}"; done
      rm -rf "$prepared"
      exit "$status"
    fi
  done
  LC_ALL=C comm -13 <(echo "$before") <(ls -1A .local | LC_ALL=C sort) > "$RUNNER_TEMP/prepared-entries"
  while read -r name; do mv ".local/$name" "$prepared/$name"; done < "$RUNNER_TEMP/prepared-entries"
  if [ "$persistent" = true ]; then
    # Optional dispatch-only measurement of the preparer's output.
    if [ -n "${HORIZON_PREPARE_EXPORT_DIGEST:-}" ]; then
      python3 tools/prepare_output.py digest "$prepared/horizon-client/$version" > "$HORIZON_PREPARE_EXPORT_DIGEST" 2> "$RUNNER_TEMP/export-digest.log" || { echo "::error::export digest unavailable"; exit 1; }
    fi
    # Recover launcher-owned files left by an older trusted preparation without importing runtime output.
    python3 tools/ci/preparation_step.py seed-extras "$RUNNER_TEMP/seed-extras.log" python3 -m tools.ci.seed_prepared_extras "$source/horizon-client/$version" "$prepared/horizon-client/$version/"
  fi
  # The cache lock does not prevent edits to this checkout during a build.
  # A split preflight supplies its key because this copy has no Git history.
  if [ -z "${HORIZON_PREPARE_KEY:-}" ]; then
    if ! current_key=$(python3 tools/ci/prepare_key.py) || [ "$current_key" != "$key" ]; then
      echo "::error::preparation inputs changed or could not be verified; retry the preparation"
      rm -rf "$prepared"
      exit 1
    fi
  fi
  mv "$RUNNER_TEMP/prepared-entries" "$prepared/.entries"
  if [ "$persistent" != true ]; then echo "Prepared in $((SECONDS - started)) s: $(tr '\n' ' ' < "$prepared/.entries")"; fi
fi
# The game finds some data relative to its resources (<resources>/../../datagen): beside the prepared folders,
# the same neighbours as in the shared folder.
if [ "$persistent" = true ]; then
  for name in minecraft tools; do [ -e "$prepared/$name" ] || ln -sfn "$source/$name" "$prepared/$name"; done
else
  for entry in "$shared"/*; do
    name=$(basename "$entry")
    case "$name" in prepared|sounds|languages|*.log) continue ;; esac
    [ -e "$prepared/$name" ] || ln -sfn "$entry" "$prepared/$name"
  done
fi
while read -r name; do
  if [ -L ".local/$name" ] || [ ! -e ".local/$name" ]; then ln -sfn "$prepared/$name" ".local/$name"; else
    echo "::error::.local/$name is not a link to the prepared resources"; exit 1; fi
done < "$prepared/.entries"
touch "$prepared"
if [ "$persistent" = true ]; then
  echo "prepared in $((SECONDS - started)) s"
  # Written last, once the preparation is whole: the next job reuses this tree only if it still matches.
  file_digests "$prepared" > "$RUNNER_TEMP/prepared-files"
  sha256 < "$RUNNER_TEMP/prepared-files" | cut -c1-16 > "$prepared/.manifest"
  mv "$RUNNER_TEMP/prepared-files" "$prepared/.manifest-files"
  echo "prepared key $key manifest $(cat "$prepared/.manifest")"
  use_private_copy
  report_prepared
fi
# The four newest preparations stay.
# A persistent cache keeps old keys because another active job may still read them; the pool collects them.
if [ "$persistent" != true ]; then
  ls -1dt "$shared/prepared"/*/ 2>/dev/null | tail -n +5 | while read -r old; do rm -rf "$old"; done
fi
