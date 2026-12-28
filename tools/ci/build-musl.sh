#!/bin/sh
# Called inside rust:alpine3.22 by game-build.yml, without release credentials.
set -eu

apk add --no-cache build-base cmake pkgconf linux-headers alsa-lib-dev eudev-dev python3 git bash jemalloc
git config --global --add safe.directory /work
# Match the shared release/SDK pin, not the image's bundled Rust or the moving stable channel.
bash tools/ci/rustup_install.sh --profile minimal --component llvm-tools
export RUSTUP_TOOLCHAIN="$(cat tools/ci/rust-version)"

# Parallel rustc spends much of this build in musl's allocator. Preload jemalloc for
# compiler invocations only. The packaged programs and their startup checks never preload it.
test -r /usr/lib/libjemalloc.so.2
compiler=$(mktemp)
trap 'rm -f "$compiler"' EXIT
cat > "$compiler" <<'EOF'
#!/bin/sh
exec env LD_PRELOAD=/usr/lib/libjemalloc.so.2 "$@"
EOF
chmod +x "$compiler"

# Static musl cannot dlopen the graphics/window libraries. Keep audio and controllers,
# and link against Alpine's native libraries rather than Ubuntu's glibc libraries.
export RUSTFLAGS='-C target-feature=-crt-static'
target=x86_64-unknown-linux-musl
bin="target/$target/release"
RUSTC_WRAPPER="$compiler" cargo build --release --locked --target "$target" \
  -p horizon-official --bin horizon-official -p horizon-ctl --bin horizon-ctl \
  -p horizon-prepare --bin horizon-prepare -p horizon-server --bin horizon-server
# The official game (horizon-client's with Horizon's own parts, docs/layers.md) is what players
# get, under the game's name.
cp -f "$bin/horizon-official" "$bin/horizon-client"
cp wasm-std/horizon-wasm-std.wasm "$bin/horizon-wasm-std.wasm"

set -- "$bin/horizon-client" "$bin/horizon-ctl" "$bin/horizon-prepare" "$bin/horizon-server"
python3 tools/check_imports.py --musl "$@"
python3 tools/check_cpu_baseline.py "$@"

# Even --help must never touch real player data.
export HORIZON_HOME="$(mktemp -d)"
export HORIZON_LAUNCHER_HOME="$(mktemp -d)"
export XDG_DATA_HOME="$(mktemp -d)"
export XDG_CONFIG_HOME="$(mktemp -d)"
export HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_NO_AUDIO=1
"$bin/horizon-client" --help > "$HORIZON_HOME/client-help"
grep -q -- '--resources' "$HORIZON_HOME/client-help"
"$bin/horizon-ctl" --help > /dev/null
"$bin/horizon-prepare" --help > "$HORIZON_HOME/prepare-help"
grep -q -- '--minecraft-dir' "$HORIZON_HOME/prepare-help"
for binary in horizon-prepare horizon-server; do
  test "$("$bin/$binary" --version)" = "$binary $HORIZON_VERSION"
done

RUSTC_WRAPPER="$compiler" cargo run --locked --target "$target" -p xtask -- package \
  "$bin/horizon-client" dist/horizon-linux-musl-x86_64
tar -C dist -czf dist/horizon-linux-musl-x86_64.tar.gz horizon-linux-musl-x86_64
