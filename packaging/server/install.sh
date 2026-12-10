#!/bin/sh
# Installs horizon-server (docs/server.md) on Linux or macOS: the newest Horizon Nightly for this computer that
# Horizon's signed releases list offers (docs/security.md, "Signed lists"), downloaded from the hosts the list names
# and checked against the SHA-256 it pins. The list must carry a signature by a Horizon release key, checked with
# OpenSSL 3; without it nothing is installed. On Linux that is the server build (horizon-server-linux-x86_64.tar.gz),
# which needs neither ALSA nor udev.
#
#   curl -fsSL https://raw.githubusercontent.com/horizon-rust/horizon/main/packaging/server/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --version nightly-2026-12-06-11cd443 --dir /opt/horizon --bin /usr/local/bin
#   sh install.sh --archive horizon-server-linux-x86_64.tar.gz --version mybuild   (an archive you have, unchecked)
#
# It needs curl, tar or unzip, sha256sum or shasum, and OpenSSL 3 (macOS's LibreSSL can't check Ed25519:
# `brew install openssl@3`); it never asks for sudo (pick folders you can write).
# Releases go to <dir>/releases/<version>, <dir>/current points at the one in use, and <bin>/horizon-server
# runs it. The game files you prepare from your own Minecraft stay in <dir>/game-files across updates.
# Nothing of Mojang's is downloaded.
set -eu

VERSION=latest
# Where the releases list is fetched: copy of horizon_addresses::DIST_BASES[0].
DIST="https://dl.playhorizon.dev/{tag}/{file}"
DIR="${XDG_DATA_HOME:-$HOME/.local/share}/horizon"
BIN="$HOME/.local/bin"
ARCHIVE=
# The keys that sign Horizon's releases list, base64, space-separated: copy of
# packaging/server/releases-list-keys.txt, the roles' `releases` keys (keep them in step).
RELEASE_KEYS="m++JJAsVOqwwVfOArWR4yvwctB7mxJbeapvFs2ZcUfw="

die() { echo "horizon install: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) [ $# -ge 2 ] || die "--version needs a tag"; VERSION=$2; shift 2 ;;
    --dir) [ $# -ge 2 ] || die "--dir needs a folder"; DIR=$2; shift 2 ;;
    --bin) [ $# -ge 2 ] || die "--bin needs a folder"; BIN=$2; shift 2 ;;
    --archive) [ $# -ge 2 ] || die "--archive needs a file"; ARCHIVE=$2; shift 2 ;;
    -h|--help) sed -n '2,16p' "$0" 2>/dev/null || true; exit 0 ;;
    *) die "unknown option $1" ;;
  esac
done

# The archives to look for, in order: on Linux the server build, else (releases before it) the full game.
MACHINE=$(uname -m)
# A shell under Rosetta 2 says x86_64 on Apple Silicon: the native build runs faster there.
[ "$(uname -s)" = Darwin ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ] && MACHINE=arm64
case "$(uname -s)-$MACHINE" in
  Linux-x86_64) ASSETS="horizon-server-linux-x86_64.tar.gz horizon-linux-x86_64.tar.gz" ;;
  Darwin-arm64) ASSETS=horizon-macos-arm64.zip ;;
  # Intel Macs: the Nightlies built since #1161.
  Darwin-x86_64) ASSETS=horizon-macos-x64.zip ;;
  *) die "no Horizon release for $(uname -s) $(uname -m) yet: build it from source (docs/server.md)" ;;
esac

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
if [ -n "$ARCHIVE" ]; then
  # An archive already here (a build of your own, or one fetched by hand): checking it is up to you. Its version
  # still names the release folder, so it must be a tag.
  [ -f "$ARCHIVE" ] || die "no archive $ARCHIVE"
  if [ "$VERSION" = latest ]; then TAG=local; else TAG=$VERSION; fi
  case "$TAG" in ''|.*|*[!A-Za-z0-9._@+-]*) die "$TAG isn't a release tag" ;; esac
  ASSET=$(basename "$ARCHIVE")
  cp "$ARCHIVE" "$TMP/$ASSET"
