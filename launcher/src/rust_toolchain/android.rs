//! The toolchain on Android. Rust has no compiler that runs on Android itself, so this is the one
//! for Linux with musl: Android's kernel runs it, given musl's loader. The app brings that loader
//! and what a link against Android's libraries needs (`TOOLS`), and Rust brings its own linker.
//!
//! `bin/rustc` and `bin/cargo` are shell scripts that start the real programs, so the rest of the
//! launcher runs them as on any other system.
use super::{Host, VERSION};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The folder of musl's loader, Android's link stubs and `libhorizon_thread_keys.so`, set by the
/// app (tools/prebuilt_android writes it into the mod kit).
#[cfg(not(target_os = "android"))]
const TOOLS: &str = "HORIZON_ANDROID_BUILD_TOOLS";

pub(super) const AARCH64: Host = Host {
    target: "aarch64-linux-android",
    components: &[
        (
            "rustc@aarch64-unknown-linux-musl",
            "2f2e614d586b711913a39e7423d1cc2b58ff136da5e5c2de5eeda1b14864eeca",
            196536216,
        ),
        (
            "cargo@aarch64-unknown-linux-musl",
            "cd14d5ddfe977c769f0446efb825133e76b611f3af2d2f8ee084ebff5ad4f314",
            17508035,
        ),
        // What build scripts and macros link, as they run in or beside the compiler.
        (
            "rust-std@aarch64-unknown-linux-musl",
            "5202b22bf78e62f95304f6dfafd7e3e10ac839fb808e01cd12d66bbb99e7c1b8",
            47862952,
        ),
        (
            "rust-std",
            "87169d994b3f58fb55186293e6b0afe8d0b0c8e2008f62c7ec4276e6f2226142",
            46481927,
        ),
    ],
    c_toolchain: None,
};

pub(super) const X86_64: Host = Host {
    target: "x86_64-linux-android",
    components: &[
        (
            "rustc@x86_64-unknown-linux-musl",
            "97e78bf9efd2896f176b15c9d380c9cb19479926693e320b0650a141e68e161f",
            169567861,
        ),
        (
            "cargo@x86_64-unknown-linux-musl",
            "7ca474ad63165c5366ed3847c71aa0cdb60ba597f553bb415cd396c92023c8a5",
            17679926,
        ),
        (
            "rust-std@x86_64-unknown-linux-musl",
            "89703fc52323fad35169fcf649e56844b7dd62bf9dd9a4113bbcd96865690e36",
            69907703,
        ),
        (
            "rust-std",
            "f5fc0d2bc1ee9632421e414fb5171cd48ed239ecec6d87e5fc46a4e4b7796c82",
            46649505,
        ),
    ],
    c_toolchain: None,
};

/// The archive of a component: `name@target` is one for another target than the host's.
pub(super) fn archive(name: &str, host: &Host) -> String {
    let (name, target) = name.split_once('@').unwrap_or((name, host.target));
    format!("{name}-{VERSION}-{target}.tar.gz")
}

/// Finishes an unpacked toolchain in `dir`: the app's tools and the programs' scripts. They find
/// everything from their own place, as the folder is renamed once it is whole.
pub(super) fn finish(dir: &Path, host: &Host) -> Result<(), String> {
    #[cfg(target_os = "android")]
    let tools = crate::android::kit()?.join("tools");
    #[cfg(not(target_os = "android"))]
    let tools = std::env::var_os(TOOLS)
        .map(std::path::PathBuf::from)
        .ok_or_else(|| format!("{TOOLS} is not set: the app names its build tools there"))?;
    let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
    crate::backend::copy_dir(&tools, &dir.join("android"))
        .map_err(|e| format!("{}: {e}", tools.display()))?;
    let arch = host.target.split('-').next().unwrap_or_default();
    for program in ["rustc", "cargo"] {
        let path = dir.join("bin").join(program);
        fs::rename(&path, path.with_extension("musl")).map_err(failed)?;
        let own = if program == "rustc" { RUSTC } else { CARGO };
        script(&path, &format!("{START}{own}").replace("ARCH", arch)).map_err(failed)?;
    }
    script(&dir.join("bin/link"), &LINK.replace("ARCH", arch)).map_err(failed)
}

fn script(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.set_permissions(fs::Permissions::from_mode(0o755))
}

