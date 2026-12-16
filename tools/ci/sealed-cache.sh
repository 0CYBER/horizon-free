#!/usr/bin/env bash
# Game-derived folders sealed for a cache entry, and unsealed from one (.github/workflows/parity-hosted.yml).
#
#   VANILLA_DATA_PASSPHRASE=... bash tools/ci/sealed-cache.sh seal LABEL KEY ARCHIVE [--exclude PATH]... FOLDER...
#   VANILLA_DATA_PASSPHRASE=... bash tools/ci/sealed-cache.sh unseal LABEL PREFIX ARCHIVE [--exclude PATH]... STAGE
#
# A fork's pull request can restore the default branch's cache entries, and a branch's own copy of a workflow can
# name any key, so what is made from the vanilla data goes into a cache only as this archive:
# - a POSIX tar (nanosecond modification times: tools/parity_shim.py replays an oracle run only while its outputs
#   keep theirs), zstd, then the dataset's own encryption (openssl enc -aes-256-cbc -pbkdf2 -iter 600000 -md sha256,
#   the passphrase of horizon-rust/vanilla-data);
# - ARCHIVE.mac: the entry's cache KEY, then HMAC-SHA256 over a version, LABEL, KEY and the whole ciphertext, keyed by
#   PBKDF2 of the same passphrase with a salt of its own, so the two keys are independent. openssl enc has no
#   authenticated mode, and age reads a passphrase only from a terminal.
# unseal takes the KEY from ARCHIVE.mac only when it starts with PREFIX (the key this run computes, up to where it
# restores by prefix), and checks the tag before it decrypts anything: an entry someone without the passphrase wrote,
# one sealed under another LABEL, or one sealed for another key (an older dataset's under a newer key) is never
# decrypted. It then makes a single decrypt, decompress, validate-and-unpack pass into the private folder: a member
# is written only once it passes the checks below, and anything refused discards the whole private stage before it is
# moved to STAGE (a new, empty folder under RUNNER_TEMP, laid out as from /, which the workflow moves into place).
# Every member must be a folder, a regular file, or a hard link to a regular file listed before it by its exact name
# (Cargo links each binary in deps/ to the profile folder), each inside the two folders below and named once. Anything
# else is refused: an absolute or `..` name, a symbolic link of any kind, a device, pipe or other special file. No
# entry needs a symbolic link: sealing leaves them out, and what makes them (tools/ci/vanilla-data.sh,
# tools/parity.py's shim links) makes them again each run. So the stage never holds a symbolic link, and nothing in
# it can be followed out of the stage. After the pass the stage tree's names and sizes are re-checked against what the
# stream held before it is moved into place. Whatever fails (no tag, a wrong tag or key, a broken archive, a refused
# member) is a warning: the private stage is removed and the run goes on cold, never fails for it. Nothing in an
# archive is ever run.
#
# FOLDERs are absolute paths under the checkout or RUNNER_TEMP. An excluded PATH (a file or folder in them, such as
# the oracle shim's machine-local runtime memo) is never sealed, and unseal removes it from the stage should an
# entry hold it. The passphrase comes from this step's environment, is
# written to a private temporary file and unset at once, and that file goes before the script ends, whatever happens.
# The MAC key never reaches a command line: the runner's own Python derives it from the file. Only sizes, counts and
# seconds are printed, never a file name or the secret.
set -euo pipefail
umask 077
mode=${1:?seal or unseal}
label=${2:?label}
key=${3:?key or prefix}
archive=${4:?archive}
shift 4
excluded=()
while [ "${1-}" = --exclude ]; do
  excluded+=("$(realpath -m "${2:?--exclude needs a path}")")
  shift 2
done
[[ "$label" =~ ^[a-z][a-z0-9-]*$ ]] || { echo "::error::bad label"; exit 2; }
[[ "$key" =~ ^[A-Za-z0-9._+-]{1,512}$ ]] || { echo "::error::bad key"; exit 2; }
: "${VANILLA_DATA_PASSPHRASE:?}" "${GITHUB_WORKSPACE:?}" "${RUNNER_TEMP:?}"
workspace=$(realpath -m "$GITHUB_WORKSPACE")
temp=$(realpath -m "$RUNNER_TEMP")
allowed() { case "$1/" in "$workspace"/?*|"$temp"/?*) return 0 ;; *) return 1 ;; esac; }
for path in "${excluded[@]}"; do allowed "$path" || { echo "::error::an excluded path must be under the checkout or RUNNER_TEMP"; exit 2; }; done

