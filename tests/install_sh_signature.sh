#!/bin/bash
# PURPOSE: proves packaging/server/install.sh installs only what Horizon's signed releases list pins
# (docs/security.md, "Signed lists").
# WHY: the first install used to trust the SHA-256 GitHub publishes, and GitHub's API no longer answers.
# REFS: crates/horizon-release-sign/src/dist.rs (the envelope and payload format signed here).
# LOGS: prints one ok/FAIL line per case; exit 1 when any case fails.
# READS-BY: tests/test_install_sh_signature.py (unittest wrapper), by hand: bash tests/install_sh_signature.sh
# ENDS-WHEN: it ends by itself; leaves nothing outside its own mktemp folder.
# Needs OpenSSL 3 (to sign the throwaway lists); skips (exit 77) without it. curl is replaced by a fake that
# serves local files, so nothing touches the network.
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
openssl version | grep -Eq '^OpenSSL [3-9]\.' || { echo "skip: OpenSSL 3 needed"; exit 77; }
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
fails=0
SERVER=horizon-server-linux-x86_64.tar.gz
check() {  # name, expected exit (0 or 1), output grep (may be empty), then the case's exit and output files
  local name=$1 want=$2 pat=$3 rc=$4 out=$5
  local exit_ok=no
  if [ "$want" = 0 ]; then [ "$rc" = 0 ] && exit_ok=yes; else [ "$rc" != 0 ] && exit_ok=yes; fi
  if [ "$exit_ok" = yes ] && { [ -z "$pat" ] || grep -q -- "$pat" "$out"; }; then
    echo "ok   $name"
  else echo "FAIL $name (exit $rc, wanted $want, pattern '$pat')"; sed 's/^/     /' "$out"; fails=$((fails+1)); fi
}
sha() { sha256sum "$1" | cut -d' ' -f1; }
b64() { openssl base64 -A; }

# Keys: the release key install.sh is given, and one it doesn't trust.
for k in good other; do
  openssl genpkey -algorithm ed25519 -outform DER -out "$W/$k.key" 2>/dev/null
  openssl pkey -inform DER -in "$W/$k.key" -pubout -outform DER | tail -c 32 | b64 > "$W/$k.pub"
done

# An archive holding horizon-server that prints its tag, under hosts/<host>/<tag>/<file>.
archive() {  # host tag
  local d=$W/src/$2
  mkdir -p "$d/horizon-server-x" "$W/hosts/$1/$2"
  printf '#!/bin/sh\necho %s\n' "$2" > "$d/horizon-server-x/horizon-server"; chmod +x "$d/horizon-server-x/horizon-server"
  tar -czf "$W/hosts/$1/$2/$SERVER" -C "$d" horizon-server-x
}