else
  command -v curl >/dev/null || die "curl is needed"
  if command -v sha256sum >/dev/null; then SHA="sha256sum"
  elif command -v shasum >/dev/null; then SHA="shasum -a 256"
  else die "sha256sum or shasum is needed"; fi
  openssl version 2>/dev/null | grep -Eq '^OpenSSL ([3-9]|[1-9][0-9])\.' || die "OpenSSL 3 is needed to check Horizon's signature, and nothing installs unchecked. On macOS: brew install openssl@3, then run this with PATH=\"\$(brew --prefix openssl@3)/bin:\$PATH\""
  case "$VERSION" in .*|*[!A-Za-z0-9._@+-]*) die "$VERSION isn't a release tag" ;; esac

  # The list is one envelope: a base64 payload and base64 Ed25519 signatures, each over
  # "horizon dist v2 releases\n" + the payload, as horizon-release-sign make-list and sign-list write them.
  # Each download runs under a file-size limit (in 512-byte blocks), which stops it whatever curl's version;
  # curl never runs when the limit can't be set.
  ( ulimit -S -f $((4194304 / 512 + 1)) && exec curl -fsSL --proto =https --proto-redir =https --max-filesize 4194304 \
    -o "$TMP/list" "$(printf '%s' "$DIST" | sed 's/{tag}/dist/; s/{file}/releases.json/')" ) 2>/dev/null \
    && [ "$(wc -c < "$TMP/list" | tr -d ' ')" -le 4194304 ] \
    || die "could not download Horizon's releases list (or it is larger than 4 MiB)"
  sed -n 's/^  "payload": "\([A-Za-z0-9+/=]*\)",*$/\1/p' "$TMP/list" | openssl base64 -d -A > "$TMP/payload" 2>/dev/null || true
  { printf 'horizon dist v2 releases\n'; cat "$TMP/payload"; } > "$TMP/message"
  SIGNED=
  for KEY in $RELEASE_KEYS; do
    # The raw 32-byte key in an Ed25519 SubjectPublicKeyInfo, the form OpenSSL reads.
    { printf '\060\052\060\005\006\003\053\145\160\003\041\000'; printf '%s' "$KEY" | openssl base64 -d -A; } > "$TMP/key.der"
    for LINE in $(sed -n 's/^    "\([A-Za-z0-9+/=]*\)",*$/\1/p' "$TMP/list"); do
      printf '%s' "$LINE" | openssl base64 -d -A > "$TMP/signature" 2>/dev/null || continue
      if openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$TMP/key.der" -in "$TMP/message" -sigfile "$TMP/signature" >/dev/null 2>&1; then SIGNED=yes; fi
    done
  done
  [ -n "$SIGNED" ] || die "Horizon's releases list isn't signed by a Horizon release key: not installed. The download may have been tampered with; please report it on Discord or GitHub."
  grep -Eq '^  "format": 2,?$' "$TMP/payload" && grep -Eq '^  "role": "releases",?$' "$TMP/payload" \
    || die "Horizon's releases list isn't a format 2 releases list: not installed"

  # The payload's offered files, one "<tag> <file> <sha256> <size>" line each, read from the pretty-printed JSON by
  # indentation, so the order of the fields doesn't matter. Only what a tag's "files" hold is offered.
  awk 'function val(l) { sub(/^[^:]*: "/, "", l); sub(/".*/, "", l); return l }
    /^  "/ { top = $0; sub(/^  "/, "", top); sub(/".*/, "", top) }
    top != "tags" { next }
    /^    {/ { tag = ""; n = 0; files = 0 }
    /^      "tag": "/ { tag = val($0) }
    /^      "files": \[$/ { files = 1 }
    /^      \]/ { files = 0 }
    /^    }/ { for (i = 1; i <= n; i++) print tag, f[i] }
    !files { next }
    /^        {/ { name = ""; sha = ""; size = "" }
    /^          "name": "/ { name = val($0) }
    /^          "sha256": "/ { sha = val($0) }
    /^          "size": / { size = $2; sub(/,$/, "", size) }
    /^        }/ { f[++n] = name " " sha " " size }' "$TMP/payload" > "$TMP/files"
  BASES=$(sed -n '/^  "bases": \[/,/^  \]/s/^    "\(https:[^"]*\)",*$/\1/p' "$TMP/payload")
  # The newest Nightly with an archive for this computer (of one day's, the later listed); the moving `nightly`
  # tag is never listed.
  case "$VERSION" in
    latest|nightly) TAG=$(awk -v assets=" $ASSETS " 'index(assets, " " $2 " ") && $1 ~ /^nightly-[0-9-]+-[0-9a-f]+$/ && substr($1, 9, 10) >= best { best = substr($1, 9, 10); tag = $1 } END { print tag }' "$TMP/files") ;;
    *) TAG=$VERSION ;;
  esac
  [ -n "$TAG" ] || die "Horizon's releases list offers no Nightly for this computer"
  case "$TAG" in ''|.*|*[!A-Za-z0-9._@+-]*) die "the list names a tag that isn't one: $TAG" ;; esac
  EXPECT=
  for ASSET in $ASSETS; do
    LINE=$(awk -v t="$TAG" -v a="$ASSET" '$1 == t && $2 == a { print $3, $4; exit }' "$TMP/files")
    [ -z "$LINE" ] || break
  done
  [ -n "$LINE" ] || die "$TAG isn't in Horizon's releases list for this computer: only listed builds install (--archive takes one you have)"
  EXPECT=${LINE% *}; SIZE=${LINE#* }
  # Only a copy matching the pinned SHA-256 and size is unpacked: both must be there, well formed, first.
  case "$EXPECT" in *[!0-9a-f]*|'') EXPECT= ;; esac
  case "$SIZE" in *[!0-9]*|'') SIZE= ;; esac
  [ ${#EXPECT} -eq 64 ] && [ -n "$SIZE" ] && [ ${#SIZE} -le 15 ] || die "Horizon's releases list gives $ASSET no SHA-256 and size: not installed"

  echo "Release list signature OK (Horizon release key)."
  echo "Downloading Horizon $TAG ($ASSET)..."
  GOT=
  VERIFIED=
  for BASE in $BASES; do
    URL=$(printf '%s' "$BASE" | sed "s|{tag}|$TAG|; s|{file}|$ASSET|")
    ( ulimit -S -f $((SIZE / 512 + 1)) && exec curl -fL --proto =https --proto-redir =https --max-filesize "$SIZE" \
      --progress-bar -o "$TMP/$ASSET" "$URL" ) || continue
    [ "$(wc -c < "$TMP/$ASSET" | tr -d ' ')" = "$SIZE" ] || continue
    GOT=$($SHA "$TMP/$ASSET" | cut -d' ' -f1)
    if [ "$GOT" = "$EXPECT" ]; then VERIFIED=yes; break; fi
  done
  [ "$VERIFIED" = yes ] || die "$ASSET doesn't match its SHA-256 (got ${GOT:-nothing}, expected $EXPECT): not installed"
fi

mkdir -p "$TMP/x"
case "$ASSET" in
  *.tar.gz) tar -xzf "$TMP/$ASSET" -C "$TMP/x" ;;
  *.zip) command -v unzip >/dev/null || die "unzip is needed"; unzip -q "$TMP/$ASSET" -d "$TMP/x" ;;