/// The library path is the loader's argument and stays out of the environment: Android's shell runs
/// these scripts, and would load the link stub of its own libc from there.
const START: &str = r#"#!/system/bin/sh
bin=${0%/*}
root=${bin%/*}
unset LD_LIBRARY_PATH LD_PRELOAD
"#;

/// A macro is a library, which musl's target makes only without its usual static libc.
const RUSTC: &str = r#"case " $* " in
    *" --crate-type proc-macro "* | *" --crate-type=proc-macro "*) set -- "$@" -C target-feature=-crt-static ;;
esac
exec "$root/android/ld-musl-ARCH.so.1" --library-path "$root/lib:$root/android" "$bin/rustc.musl" --sysroot "$root" \
    -C "linker=$bin/link" -C linker-flavor=ld.lld "$@"
"#;

/// Android keeps its certificates one to a file; cargo reads them from one.
const CARGO: &str = r#"if [ -z "$CARGO_HTTP_CAINFO" ]; then
    export CARGO_HTTP_CAINFO="$root/android/certificates.pem"
    [ -s "$CARGO_HTTP_CAINFO" ] || cat /apex/com.android.conscrypt/cacerts/* \
        /system/etc/security/cacerts/* > "$CARGO_HTTP_CAINFO" 2> /dev/null
fi
exec "$root/android/ld-musl-ARCH.so.1" --library-path "$root/lib:$root/android" "$bin/cargo.musl" "$@"
"#;

/// Rust's linker, started as `cc` would start it: its options come as they are for `cc` too
/// (`-Wl,…`), and libraries for Android need its start files and compiler runtime.
const LINK: &str = r#"#!/system/bin/sh
bin=${0%/*}
root=${bin%/*}
tools="$root/android"
unset LD_LIBRARY_PATH LD_PRELOAD
android=
shared=
# rustc names lld's flavor first, where it has to stay.
[ "$1" = -flavor ] && shift 2
for arg; do
    case "$arg" in
        */rustlib/ARCH-linux-android/*) android=1 ;;
        -shared) shared=1 ;;
    esac
done
count=$#
for arg; do
    case "$arg" in
        -Wl,*)
            rest=${arg#-Wl,}
            while :; do
                set -- "$@" "${rest%%,*}"
                case "$rest" in
                    *,*) rest=${rest#*,} ;;
                    *) break ;;
                esac
            done ;;
        *) set -- "$@" "$arg" ;;
    esac
done
shift "$count"
if [ -n "$android" ]; then
    set -- -z max-page-size=16384 "$tools/crtbegin_so.o" --no-as-needed \
        "$tools/libhorizon_thread_keys.so" --as-needed -L "$tools" "$@" \
        "$tools/libclang_rt.builtins-ARCH-android.a" -lc "$tools/crtend_so.o"
elif [ -n "$shared" ]; then
    # A macro takes musl from the compiler that loads it. A program has it inside, from Rust's own.
    set -- -L "$tools/musl" "$@"
fi
exec "$tools/ld-musl-ARCH.so.1" --library-path "$root/lib:$tools" "$root/lib/rustlib/ARCH-unknown-linux-musl/bin/rust-lld" \
    -flavor gnu "$@"
"#;

/// A proxy on this phone for cargo, which can't look a host's address up: musl reads the name
/// servers from a file that Android doesn't have. It takes connections to those hosts alone, as any
/// app here could ask it, and passes them on as they are: cargo still checks the certificates.
#[cfg(any(target_os = "android", test))]
pub(super) fn relay() -> Option<String> {
    use std::net::{Ipv4Addr, TcpListener};
    static PORT: std::sync::OnceLock<Option<u16>> = std::sync::OnceLock::new();
    let port = (*PORT.get_or_init(|| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        std::thread::spawn(move || {
            // Cargo opens a few at once; any app here can knock as well.
            let open = std::sync::Arc::new(());
            for asked in listener.incoming().flatten() {
                if std::sync::Arc::strong_count(&open) > CONNECTIONS {
                    continue;
                }
                let open = open.clone();
                // One that the system has no thread for is dropped, which closes it.
                let _ = std::thread::Builder::new().spawn(move || {
                    let _open = open;
                    tunnel(asked)
                });
            }
        });
        Some(port)
    }))?;
    Some(format!("http://127.0.0.1:{port}"))
}

/// How many connections the relay passes on at once.
#[cfg(any(target_os = "android", test))]
const CONNECTIONS: usize = 64;

#[cfg(any(target_os = "android", test))]
fn tunnel(mut asked: std::net::TcpStream) -> std::io::Result<()> {
    use std::io::{copy, BufReader, Read};
    use std::net::{Shutdown, TcpStream};
    use std::time::{Duration, Instant};
    asked.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut from_cargo = BufReader::new(asked.try_clone()?);
    let (mut head, began) = (Vec::new(), Instant::now());
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 << 10 || began.elapsed() > Duration::from_secs(30) {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let mut byte = [0];
        from_cargo.read_exact(&mut byte)?;
        head.extend(byte);
    }
    let head = String::from_utf8_lossy(&head);
    let target = head
        .strip_prefix("CONNECT ")
        .and_then(|rest| rest.split(' ').next())
        .and_then(|target| target.strip_suffix(":443"))
        .filter(|host| horizon_addresses::CARGO_HOSTS.contains(host));
    let Some(host) = target else {
        return asked.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n");
    };
    let mut server = match TcpStream::connect((host, 443)) {
        Ok(server) => server,
        Err(_) => return asked.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n"),
    };
    asked.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
    asked.set_read_timeout(None)?;
    let mut to_server = server.try_clone()?;
    std::thread::spawn(move || {
        let _ = copy(&mut from_cargo, &mut to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    copy(&mut server, &mut asked)?;
    asked.shutdown(Shutdown::Write)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    #[test]
    fn the_relay_takes_connections_to_cargos_hosts_alone() {
        let address = super::relay().expect("a port");
        let mut asked =
            std::net::TcpStream::connect(address.trim_start_matches("http://")).expect("listens");
        asked
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com\r\n\r\n")
            .expect("sent");
        let mut answer = String::new();
        asked.read_to_string(&mut answer).expect("answered");
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    }
}