# A releases payload as serde_json pretty-prints it (sorted keys), for tags given as "<tag>:<file>"; each file's
# pin is taken from the primary host's copy. REVERSED=yes writes every object's fields in reverse order.
payload() {  # tag:file ...
  local first=yes entry tag file path
  # A field this installer doesn't know, shaped like the tags: what it holds is never offered.
  printf '{\n  "archived": [\n    {\n      "files": [\n        {\n          "name": "%s",\n' "$SERVER"
  printf '          "sha256": "%064d",\n          "size": 1\n        }\n      ],\n      "tag": "nightly-2099-01-01-0000000"\n    }\n  ],\n' 0
  printf '  "bases": [\n    "https://one.test/{tag}/{file}",\n    "https://two.test/{tag}/{file}"\n  ],\n'
  printf '  "epoch": 1,\n  "format": %s,\n  "issued_at": "2026-12-07",\n' "${FORMAT:-2}"
  printf '  "links": {\n    "tags": {\n      "tag": "x"\n    }\n  },\n'
  printf '  "objects": {},\n  "role": "%s",\n  "seq": 3,\n  "tags": [\n' "${ROLE:-releases}"
  # A newer Nightly whose only file for this computer is in another array than "files": never offered.
  printf '    {\n      "extras": [\n        {\n          "name": "%s",\n          "sha256": "%064d",\n' "$SERVER" 0
  printf '          "size": 1\n        }\n      ],\n      "files": [],\n      "tag": "nightly-2099-02-02-1111111"\n    },\n'
  for entry in "$@"; do
    tag=${entry%%:*}; file=${entry#*:}; path=$W/hosts/one.test/$tag/$file
    [ "$first" = yes ] || printf '    },\n'; first=no
    local pin name size
    name="          \"name\": \"$file\""
    pin="          \"sha256\": \"$( [ -f "$path" ] && sha "$path" || printf '%064d' 0)\","
    # NOSHA=yes leaves the sha256 out; PAD adds to the size pinned.
    [ "${NOSHA:-}" != yes ] || pin=
    size="          \"size\": $(( $( [ -f "$path" ] && wc -c < "$path" | tr -d ' ' || echo 1) + ${PAD:-0} ))"
    if [ "${REVERSED:-}" = yes ]; then
      printf '    {\n      "title": "%s",\n      "tag": "%s",\n      "sums": "%064d",\n      "files": [\n        {\n%s,\n%s\n%s\n        }\n      ]\n' \
        "$tag" "$tag" 0 "$size" "$pin" "$name"
    else
      printf '    {\n      "files": [\n        {\n%s,\n%s\n%s\n        }\n      ],\n      "sums": "%064d",\n      "tag": "%s",\n      "title": "%s"\n' \
        "$name" "$pin" "$size" 0 "$tag" "$tag"
    fi
  done
  printf '    }\n  ]\n}'
}

# The envelope of a payload file, signed with each key named (prefix: the signed kind).
envelope() {  # payload-file out-file kind key...
  local p=$1 out=$2 kind=$3; shift 3
  { printf 'horizon dist v2 %s\n' "$kind"; cat "$p"; } > "$W/message"
  printf '{\n  "payload": "%s",\n  "signatures": [' "$(b64 < "$p")" > "$out"
  local sep=
  for k in "$@"; do
    openssl pkeyutl -sign -rawin -inkey "$W/$k.key" -keyform DER -in "$W/message" -out "$W/sig"
    printf '%s\n    "%s"' "$sep" "$(b64 < "$W/sig")" >> "$out"; sep=,
  done
  printf '\n  ]\n}\n' >> "$out"
}

# The fake curl: https://<host>/<tag>/<file> is hosts/<host>/<tag>/<file>.
mkdir -p "$W/fake"
cat > "$W/fake/curl" <<'CURL'
#!/bin/sh
out=; url=
while [ $# -gt 0 ]; do case "$1" in -o|--max-filesize|--proto|--proto-redir) [ "$1" = -o ] && out=$2; shift 2 ;; -*) shift ;; *) url=$1; shift ;; esac; done
echo "$url" >> "$HOSTS/../asked"
src=$HOSTS/${url#https://}
[ -f "$src" ] || exit 22
if [ -n "$out" ]; then cp "$src" "$out"; else cat "$src"; fi
CURL
chmod +x "$W/fake/curl"
# The fake uname: install.sh picks the Linux x86-64 archive, the one these releases hold, on any machine.
printf '#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo Linux ;; esac\n' > "$W/fake/uname"; chmod +x "$W/fake/uname"
# Tools install.sh may use, without openssl (the "no OpenSSL" case).
mkdir "$W/nossl"
for t in sh bash cat awk sed grep cut head find mkdir mktemp rm mv ln chmod cp basename dirname tar gzip sha256sum ls uname printf; do
  p=$(command -v "$t") && ln -s "$p" "$W/nossl/$t"
done
mkdir "$W/ssl"; ln -s "$(command -v openssl)" "$W/ssl/openssl"
P=$W/ssl:/usr/bin:/bin
sed -e "s|^RELEASE_KEYS=.*|RELEASE_KEYS=\"$(cat "$W/good.pub")\"|"   -e 's|^DIST=.*|DIST="https://one.test/{tag}/{file}"|' "$root/packaging/server/install.sh" > "$W/install.sh"
grep -q "$(cat "$W/good.pub")" "$W/install.sh" || { echo "FAIL could not set the test key"; exit 1; }

run() {  # name, path-dir, ...install args: a fresh install from the hosts as they are
  local d=$W/case/$1 p=$2; shift 2
  rm -rf "$d"; mkdir -p "$d"
  rm -f "$W/asked"; HOSTS=$W/hosts PATH="$W/fake:$p" HOME="$W/home" sh "$W/install.sh" --dir "$d/inst" --bin "$d/bin" "$@" > "$d/out" 2>&1
  echo $? > "$d/rc"
}
verdict() { check "$2" "$3" "$4" "$(cat "$W/case/$1/rc")" "$W/case/$1/out"; }
installed() {  # case: the tag the installed horizon-server prints, or nothing
  [ -x "$W/case/$1/inst/current/horizon-server" ] && "$W/case/$1/inst/current/horizon-server"
}
publish() {  # payload-maker args... : signs the list with the good key onto the primary host
  payload "$@" > "$W/payload"; envelope "$W/payload" "$W/hosts/one.test/dist/releases.json" releases good
}
mkdir -p "$W/home" "$W/hosts/one.test/dist"

OLD=nightly-2026-12-05-0123456; NEW=nightly-2026-12-06-89abcde; LATER=nightly-2026-12-06-fedcba9; MAC=nightly-2026-12-07-aaaaaaa
for t in v0.2.97 $OLD $NEW $LATER; do archive one.test "$t"; done
# A later-dated tag that isn't a Nightly ("preview-" is as long as "nightly-") is never the newest Nightly.
archive one.test preview-2099-01-01-0000000
publish v0.2.97:$SERVER $OLD:$SERVER $NEW:$SERVER $LATER:$SERVER $MAC:horizon-macos-arm64.zip "sdk-0123:$SERVER" \
  preview-2099-01-01-0000000:$SERVER

# 1. The newest listed Nightly for this computer: of one day's two the later, never a newer one for another
# computer, never an SDK or a release tag.
run newest "$P"; verdict newest "the newest listed Nightly installs" 0 "Release list signature OK"
[ "$(installed newest)" = "$LATER" ] || { echo "FAIL installed $(installed newest), not $LATER"; fails=$((fails+1)); }
run nightly "$P" --version nightly; verdict nightly "--version nightly is the newest listed" 0 "Downloading Horizon $LATER "

# 2. A listed tag by name; an unlisted one is refused.
run listed "$P" --version $OLD; verdict listed "a listed older Nightly installs by name" 0 "Downloading Horizon $OLD "
[ "$(installed listed)" = "$OLD" ] || { echo "FAIL $OLD not installed"; fails=$((fails+1)); }
run unlisted "$P" --version nightly-2026-11-01-1111111; verdict unlisted "an unlisted tag is refused" 1 "isn't in Horizon's releases list"
run url "$P" --version 'v1/../x'; verdict url "a version that isn't a tag is refused" 1 "isn't a release tag"
run dots "$P" --version ..; verdict dots "a version starting with a dot is refused" 1 "isn't a release tag"

# 2b. The wrappers run the release however odd the install folder's name.
odd="$W/case/odd/it's \$HOME \`x\`"
run quoted "$P" --dir "$odd"; verdict quoted "an install folder with quotes and \$ installs" 0 "Downloading Horizon $LATER "
[ "$("$W/case/quoted/bin/horizon-server")" = "$LATER" ] || { echo "FAIL the wrapper didn't run the release in $odd"; fails=$((fails+1)); }

# 3. The same list with its fields in another order reads the same.
REVERSED=yes publish $OLD:$SERVER $LATER:$SERVER
run order "$P"; verdict order "field order doesn't matter" 0 "Downloading Horizon $LATER "
[ "$(installed order)" = "$LATER" ] || { echo "FAIL reversed fields installed $(installed order)"; fails=$((fails+1)); }

# 4. A large list (a payload line of hundreds of KB) still decodes and verifies.
many=; for i in $(seq 1 3000); do many="$many v9.$i.0:$SERVER"; done
# shellcheck disable=SC2086
publish $many $OLD:$SERVER
run large "$P"; verdict large "a 3000-tag list installs" 0 "Downloading Horizon $OLD "

# 5. Tampering: a payload changed after signing, a key install.sh doesn't trust, the registry's prefix.
payload $OLD:$SERVER > "$W/payload"; envelope "$W/payload" "$W/signed" releases good
p64=$(b64 < "$W/payload"); payload $LATER:$SERVER > "$W/payload2"
sed "s|$p64|$(b64 < "$W/payload2")|" "$W/signed" > "$W/hosts/one.test/dist/releases.json"
run tampered "$P"; verdict tampered "a payload changed after signing is refused" 1 "isn't signed by a Horizon release key"
envelope "$W/payload" "$W/hosts/one.test/dist/releases.json" releases other
run wrongkey "$P"; verdict wrongkey "a list signed by another key is refused" 1 "isn't signed by a Horizon release key"
envelope "$W/payload" "$W/hosts/one.test/dist/releases.json" registry good
run prefix "$P"; verdict prefix "a signature for another kind of list is refused" 1 "isn't signed by a Horizon release key"
envelope "$W/payload" "$W/hosts/one.test/dist/releases.json" releases other good
run twosigs "$P"; verdict twosigs "one trusted signature among others is enough" 0 "Downloading Horizon $OLD "
# The signed header must say what the list is: format 2, for releases.
FORMAT=1 publish $OLD:$SERVER
run format "$P"; verdict format "a signed list of another format is refused" 1 "isn't a format 2 releases list"
ROLE=registry publish $OLD:$SERVER
run role "$P"; verdict role "a signed list for another role is refused" 1 "isn't a format 2 releases list"
# A list past 4 MiB is cut off by the file-size limit, whatever curl's own limit does.
publish $OLD:$SERVER
head -c 4300000 /dev/zero | tr '\0' ' ' >> "$W/hosts/one.test/dist/releases.json"
run huge "$P"; verdict huge "a list larger than 4 MiB is refused" 1 "larger than 4 MiB"
# Past 4 MiB but within the limit's last 512-byte block: only the length check refuses it.
publish $OLD:$SERVER
head -c $((4194304 + 100 - $(wc -c < "$W/hosts/one.test/dist/releases.json"))) /dev/zero | tr '\0' ' ' >> "$W/hosts/one.test/dist/releases.json"
run justover "$P"; verdict justover "a list a few bytes past 4 MiB is refused" 1 "larger than 4 MiB"
# A file-size limit that can't be set (under a lower hard limit, bash counting KiB) stops the download before curl runs.
publish $OLD:$SERVER
( ulimit -f 4000; run nolimit "$P" ); verdict nolimit "no file-size limit: nothing fetched" 1 "could not download"
[ ! -e "$W/asked" ] || { echo "FAIL curl ran without its file-size limit"; fails=$((fails+1)); }
for c in tampered wrongkey prefix format role huge justover nolimit; do
  [ -z "$(installed $c)" ] || { echo "FAIL $c installed something"; fails=$((fails+1)); }
done

# 6. The archive: a wrong copy on the first host is passed over for the second's; wrong everywhere is refused.
publish $NEW:$SERVER
mkdir -p "$W/hosts/two.test/$NEW"; cp "$W/hosts/one.test/$NEW/$SERVER" "$W/hosts/two.test/$NEW/"
# The same size as the pinned archive, so only its SHA-256 tells it apart.
printf 'x' | dd of="$W/hosts/one.test/$NEW/$SERVER" bs=1 conv=notrunc 2>/dev/null
run fallback "$P"; verdict fallback "a wrong copy is passed over for the next host's" 0 "Downloading Horizon $NEW "
[ "$(installed fallback)" = "$NEW" ] || { echo "FAIL the second host's copy wasn't installed"; fails=$((fails+1)); }
printf 'x' >> "$W/hosts/two.test/$NEW/$SERVER"
run badarchive "$P"; verdict badarchive "an archive that matches no pin is refused" 1 "doesn't match its SHA-256"
[ -z "$(installed badarchive)" ] || { echo "FAIL a tampered archive was installed"; fails=$((fails+1)); }

# 6b. A file the list gives no SHA-256, at a size no copy has: nothing is unpacked, though every copy is whole.
NOSHA=yes PAD=10 publish $OLD:$SERVER
run nosha "$P" --version $OLD; verdict nosha "a file the list gives no SHA-256 is refused" 1 "no SHA-256"
[ -z "$(installed nosha)" ] || { echo "FAIL a file with no SHA-256 was installed"; fails=$((fails+1)); }
PAD=10 publish $OLD:$SERVER
run shortcopy "$P" --version $OLD; verdict shortcopy "a copy shorter than the pinned size is refused" 1 "doesn't match its SHA-256"
[ -z "$(installed shortcopy)" ] || { echo "FAIL a copy of the wrong size was installed"; fails=$((fails+1)); }

# 6c. --archive installs an archive you have, unchecked, but its version must still be a tag.
cp "$W/hosts/one.test/$OLD/$SERVER" "$W/mine.tar.gz"
run archtag "$P" --archive "$W/mine.tar.gz" --version '../escape'; verdict archtag "--archive with a version that isn't a tag is refused" 1 "isn't a release tag"
[ ! -e "$W/case/archtag/inst/escape" ] || { echo "FAIL --archive wrote outside releases/"; fails=$((fails+1)); }
run archive "$P" --archive "$W/mine.tar.gz" --version mybuild; verdict archive "--archive installs an archive you have" 0 ""
[ "$(installed archive)" = "$OLD" ] || { echo "FAIL --archive didn't install mine.tar.gz"; fails=$((fails+1)); }
# 6d. An empty version is no tag either: refused in the same folder, and the release installed there stays.
d=$W/case/archive
HOSTS=$W/hosts PATH="$W/fake:$P" HOME="$W/home" sh "$W/install.sh" --dir "$d/inst" --bin "$d/bin" \
  --archive "$W/mine.tar.gz" --version '' > "$d/out-empty" 2>&1
check "--archive with an empty version is refused" 1 "isn't a release tag" $? "$d/out-empty"
[ -d "$d/inst/releases/mybuild" ] || { echo "FAIL an empty version removed the installed releases"; fails=$((fails+1)); }

# 7. Without OpenSSL 3 nothing is installed: none at all, OpenSSL 1.1, LibreSSL (macOS).
publish $OLD:$SERVER
run nossl "$W/nossl"; verdict nossl "no OpenSSL: refused" 1 "OpenSSL 3 is needed"
[ ! -e "$W/asked" ] || { echo "FAIL fetched before refusing without OpenSSL"; fails=$((fails+1)); }
for v in "OpenSSL 1.1.1w  11 Sep 2023" "LibreSSL 3.3.6"; do
  mkdir -p "$W/old-bin"; printf '#!/bin/sh\necho "%s"\n' "$v" > "$W/old-bin/openssl"; chmod +x "$W/old-bin/openssl"
  run old "$W/old-bin:$W/nossl"; verdict old "${v%% *}: refused" 1 "OpenSSL 3 is needed"
  [ ! -e "$W/asked" ] || { echo "FAIL fetched before refusing without OpenSSL 3"; fails=$((fails+1)); }
  [ -z "$(installed old)" ] || { echo "FAIL installed without OpenSSL 3"; fails=$((fails+1)); }
done

echo "$fails case(s) failed"; [ "$fails" = 0 ]