esac
SOURCE=$(dirname "$(find "$TMP/x" -name horizon-server -type f | head -n 1)")
[ -x "$SOURCE/horizon-server" ] || die "$ASSET holds no horizon-server (a release from before it existed?)"

RELEASE="$DIR/releases/$TAG"
mkdir -p "$DIR/releases" "$DIR/game-files/horizon-client" "$BIN"
rm -rf "$RELEASE"
mv "$SOURCE" "$RELEASE"
# Prepared game files live outside the release, so updates and rollbacks keep them.
mkdir -p "$RELEASE/.local"
ln -sfn "$DIR/game-files/horizon-client" "$RELEASE/.local/horizon-client"
ln -sfn "$RELEASE" "$DIR/current"
# Small launchers rather than links: the programs find their release folder from where they run. The folder is
# written single-quoted, so nothing in its name is expanded when they run.
QUOTED=$(printf '%s' "$DIR" | sed "s/'/'\\\\''/g")
for tool in horizon-server horizon-prepare; do
  printf '#!/bin/sh\nexec %s "$@"\n' "'$QUOTED/current/$tool'" > "$BIN/$tool"
  chmod +x "$BIN/$tool"
done

echo "Installed Horizon $TAG in $RELEASE; horizon-server and horizon-prepare are in $BIN."
# The full game (releases before the server build) links ALSA and udev; minimal Linux images often lack them.
if [ "$(uname -s)" = Linux ] && [ ! -e "$RELEASE/horizon-engine" ] && command -v ldd >/dev/null; then
  MISSING=$(ldd "$RELEASE/horizon-client" 2>/dev/null | awk '/not found/ { printf "%s ", $1 }')
  if [ -n "$MISSING" ]; then
    echo "The game needs libraries this system doesn't have: $MISSING"
    echo "Install them before starting a server:"
    echo "  Debian, Ubuntu: sudo apt install libasound2 libudev1   (Ubuntu 24.04 and later: libasound2t64)"
    echo "  Fedora, RHEL: sudo dnf install alsa-lib systemd-libs"
    echo "  Arch: sudo pacman -S alsa-lib systemd-libs"
    echo "  NixOS: enable programs.nix-ld with alsa-lib and udev in its libraries"
  fi
fi
case ":$PATH:" in
  *":$BIN:"*) ;;
  *) echo "Add $BIN to your PATH, for example: echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.profile" ;;
esac
if [ -z "$(ls -A "$DIR/game-files/horizon-client" 2>/dev/null)" ]; then
  echo "Next, prepare the game files from your own Minecraft 26.3 (it needs Java 25 and the game installed once"
  echo "by the official launcher; see docs/server.md):"
  echo "  horizon-prepare --prepare --server-jar /path/to/server.jar"
fi
echo "Then set up a server: mkdir my-server && cd my-server && horizon-server init"