work=$(mktemp -d "$temp/sealed-cache.XXXXXX")
# An entry may hold folders without write access: made writable first, so nothing of it is left behind.
cleanup() { chmod -R u+rwX "$work" 2> /dev/null || true; rm -rf "$work" 2> /dev/null || true; }
trap cleanup EXIT
printf '%s' "${VANILLA_DATA_PASSPHRASE//[$'\r\n']/}" > "$work/passphrase"
unset VANILLA_DATA_PASSPHRASE
cipher=(-aes-256-cbc -pbkdf2 -iter 600000 -md sha256 -pass "file:$work/passphrase")
started=$SECONDS

# mac seal FILE TAGS: write KEY and FILE's tag to TAGS. mac unseal FILE TAGS: exit 0 when TAGS names a key starting
# with PREFIX and holds FILE's tag under it (compared in constant time), 3 for another key, 1 for a wrong or missing
# tag. Isolated (-I) and run from the private folder: no module of the checkout or the current folder can stand in for
# hashlib or hmac.
mac() {
  (cd "$work" && /usr/bin/python3 -I - "$work/passphrase" "$label" "$key" "$@" <<'EOF'
import hashlib, hmac, re, sys
passphrase, label, key, mode, path, tags = sys.argv[1:]
if mode == "unseal":
    try:
        with open(tags, "rb") as file:
            stored, tag = (file.read(4096).decode("ascii").splitlines() + ["", ""])[:2]
    except (OSError, UnicodeDecodeError):
        sys.exit(1)
    if not re.fullmatch(r"[A-Za-z0-9._+-]{1,512}", stored) or not stored.startswith(key):
        sys.exit(3)
    key = stored
with open(passphrase, "rb") as file:
    secret = hashlib.pbkdf2_hmac("sha256", file.read(), b"horizon-rust/horizon sealed-cache MAC key v1", 600000)
mac = hmac.new(secret, b"horizon sealed-cache v2\0" + label.encode() + b"\0" + key.encode() + b"\0", "sha256")
with open(path, "rb") as file:
    for block in iter(lambda: file.read(1 << 20), b""):
        mac.update(block)
if mode == "seal":
    with open(tags, "w") as file:
        file.write(f"{key}\n{mac.hexdigest()}\n")
else:
    sys.exit(0 if hmac.compare_digest(tag.encode(), mac.hexdigest().encode()) else 1)
EOF
  )
}

# unpacking: read a tar on stdin, validating each member (see above) before writing it under the stage named by the
# first argument; exit 0 only when the whole stream unpacked and the stage tree matches it, 10 when a member may not
# be unpacked, 11 when it is not a complete tar. Files are created with O_EXCL|O_NOFOLLOW in a stage that starts empty
# and never gains a symbolic link, parents are lstat-checked as directories before use, and hard links are made only
# to a regular file already extracted under its exact archived name, so nothing can be written or linked outside the
# stage. The stage sits in the private folder: a refusal or breakage mid-stream leaves only that folder to discard,
# never anything in a real path. Folder modes and times are applied last (a folder's time would move as its contents
# arrive, and a read-only folder must still be fillable), deepest first. PAX mtimes are applied as written, to the
# nanosecond. Names stay inside: nothing is printed. The program is an argument: stdin is the tar.
read -r -d '' unpacking <<'EOF' || true
import os, posixpath, stat, sys, tarfile
stage, roots = sys.argv[1], sys.argv[2:]
def inside(name):
    return name == posixpath.normpath(name) and any(name == root or name.startswith(root + "/") for root in roots)
class Refused(Exception):
    pass
class Broken(Exception):
    pass
def mtime_ns(member):
    raw = (member.pax_headers or {}).get("mtime")
    if raw is not None:
        try:
            neg = raw.startswith("-")
            sec, dot, frac = raw.lstrip("+-").partition(".")
            ns = int(sec or "0") * 1000000000 + (int((frac + "000000000")[:9]) if dot else 0)
            return -ns if neg else ns
        except ValueError:
            pass
    return int(round(member.mtime * 1000000000))
umask = os.umask(0)
os.umask(umask)
def dest(name):
    return os.path.join(stage, *name.split("/")) if name else stage
def mode_of(member):
    return member.mode & 0o777 & ~umask
names, files, sizes = set(), {}, {}
dirs, implicit = [], set()
def ensure_parent(name):
    cur, rel = stage, ""
    for part in name.split("/")[:-1]:
        rel = part if not rel else rel + "/" + part
        cur = os.path.join(cur, part)
        if os.path.lexists(cur):
            if not stat.S_ISDIR(os.lstat(cur).st_mode):
                raise Refused
        else:
            os.mkdir(cur, 0o700)
            implicit.add(rel)
try:
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|", bufsize=1 << 20) as archive:
        for member in archive:
            name = member.name.rstrip("/") if member.isdir() else member.name
            if not name or not inside(name) or name in names:
                raise Refused
            names.add(name)
            if member.isdir():
                ensure_parent(name)
                path = dest(name)
                if os.path.lexists(path):
                    if name not in implicit or not stat.S_ISDIR(os.lstat(path).st_mode):
                        raise Refused
                    implicit.discard(name)
                else:
                    os.mkdir(path, 0o700)
                dirs.append((name, mode_of(member), mtime_ns(member)))
            elif member.islnk():
                if member.linkname not in files:
                    raise Refused
                ensure_parent(name)
                source = dest(member.linkname)
                if not stat.S_ISREG(os.lstat(source).st_mode):
                    raise Refused
                os.link(source, dest(name))
                sizes[name] = files[member.linkname]
            elif member.isreg() and not member.issparse():
                ensure_parent(name)
                flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)
                fd = os.open(dest(name), flags, 0o600)
                source = archive.extractfile(member)
                if source is None:
                    os.close(fd)
                    raise Broken
                total = 0
                with os.fdopen(fd, "wb") as out:
                    for block in iter(lambda: source.read(1 << 20), b""):
                        total += len(block)
                        out.write(block)
                if total != member.size:
                    raise Broken
                files[name] = member.size
                sizes[name] = member.size
                os.chmod(dest(name), mode_of(member))
                ns = mtime_ns(member)
                os.utime(dest(name), ns=(ns, ns))
            else:
                raise Refused
        # Read to the end: the padding after the end marker, left unread, would stop zstd with SIGPIPE.
        for _ in iter(lambda: sys.stdin.buffer.read(1 << 20), b""):
            pass
except Refused:
    sys.exit(10)
except (Broken, tarfile.TarError, EOFError, OSError, ValueError):
    sys.exit(11)
# Re-check the stage tree against the stream: the same file names and sizes, no other files, and only the folders the
# stream named or needed as their parents.
allowed_dirs = set(implicit)
for name in names:
    parts = name.split("/")
    allowed_dirs.update("/".join(parts[:i]) for i in range(1, len(parts)))
allowed_dirs.update(name for name, _, _ in dirs)
seen_files, seen_dirs = {}, set()
for root, dirnames, filenames in os.walk(stage):
    for entry in dirnames:
        path = os.path.join(root, entry)
        seen_dirs.add(os.path.relpath(path, stage).replace(os.sep, "/"))
        if os.path.islink(path):
            sys.exit(11)
    for entry in filenames:
        path = os.path.join(root, entry)
        info = os.lstat(path)
        if not stat.S_ISREG(info.st_mode):
            sys.exit(11)
        seen_files[os.path.relpath(path, stage).replace(os.sep, "/")] = info.st_size
if seen_files != sizes or seen_dirs != allowed_dirs:
    sys.exit(11)
# Deepest first, by name depth rather than header order: a restrictive ancestor mode must not lock out a child.
for name, mode, ns in sorted(dirs, key=lambda item: item[0].count("/"), reverse=True):
    os.chmod(dest(name), mode)
    os.utime(dest(name), ns=(ns, ns))
EOF
unpack() { (cd "$work" && /usr/bin/python3 -I -c "$unpacking" "$work/stage" "${workspace#/}" "${temp#/}"); }

case "$mode" in
  seal)
    members=()
    skipped=0
    for folder in "$@"; do
      # A folder given as a symbolic link would be archived under the name it leads to, and restored without the
      # name given: refused before it is resolved, and counted with the links left out. Every trailing slash goes
      # first, as one left makes -L follow the link.
      given=$folder
      while [[ "$given" == ?*/ ]]; do given=${given%/}; done
      if [ -L "$given" ]; then
        echo "::warning::a $label folder to seal is a symbolic link: left out"
        skipped=$((skipped + 1))
        continue
      fi
      folder=$(realpath -m "$folder")
      allowed "$folder" || { echo "::error::a sealed folder must be under the checkout or RUNNER_TEMP"; exit 2; }
      [ -d "$folder" ] && members+=("${folder#/}")
    done
    [ "${#members[@]}" -gt 0 ] || { echo "nothing to seal"; exit 0; }
    mkdir -p "$(dirname "$archive")"
    # Folders and regular files only, named relative to /, never followed; an excluded path is left out with
    # everything under it. Symbolic links and special files stay out (unseal would refuse them).
    pruned=()
    for path in "${excluded[@]}"; do pruned+=(-path "${path#/}" -o); done
    walk() { (cd / && find "${members[@]}" \( "${pruned[@]}" -false \) -prune -o "$@"); }
    walk \( -type d -o -type f \) -print0 > "$work/members"
    left=$(( $(walk ! -type d ! -type f -print | wc -l) + skipped ))
    tar -C / --format=posix --pax-option=delete=atime,delete=ctime --null --no-recursion -T "$work/members" -cf - |
      zstd -q -T0 -3 |
      openssl enc -e "${cipher[@]}" > "$work/archive"
    mac seal "$work/archive" "$work/archive.mac"
    mv "$work/archive" "$archive"
    mv "$work/archive.mac" "$archive.mac"
    echo "sealed ${#members[@]} folders, $(du -sk "${members[@]/#//}" | awk '{s+=$1} END {print s}') KiB," \
      "into $(( $(stat -c %s "$archive") / 1024 )) KiB in $((SECONDS - started)) s; left out $left links and" \
      "special files"
    ;;
  unseal)
    stage=$(realpath -m "${1:?stage}")
    case "$stage/" in "$temp"/?*) ;; *) echo "::error::the stage must be under RUNNER_TEMP"; exit 2 ;; esac
    [ ! -e "$stage" ] || { echo "::error::the stage already exists"; exit 2; }
    # Nothing reaches STAGE but a whole, checked unpacking (renamed there last): what a failure leaves is in the
    # private folder, which goes with it.
    discard() { echo "::warning::$label cache entry discarded ($1): this run starts without it"; exit 0; }
    if [ ! -f "$archive" ] || [ -L "$archive" ]; then echo "no $label cache entry"; exit 0; fi
    if [ ! -f "$archive.mac" ] || [ -L "$archive.mac" ]; then discard "no authentication tag"; fi
    status=0
    mac unseal "$archive" "$archive.mac" || status=$?
    [ "$status" -ne 3 ] || discard "it was sealed for another key"
    [ "$status" -eq 0 ] || discard "its authentication tag does not match"
    # One decrypt, one decompress: the validator unpacks into a new, empty private folder as it checks each member
    # (see unpacking), and the unpacking stops at the end marker with the rest (padding) read away, so zstd does not
    # end with SIGPIPE; nothing after the marker is unpacked. pipefail names the refusal: its 10 is the rightmost
    # failure, ahead of any SIGPIPE upstream, and any other failure is a decrypt, decompress or unpacking breakage.
    unpacked=$work/stage
    mkdir "$unpacked"
    status=0
    if openssl enc -d "${cipher[@]}" < "$archive" 2> /dev/null | zstd -dcq 2> /dev/null | unpack; then
      status=0
    else
      status=$?
    fi
    [ "$status" -ne 10 ] || discard "it holds a member that may not be unpacked"
    [ "$status" -eq 0 ] || discard "it did not unpack"
    for path in "${excluded[@]}"; do
      if [ -e "$unpacked$path" ] || [ -L "$unpacked$path" ]; then
        # Its archived mode may by now deny the write access removing it needs.
        if [ -d "${unpacked}$path" ] && [ ! -L "${unpacked}$path" ]; then
          chmod -R u+rwX "${unpacked:?}$path" || true
        fi
        rm -rf "${unpacked:?}$path"
        echo "::warning::the $label cache entry held an excluded path: removed before it is placed"
      fi
    done
    mkdir -p "$(dirname "$stage")"
    mv -T "$unpacked" "$stage"
    echo "unsealed $label: $(( $(stat -c %s "$archive") / 1024 )) KiB in $((SECONDS - started)) s"
    ;;
  *) echo "::error::seal or unseal"; exit 2 ;;
esac
