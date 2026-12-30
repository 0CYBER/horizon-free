//! A portable Rust toolchain of the launcher's own, for native mods (docs/modding/src/how-to/native-mods.md), which
//! compile the game. levzzz5154 (2026-10-27): players combine many native mods per build, so they
//! build on their own computer, and the launcher brings the compiler.
//!
//! It downloads only the official Rust components a build needs (`rustc`, `cargo`, `rust-std`, and
//! on Windows `rust-mingw`) from static.rust-lang.org (or the mirror `RUSTUP_DIST_SERVER` names),
//! each pinned by its SHA-256 below, and unpacks them into the launcher's data folder. No rustup or
//! player-installed compiler is used.
//! Windows also gets a pinned C/link toolchain: WinLibs for x64 and LLVM-MinGW for ARM64.
use crate::backend;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod android;

/// The Rust release native mods build with: the one pin CI builds the game with and wasm mods
/// build with (`tools/ci/rust-version`; horizon-mixins needs 1.95 or newer). Bumping it also
/// updates [`DIST_DATE`] and each platform's component checksums below.
pub const VERSION: &str = include_str!("../../tools/ci/rust-version").trim_ascii();
const DIST_SERVER: &str = "https://static.rust-lang.org";
const DIST_DATE: &str = "2026-10-15";

/// The base of Rust's `dist/<date>` tree: the official server, or the mirror named by
/// `RUSTUP_DIST_SERVER` (as rustup uses). Every archive is still checked against its pinned
/// SHA-256 and byte length, so a mirror can only serve the pinned bytes.
fn dist_base() -> String {
    dist_base_from(std::env::var("RUSTUP_DIST_SERVER").ok().as_deref())
}

fn dist_base_from(server: Option<&str>) -> String {
    let server = server
        .map(str::trim)
        .map(|server| server.trim_end_matches('/'))
        .filter(|server| !server.is_empty())
        .unwrap_or(DIST_SERVER);
    format!("{server}/dist/{DIST_DATE}")
}

/// One platform's components: (name, SHA-256, compressed bytes) of `<name>-<VERSION>-<target>.tar.gz`.
#[derive(Debug, PartialEq)]
pub struct Host {
    pub target: &'static str,
    components: &'static [(&'static str, &'static str, u64)],
    /// The C and link toolchain it brings besides Rust's components.
    c_toolchain: Option<&'static CToolchain>,
}

/// A Windows C/link toolchain archive, pinned by its SHA-256 and byte length.
#[derive(Debug, PartialEq)]
pub struct CToolchain {
    pub version: &'static str,
    url: &'static str,
    sha256: &'static str,
    bytes: u64,
    directory: &'static str,
    kind: CToolchainKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CToolchainKind {
    WinLibs,
    LlvmMingw,
}

/// WinLibs' build of GCC and binutils on MinGW-w64 (MSVCRT, the C runtime `rust-mingw` links
/// against; POSIX threads; SEH), the release's `mingw64/` folder without its documentation.
pub const MINGW: CToolchain = CToolchain {
    version: "GCC 16.2.0, MinGW-w64 14.0.0 (WinLibs r3)",
    url: "https://github.com/brechtsanders/winlibs_mingw/releases/download/16.2.0posix-23.1.3-14.0.0-msvcrt-r3/winlibs-x86_64-posix-seh-gcc-16.2.0-mingw-w64msvcrt-14.0.0-r3.zip",
    sha256: "62af32ea58acdea1318ea5dd8eb7017eaee694dd40b269d52a59c769dcfefb82",
    bytes: 277203392,
    directory: MINGW_DIR,
    kind: CToolchainKind::WinLibs,
};

/// LLVM-MinGW 20261104, with UCRT and native ARM64 host tools. It targets ARM64 Windows using
/// LLVM's GNU-compatible ABI; it is not an MSVC object/library toolchain.
pub const LLVM_MINGW: CToolchain = CToolchain {
    version: "LLVM-MinGW 23.1.5 (20261104, UCRT)",
    url: "https://github.com/mstorsjo/llvm-mingw/releases/download/20261104/llvm-mingw-20261104-ucrt-aarch64.zip",
    sha256: "7d7f8387a8706639b0b47a629d6e23f8b3ef9acce67e9832b8cd4c5bb2816eab",
    bytes: 186164073,
    directory: LLVM_MINGW_DIR,
    kind: CToolchainKind::LlvmMingw,
};
/// Where MinGW-w64 goes in the toolchain, as the zip names it.
const MINGW_DIR: &str = "mingw64";
const LLVM_MINGW_DIR: &str = "llvm-mingw";

/// The import libraries the game links on Windows x64 (SDL3 names them) that `rust-mingw` doesn't
/// ship, by the name `-l` takes. WinLibs has them, but rustc ignores a gcc inside its own sysroot
/// and links with `rust-mingw`'s gcc and libraries only (#30175). `tools/prebuilt_game.py smoke`
/// links the game with this same list, so a library missing here fails the SDK's build.
const IMPORT_LIBRARIES: &str = include_str!("rust_toolchain/import-libraries.txt");

pub const WINDOWS_X64_TARGET: &str = "x86_64-pc-windows-gnu";
pub const WINDOWS_ARM64_TARGET: &str = "aarch64-pc-windows-gnullvm";
pub const WINDOWS_X64_MACHINE: u16 = 0x8664;
pub const WINDOWS_ARM64_MACHINE: u16 = 0xaa64;

const HOSTS: &[Host] = &[
    Host {
        target: "aarch64-apple-darwin",
        components: &[
            (
                "rustc",
                "cc998c1dc8df006106472357aa87838b2da3f7b25446b98a94cfd58796cb0610",
                85305190,
            ),
            (
                "cargo",
                "b5cc7634f919949c3e5e131123f813416dc47f6b809a5371d12f1f593595ae13",
                13082476,
            ),
            (
                "rust-std",
                "c124006d63885ba1029aca49efd59e93be6b2b171c379318ff94a00ef5eba664",
                48506029,
            ),
        ],
        c_toolchain: None,
    },
    // Intel Macs (#1161): the same system linker (Command Line Tools) as Apple Silicon.
    Host {
        target: "x86_64-apple-darwin",
        components: &[
            (
                "rustc",
                "dad7c1300549bc846e1f02652fa11d131b86cdbb8288d64da5f62b4504d62a8f",
                104855037,
            ),
            (
                "cargo",
                "ed05dab7a703d1b4c6fa5cec8e99272cb1c3902a323986c80e0bc57915c85ddd",
                13439668,
            ),
            (
                "rust-std",
                "5cc4606fdd6c9226be51f59a333942cc8a203e74f7da38d47aaaf44b986bfe3c",
                48891033,
            ),
        ],
        c_toolchain: None,
    },
    Host {
        target: "x86_64-unknown-linux-gnu",
        components: &[
            (
                "rustc",
                "85e7c0e6f21636f714e2a42966011364a6cc56b6548126d32144d6ba90904966",
                141445153,
            ),
            (
                "cargo",
                "47babc028247e26577f8a1bf390b11f447ad9b7ab93f5c9a0dda078935fc149b",
                14520879,
            ),
            (
                "rust-std",
                "d1290c05994a59c029e562cb75be1bddc6fb11a4c501e1b7b0f61d119c6cbb12",
                50361623,
            ),
        ],
        c_toolchain: None,
    },
    Host {
        target: WINDOWS_X64_TARGET,
        components: &[
            (
                "rustc",
                "43b17e9a9134ea72562bfbb23728a830f671ea9be1db6a72597a8d240e986b35",
                161274138,
            ),
            (
                "cargo",
                "57e54617be4420dbb967ca8293f5ace7168104ac12efa9dc7c5c3bda112f8b36",
                18659998,
            ),
            (
                "rust-std",
                "6546651238a3ac092b763511be524ca6eda6103e5d47342416923be1b3ce837c",
                44957351,
            ),
            (
                "rust-mingw",
                "30263d7bb4fd0bf63a153afe36d7fc102f929a7d42781651c6b3a03a414ba428",
                9594887,
            ),
        ],
        c_toolchain: Some(&MINGW),
    },
    Host {
        target: WINDOWS_ARM64_TARGET,
        components: &[
            (
                "rustc",
                "261a6bff00129905f97e07db33aaecb994d22ab40efef2b6b1e27b8cc37231a8",
                140086017,
            ),
            (
                "cargo",
                "a678122654b6ca4240997cec6ab6e3c91fa0e79466939c06b079c8a717efc6aa",
                14008619,
            ),
            (
                "rust-std",
                "a492480db6ba615c70a10c8c146012d04276122cd57d00aef225764e0791968f",
                45343615,
            ),
            (
                "rust-mingw",
                "69fe700a14751b7b5a191bab92a9620e4deb4095f232873476033d1a6a5d8cd7",
                870178,
            ),
        ],
        c_toolchain: Some(&LLVM_MINGW),
    },
];

impl Host {
    /// Exact compressed bytes downloaded for this pinned compiler and its linker.
    pub fn download_bytes(&self) -> u64 {
        self.components
            .iter()
            .map(|(_, _, bytes)| bytes)
            .sum::<u64>()
            + self.c_toolchain.map_or(0, |compiler| compiler.bytes)
    }
}

/// This computer's host, if the launcher ships a toolchain for it.
fn host_for(os: &str, arch: &str) -> Option<&'static Host> {
    let target = match (os, arch) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "x86_64") => WINDOWS_X64_TARGET,
        ("windows", "aarch64") => WINDOWS_ARM64_TARGET,
        #[cfg(unix)]
        ("android", "aarch64") => return Some(&android::AARCH64),
        #[cfg(unix)]
        ("android", "x86_64") => return Some(&android::X86_64),
        _ => return None,
    };
    HOSTS.iter().find(|h| h.target == target)
}

/// Every supported host, shared by cache-name parsing and cross-platform command tests.
pub(crate) fn hosts() -> &'static [Host] {
    HOSTS
}

pub fn host() -> Option<&'static Host> {
    host_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// The Rust target for an installed Windows game's PE machine type.
pub fn windows_target_for_machine(machine: u16) -> Option<&'static str> {
    match machine {
        WINDOWS_X64_MACHINE => Some(WINDOWS_X64_TARGET),
        WINDOWS_ARM64_MACHINE => Some(WINDOWS_ARM64_TARGET),
        _ => None,
    }
}

/// Native-mod builds are supported when the selected game's architecture matches the launcher.
pub fn windows_target_for_host(host_target: &str, machine: u16) -> Option<&'static str> {
    let target = windows_target_for_machine(machine)?;
    (target == host_target).then_some(target)
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// An unpacked toolchain.
#[derive(Clone, Debug, PartialEq)]
pub struct Toolchain {
    pub dir: PathBuf,
    pub(crate) host: &'static Host,
}

impl Toolchain {
    pub fn cargo(&self) -> PathBuf {
        self.dir.join("bin").join(exe("cargo"))
    }

    pub fn rustc(&self) -> PathBuf {
        self.dir.join("bin").join(exe("rustc"))
    }

    /// Where Rust's own libraries for this computer are: the standard library a dynamically
    /// linked program loads (the prebuilt game's).
    pub fn target_libdir(&self) -> Option<PathBuf> {
        Some(
            self.dir
                .join("lib")
                .join("rustlib")
                .join(self.host.target)
                .join("lib"),
        )
    }

    /// MinGW-w64's programs (gcc, as, dlltool), when the toolchain brings it (Windows).
    pub fn mingw_bin(&self) -> PathBuf {
        self.host
            .c_toolchain
            .map_or_else(|| self.dir.join(MINGW_DIR), |c| self.dir.join(c.directory))
            .join("bin")
    }

    fn compiler_available(&self) -> bool {
        let Some(compiler) = self.host.c_toolchain else {
            return true;
        };
        match compiler.kind {
            CToolchainKind::WinLibs => self.mingw_bin().join(exe("gcc")).is_file(),
            CToolchainKind::LlvmMingw => [
                exe("aarch64-w64-mingw32-clang"),
                exe("aarch64-w64-mingw32-clang++"),
                exe("llvm-ar"),
                exe("llvm-ranlib"),
                exe("llvm-dlltool"),
                // winresource defaults to an unprefixed x64 `windres` on a native ARM64 host.
                // Give it the target-specific resource compiler and archive tool too.
                exe("aarch64-w64-mingw32-ar"),
                exe("aarch64-w64-mingw32-windres"),
            ]
            .iter()
            .all(|program| self.mingw_bin().join(program).is_file()),
        }
    }

    /// Links `libLLVM.dylib` into the target's library folder on macOS so that tools like
    /// `rust-objcopy` (which have an `@rpath` of `@loader_path/../lib`) can resolve it (#16038).
    /// On Windows x64 it links WinLibs' [`IMPORT_LIBRARIES`] beside `rust-mingw`'s.
    pub(crate) fn ensure_tool_links(&self) -> Result<(), String> {
        if self.host.target == WINDOWS_X64_TARGET {
            return self.link_import_libraries();
        }
        if !self.host.target.ends_with("-apple-darwin") {
            return Ok(());
        }
        let dylib = self.dir.join("lib").join("libLLVM.dylib");
        if !dylib.is_file() {
            return Ok(());
        }
        let target_lib = self
            .dir
            .join("lib")
            .join("rustlib")
            .join(self.host.target)
            .join("lib");
        let link = target_lib.join("libLLVM.dylib");
        if link.is_file() {
            return Ok(());
        }
        fs::create_dir_all(&target_lib).map_err(|e| format!("{}: {e}", target_lib.display()))?;
        let _ = fs::remove_file(&link);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(Path::new("../../../libLLVM.dylib"), &link)
                .map_err(|e| format!("{} → ../../../libLLVM.dylib: {e}", link.display()))?;
        }
        #[cfg(not(unix))]
        {
            fs::hard_link(&dylib, &link)
                .or_else(|_| fs::copy(&dylib, &link).map(|_| ()))
                .map_err(|e| format!("{} → {}: {e}", link.display(), dylib.display()))?;
        }
        Ok(())
    }

    /// Puts the [`IMPORT_LIBRARIES`] into the folder rustc searches for `rust-mingw`'s own, so
    /// every link finds them, whichever route or crate asks. Only these files: WinLibs' folder
    /// also holds another C runtime's start files and libgcc.
    fn link_import_libraries(&self) -> Result<(), String> {
        let from = self.dir.join(MINGW_DIR).join("x86_64-w64-mingw32/lib");
        let to = self
            .dir
            .join("lib/rustlib")
            .join(self.host.target)
            .join("lib/self-contained");
        for name in IMPORT_LIBRARIES.lines() {
            let file = format!("lib{name}.a");
            let (library, link) = (from.join(&file), to.join(&file));
            if link.is_file() {
                continue;
            }
            let failed = |e| format!("{} → {}: {e}", library.display(), link.display());
            fs::create_dir_all(&to).map_err(failed)?;
            if fs::hard_link(&library, &link).is_err() {
                // Copied aside, then renamed: a build never sees half a library.
                let partial = to.join(format!(".{file}.{}.partial", std::process::id()));
                fs::copy(&library, &partial)
                    .and_then(|_| fs::rename(&partial, &link))
                    .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// `program` (this toolchain's cargo, or a tool built with it) set up to use only this
    /// toolchain: its rustc, its C/link tools where it has them, the launcher's Cargo home, and none of
    /// the player's rustup, compiler-wrapper or compiler-flag settings ([`scrubbed`]). On Windows it
    /// opens no console window: cargo is a console program, and the launcher has none to share, so
    /// each build showed an empty one for as long as it ran (#4770).
    pub fn command(&self, program: &Path) -> Command {
        self.command_through(program, crate::proxy::for_programs())
    }

    /// [`Toolchain::command`], its downloads going through `proxy`, the launcher's setting: Cargo
    /// fetches the crates and horizon-mixins itself and doesn't read the launcher's settings, so the
    /// Settings page's proxy is handed to it (#16718). Without one it reads `HTTPS_PROXY` from the
    /// environment, as the launcher does.
    fn command_through(&self, program: &Path, proxy: Option<String>) -> Command {
        let mut cmd = crate::process::command(program);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mingw = self.host.c_toolchain.map(|_| self.mingw_bin());
        let paths = std::iter::once(self.dir.join("bin"))
            .chain(mingw)
            .chain(std::env::split_paths(&path));
        if let Some(root) = outside_configs() {
            cmd.current_dir(root);
        }
        cmd.env("PATH", std::env::join_paths(paths).unwrap_or(path))
            .env("RUSTC", self.rustc())
            .env("CARGO_HOME", cargo_home());
        // gcc, as, ld — and `cargo install`'s build — put scratch files in the temp dir,
        // which has to be a path they can open too: the build's own, never the player's
        // (#5189: a Cyrillic user name makes the player's unreadable by MinGW-w64).
        let tmp = backend::build_dir().join("tmp");
        if fs::create_dir_all(&tmp).is_ok() {
            cmd.env("TMPDIR", &tmp).env("TMP", &tmp).env("TEMP", &tmp);
        }
        // MinGW-w64's windres starts gcc through the command processor `ComSpec` names (#16889).
        if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir"));
            if let Some(shell) =
                command_processor(std::env::var_os("ComSpec").as_deref(), root.as_deref())
            {
                cmd.env("ComSpec", shell);
            }
        }
        for name in SCRUBBED {
            cmd.env_remove(name);
        }
        for (name, _) in std::env::vars_os() {
            if name.to_str().is_some_and(scrubbed) {
                cmd.env_remove(name);
            }
        }
        #[cfg(target_os = "android")]
        let proxy = proxy.or_else(android::relay);
        if let Some(proxy) = proxy {
            cmd.env("CARGO_HTTP_PROXY", proxy);
            if let Some(cert) = crate::proxy::cert_for_programs() {
                cmd.env("CARGO_HTTP_CAINFO", cert);
            }
        }
        // These are the launcher's own settings, so add them after removing the player's Cargo
        // target overrides. The ARM64 target's linker is LLVM-MinGW's Clang driver; Rust and cc
        // must both see tools from this managed toolchain.
        if self.host.target == WINDOWS_ARM64_TARGET {
            let bin = self.mingw_bin();
            let cc = bin.join(exe("aarch64-w64-mingw32-clang"));
            let cxx = bin.join(exe("aarch64-w64-mingw32-clang++"));
            let ar = bin.join(exe("llvm-ar"));
            let ranlib = bin.join(exe("llvm-ranlib"));
            let resource_ar = bin.join(exe("aarch64-w64-mingw32-ar"));
            let windres = bin.join(exe("aarch64-w64-mingw32-windres"));
            cmd.env("CC_aarch64_pc_windows_gnullvm", &cc)
                .env("CXX_aarch64_pc_windows_gnullvm", &cxx)
                .env("AR_aarch64_pc_windows_gnullvm", &ar)
                .env("RANLIB_aarch64_pc_windows_gnullvm", &ranlib)
                .env("AR", resource_ar)
                .env("WINDRES", windres)
                .env("CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_LINKER", cc);
        }
        cmd
    }

    /// Adds the ARM64-specific Rust flags Cargo needs for Windows imports and a self-contained
    /// unwind runtime. A Cargo config value keeps paths with spaces intact.
    pub fn configure_cargo(&self, cmd: &mut Command) {
        if self.host.target != WINDOWS_ARM64_TARGET {
            return;
        }
        let dlltool = self.mingw_bin().join(exe("llvm-dlltool"));
        let rustflags = toml::Value::Array(vec![
            toml::Value::String("-C".into()),
            // Windows doesn't ship LLVM-MinGW's libunwind.dll. On this target, crt-static also
            // makes Rust use the static unwinder so the built game has no extra runtime DLL.
            toml::Value::String("target-feature=+crt-static".into()),
            toml::Value::String("-C".into()),
            toml::Value::String(format!("dlltool={}", dlltool.display())),
        ]);
        cmd.arg("--config").arg(format!(
            "target.{WINDOWS_ARM64_TARGET}.rustflags={rustflags}"
        ));
    }

    /// `rustc --version`, once the toolchain answers.
    pub fn version(&self) -> Result<String, String> {
        let out = self
            .command(&self.rustc())
            .arg("--version")
            .output()
            .map_err(|e| format!("Rust {VERSION} doesn't start: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "Rust {VERSION} doesn't start: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

/// Windows' own command processor for a build, when the `ComSpec` it would inherit names no file
/// (#16889); `None` leaves the build the player's. MinGW-w64's windres runs gcc, its preprocessor,
/// through MSVCRT's `popen`, which starts the program `ComSpec` names. Without the variable it
/// looks for `cmd.exe` in `PATH`'s folders; with one that names no file it finds nothing, and the
/// game's icon step ended the build: "windres: can't popen `gcc -E …': No error".
fn command_processor(comspec: Option<&OsStr>, system_root: Option<&OsStr>) -> Option<PathBuf> {
    if comspec.is_some_and(|shell| Path::new(shell).is_file()) {
        return None;
    }
    let shell = Path::new(system_root?).join("System32").join("cmd.exe");
    shell.is_file().then_some(shell)
}

/// Whether the player's environment variable `name` stays out of a build: it would pick another
/// Rust or wrap it (rustup, `RUSTC_WRAPPER`), or change the compiler's flags (`RUSTFLAGS`, a
/// profile, incremental, the build's target or linker: `CARGO_BUILD_*` but the jobs,
/// `CARGO_TARGET_*`),
/// so the build would differ from the release's and recompile everything after any change.
pub fn scrubbed(name: &str) -> bool {
    const PREFIXES: [&str; 3] = ["CARGO_PROFILE_", "CARGO_BUILD_", "CARGO_TARGET_"];
    // Windows' variable names ignore case.
    let name = name.to_ascii_uppercase();
    // The number of jobs changes no flag: a player may still limit it.
    if name == "CARGO_BUILD_JOBS" {
        return false;
    }
    SCRUBBED.contains(&name.as_str()) || PREFIXES.iter().any(|p| name.starts_with(p))
}

/// `ioprio_set`'s "which" for one process.
#[cfg(target_os = "linux")]
const IOPRIO_WHO_PROCESS: libc::c_long = 1;
/// The best-effort I/O class (2) at its lowest level (7), as `ioprio_set` takes it.
#[cfg(target_os = "linux")]
const LOW_IO: libc::c_long = (2 << 13) | 7;

/// Runs `cmd` (a build) below the player's own programs, so the desktop and a game in play stay
/// smooth while it compiles; with the computer otherwise idle it still gets every core. Unix: nice
/// 19, and on Linux the lowest best-effort I/O level (not the idle class, which gets the disk only
/// when nothing else uses it, so a game streaming chunks could stall a build);
/// Windows: below-normal priority, keeping [`crate::process::hide_console`]'s no-console flag
/// (`creation_flags` sets the whole value, so this sets both).
pub fn low_priority(cmd: &mut Command) -> &mut Command {
    // On Android the player waits for the build with nothing else open, and a low priority would
    // keep it to the slowest cores.
    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: between fork and exec the closure only makes two system calls, which are
        // async-signal-safe, on the child itself; a failure (not allowed) leaves the priority.
        unsafe {
            cmd.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS, 0, 19);
                #[cfg(target_os = "linux")]
                {
                    libc::syscall(
                        libc::SYS_ioprio_set,
                        IOPRIO_WHO_PROCESS,
                        0 as libc::c_long,
                        LOW_IO,
                    );
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(crate::process::CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    cmd
}

const SCRUBBED: [&str; 8] = [
    "RUSTUP_TOOLCHAIN",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_ENCODED_RUSTDOCFLAGS",
    "CARGO_INCREMENTAL",
];

/// Where commands run so that no player's Cargo configuration reaches them: the filesystem root
/// above the launcher's data (`/` on Unix, whatever mount the data is on; the drive's root on
/// Windows). Cargo reads `.cargo/config.toml` in the folder it starts in and in
/// every folder above it, so from a folder under the player's home it would read
/// `~/.cargo/config.toml` even with another `CARGO_HOME`: its `[profile]`, `[build]` and
/// `[target]` settings (rustflags, linker, incremental) beat both the workspace's profile and
/// the environment, and no command-line switch turns that search off. A build names its workspace
/// with `--manifest-path` instead.
pub fn outside_configs() -> Option<PathBuf> {
    let data = backend::build_dir();
    data.ancestors()
        .last()
        .filter(|root| root.has_root())
        .map(Path::to_path_buf)
}

/// Where toolchains live: `<build dir>/rust/` ([`backend::build_dir`] — a path the tools can
/// read, which the data folder's isn't on Windows with a non-ASCII user name, #5189).
pub fn root() -> PathBuf {
    backend::build_dir().join("rust")
}

/// The Cargo home of native builds (downloaded crates, horizon-mixins), never the player's own:
/// `<build dir>/cargo`, unless files there can't take the times Cargo unpacks some crates with
/// ([`takes_cargo_times`], which only Windows refuses): then [`moved_cargo_home`], when there is one.
pub fn cargo_home() -> PathBuf {
    let build = backend::build_dir();
    if !cfg!(windows) || takes_cargo_times(&build) {
        return build.join("cargo");
    }
    moved_cargo_home().unwrap_or_else(|| build.join("cargo"))
}

/// Where native builds keep their Cargo home when the build folder's drive can't take Cargo's
/// file times (#16702): `%LOCALAPPDATA%\horizon-launcher\cargo`, this account's own folder on the
/// system drive. Only this account (and the administrators) can write there, so another account
/// can't plant a Cargo configuration in it, and it is the same folder wherever the data is, so
/// `rust remove`, uninstalling and the Storage page find it after the data moves on. None off
/// Windows, and when the build tools couldn't read the path ([`moved_cargo_home_in`]).
pub(crate) fn moved_cargo_home() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    // A unit test never reaches the player's own folders: its scratch build folder stands in, a
    // path the build tools can read. The real folder is resolved as `backend::build_dir` resolves
    // the data folder, so the tools are never handed a link (a profile moved behind a junction).
    let local = if cfg!(test) {
        backend::build_dir().join("local")
    } else {
        let local = dirs::data_local_dir()?;
        local.canonicalize().map(backend::plain).unwrap_or(local)
    };
    moved_cargo_home_in(&local)
}

/// [`moved_cargo_home`] in the local app data folder `local`: None when the build tools couldn't
/// read it, with a space or a letter outside ASCII in the profile's folder name, the rule a build
/// folder is held to (`data_location::tool_safe`). MinGW-w64's tools open paths through ANSI calls
/// (#5189), and a crate's build script can hand them folders inside the crate, as
/// `windows_x86_64_gnu` hands the linker its import libraries.
fn moved_cargo_home_in(local: &Path) -> Option<PathBuf> {
    let home = local.join("horizon-launcher").join("cargo");
    (local.is_absolute() && crate::data_location::tool_safe(&home).is_ok()).then_some(home)
}

/// The lock beside the moved Cargo home `home` that keeps it whole while a build uses it. Every
/// build folder of this account sends Cargo there, while each build's lease
/// (`native_cache::Cache`) only covers its own build folder. A build holds the lock shared from its
/// lease until its cleanup ([`share_moved_cargo_home`]); whatever deletes the home claims it alone,
/// without waiting ([`claim_moved_cargo_home`]), and leaves the home while a build holds it.
fn lock_moved_cargo_home(
    home: &Path,
    mode: crate::native_cache::LockMode,
) -> Result<crate::native_cache::Locked, crate::native_cache::Error> {
    let holder = matches!(mode, crate::native_cache::LockMode::Shared);
    let file = open_moved_cargo_home_lock(home, holder)?;
    crate::native_cache::locked(file, mode)
}

/// [`lock_moved_cargo_home`]'s file, opened, for a `holder` or a claim. On Windows a holder's open
/// doesn't share deletion, so [`remove_moved_cargo_home_lock`] can't unlink the file while a build
/// has it open, even before the build has locked it.
fn open_moved_cargo_home_lock(
    home: &Path,
    holder: bool,
) -> Result<fs::File, crate::native_cache::Error> {
    let lock = moved_cargo_home_lock(home);
    if let Some(folder) = lock.parent() {
        fs::create_dir_all(folder)?;
    }
    crate::native_cache::checked(&lock, false)?;
    let mut options = fs::File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    if holder {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    #[cfg(not(windows))]
    let _ = holder;
    Ok(options.open(&lock)?)
}

/// [`lock_moved_cargo_home`]'s file, beside the moved Cargo home `home`.
pub(crate) fn moved_cargo_home_lock(home: &Path) -> PathBuf {
    home.with_file_name(".cargo-home.lock")
}

/// The moved Cargo home's lock, shared, when this build folder's builds run Cargo there now
/// ([`cargo_home`]); None when they use the build folder's own `cargo`, which the build lease
/// covers. `Error::Busy` while something is deleting the home.
pub(crate) fn share_moved_cargo_home(
) -> Result<Option<crate::native_cache::Locked>, crate::native_cache::Error> {
    match moved_cargo_home() {
        Some(home) if cargo_home() == home => hold_moved_cargo_home(&home).map(Some),
        _ => Ok(None),
    }
}

/// [`share_moved_cargo_home`] for the moved Cargo home `home`.
pub(crate) fn hold_moved_cargo_home(
    home: &Path,
) -> Result<crate::native_cache::Locked, crate::native_cache::Error> {
    lock_moved_cargo_home(home, crate::native_cache::LockMode::Shared)
}

/// The moved Cargo home `home`'s lock, alone, for deleting the home: `Error::Busy` while a build
/// of any build folder holds it.
pub(crate) fn claim_moved_cargo_home(
    home: &Path,
) -> Result<crate::native_cache::Locked, crate::native_cache::Error> {
    lock_moved_cargo_home(home, crate::native_cache::LockMode::Exclusive)
}

/// [`claim_moved_cargo_home`] for removing the home with its lock, when either is there; None,
/// with nothing made, when neither is.
pub(crate) fn claim_moved_cargo_home_to_remove(
    home: &Path,
) -> Result<Option<crate::native_cache::Locked>, crate::native_cache::Error> {
    if !home.exists() && !moved_cargo_home_lock(home).exists() {
        return Ok(None);
    }
    claim_moved_cargo_home(home).map(Some)
}

/// Once the moved Cargo home `home` is removed under `claim`, its lock file and its folder when
/// nothing else is in it, removed before the claim lets go: no build holds that lock file then,
/// and a build that comes after makes a new one. A build that has opened it but not yet locked it
/// keeps it there ([`open_moved_cargo_home_lock`]), so its hold is on the file later claims see.
/// Let go first, a build could take the lock file in between and keep a hold on a file no later
/// claim sees.
pub(crate) fn remove_moved_cargo_home_lock(home: &Path, claim: crate::native_cache::Locked) {
    let _ = fs::remove_file(moved_cargo_home_lock(home));
    if let Some(folder) = home.parent() {
        let _ = fs::remove_dir(folder);
    }
    drop(claim);
}

/// Whether files in `dir` take the time Cargo sets on the files it generated into a crate it unpacks
/// (`Cargo.toml`, `.cargo_vcs_info.json`): 1970-01-01, one second in, in crates an older Cargo
/// packaged (`itoa` 0.4.8, `cargo-platform` 0.1.9; newer ones carry 2006-07-24). FAT32's and
/// exFAT's times start in 1980, and Windows refuses an earlier one ("The parameter is incorrect",
/// os error 87), so no such crate unpacks on a drive formatted so, as portable drives often are
/// (#16702). Asked of a scratch file in `dir`, named for this call alone: threads asking at once
/// would otherwise share one file, and a name another call is deleting can't be created. A folder
/// where none can be made is taken to take it.
fn takes_cargo_times(dir: &Path) -> bool {
    #[cfg(test)]
    if let Some(taken) = TIMES_TAKEN.with(std::cell::Cell::get) {
        return taken;
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static PROBES: AtomicU64 = AtomicU64::new(0);
    let probe = dir.join(format!(
        ".cargo-time-probe-{}-{}",
        std::process::id(),
        PROBES.fetch_add(1, Ordering::Relaxed)
    ));
    let Ok(file) = fs::File::create(&probe) else {
        return true;
    };
    let set = file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1));
    drop(file);
    let _ = fs::remove_file(&probe);
    time_taken(set)
}

/// What setting the probe's time says about its folder: only Windows' answer for a time the
/// volume can't store (os error 87, what FAT32 and exFAT give) moves the Cargo home. A probe that
/// fails for another reason keeps it in the build folder, so a folder only the player can write
/// to never sends Cargo's configuration to a shared one.
fn time_taken(set: std::io::Result<()>) -> bool {
    !matches!(set, Err(error) if error.raw_os_error() == Some(87))
}

#[cfg(test)]
thread_local! {
    /// What [`takes_cargo_times`] answers on this test's thread instead of asking the drive: a
    /// test can't make a FAT32 or exFAT folder.
    static TIMES_TAKEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Makes [`takes_cargo_times`] answer `taken` on this test's thread until it is dropped.
#[cfg(test)]
pub(crate) struct TimesTaken;

#[cfg(test)]
impl TimesTaken {
    pub(crate) fn answer(taken: bool) -> Self {
        TIMES_TAKEN.with(|answer| answer.set(Some(taken)));
        TimesTaken
    }
}

#[cfg(test)]
impl Drop for TimesTaken {
    fn drop(&mut self) {
        TIMES_TAKEN.with(|answer| answer.set(None));
    }
}

fn dir_for(host: &Host) -> PathBuf {
    root().join(format!("{VERSION}-{}", host.target))
}

const COMPLETE: &str = ".installed";

/// The toolchain, when it is installed. An incomplete Windows C/link toolchain is reinstalled.
pub fn installed() -> Option<Toolchain> {
    let host = host()?;
    let toolchain = Toolchain {
        dir: dir_for(host),
        host,
    };
    if !(toolchain.dir.join(COMPLETE).is_file() && toolchain.compiler_available()) {
        return None;
    }
    let _ = toolchain.ensure_tool_links();
    Some(toolchain)
}

// Check the byte after the pinned prefix before the shared writer can commit it.
struct PinnedArchive<R>(std::io::Take<R>);
impl<R: Read> Read for PinnedArchive<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let n = self.0.read(buffer)?;
        if n == 0 && self.0.limit() == 0 && self.0.get_mut().read(&mut [0])? != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                crate::i18n::tr("Rust toolchain archive exceeds its pinned size."),
            ));
        }
        Ok(n)
    }
}

fn download_archive(
    url: &str,
    bytes: u64,
    sha256: &str,
    to: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    stop()?;
    save_archive(
        backend::get(url)?.into_reader(),
        url,
        bytes,
        sha256,
        to,
        progress,
        stop,
    )
}

fn save_archive(
    reader: impl Read,
    name: &str,
    bytes: u64,
    sha256: &str,
    to: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    backend::save_checked_until(
        PinnedArchive(reader.take(bytes)),
        bytes,
        name,
        sha256,
        to,
        progress,
        stop,
    )?;
    let actual = fs::metadata(to).map_err(|error| error.to_string())?.len();
    if actual != bytes {
        let _ = fs::remove_file(to);
        return Err(crate::i18n::trf(
            "Rust toolchain archive has {actual} bytes; expected {expected}.",
            &[
                ("actual", &actual.to_string()),
                ("expected", &bytes.to_string()),
            ],
        ));
    }
    Ok(())
}

/// Downloads, checks and unpacks the pinned toolchain (once); `progress` gets the fraction done.
pub fn install(progress: impl Fn(f32)) -> Result<Toolchain, String> {
    install_until(progress, &|| Ok(()))
}

/// [`install`] that asks `stop` before each download, for each chunk downloaded and each file
/// unpacked: its error ends the install word for word, and nothing downloaded or half unpacked
/// is kept.
pub fn install_until(
    progress: impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Toolchain, String> {
    if let Some(done) = installed() {
        return Ok(done);
    }
    let host = host().ok_or_else(|| {
        if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
            crate::i18n::tr("Native mods are not supported by the Windows ARM64 launcher yet; its managed compiler is not available.")
                .to_string()
        } else {
            format!(
                "Native mods need Rust, and the launcher has none for {} {}.",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        }
    })?;
    let dir = dir_for(host);
    let partial = root().join(format!(".{VERSION}-{}.partial", host.target));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
    let unpacked = unpack_all(host, &partial, &progress, stop);
    if unpacked.is_err() {
        let _ = fs::remove_dir_all(&partial);
    }
    unpacked?;
    let toolchain = Toolchain {
        dir: partial.clone(),
        host,
    };
    toolchain.ensure_tool_links()?;
    #[cfg(target_os = "android")]
    android::finish(&partial, host)?;
    fs::write(partial.join(COMPLETE), VERSION).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&partial, &dir).map_err(|e| e.to_string())?;
    progress(1.0);
    Ok(Toolchain { dir, host })
}

/// Each of `host`'s archives downloaded and unpacked into `partial`, removed once unpacked. A
/// stop ends it with `stop`'s own error, never one naming the component.
fn unpack_all(
    host: &'static Host,
    partial: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let failed = |what: &str, error: String| match stop() {
        Err(stopped) => stopped,
        Ok(()) => format!("{what}: {error}"),
    };
    let count = (host.components.len() + usize::from(host.c_toolchain.is_some())) as f32;
    for (i, &(name, sha256, bytes)) in host.components.iter().enumerate() {
        #[cfg(unix)]
        let file = android::archive(name, host);
        #[cfg(not(unix))]
        let file = format!("{name}-{VERSION}-{}.tar.gz", host.target);
        let archive = root().join(format!(".{file}"));
        let step = |f: f32| progress((i as f32 + f) / count);
        let what = format!("Rust {VERSION} ({name})");
        download_archive(
            &format!("{}/{file}", dist_base()),
            bytes,
            sha256,
            &archive,
            &step,
            stop,
        )
        .map_err(|e| failed(&what, e))?;
        let unpacked = unpack(&archive, partial, stop);
        let _ = fs::remove_file(&archive);
        unpacked.map_err(|e| failed(&what, e))?;
    }
    if let Some(compiler) = host.c_toolchain {
        let archive = root().join(format!(".{}.zip", compiler.directory));
        let done = host.components.len() as f32;
        let step = |f: f32| progress((done + f) / count);
        download_archive(
            compiler.url,
            compiler.bytes,
            compiler.sha256,
            &archive,
            &step,
            stop,
        )
        .map_err(|e| failed(compiler.version, e))?;
        let unpacked = match compiler.kind {
            CToolchainKind::WinLibs => unpack_mingw(&archive, partial, stop),
            CToolchainKind::LlvmMingw => unpack_llvm_mingw(&archive, partial, stop),
        };
        let _ = fs::remove_file(&archive);
        unpacked.map_err(|e| failed(compiler.version, e))?;
        let toolchain = Toolchain {
            dir: partial.to_path_buf(),
            host,
        };
        if !toolchain.compiler_available() {
            return Err(format!(
                "{} did not contain the compiler and linker files the launcher needs.",
                compiler.version
            ));
        }
    }
    Ok(())
}

/// Unpacks one component archive into `prefix`, as its installer would: an archive holds
/// `<top>/<component>/<files>` per component, and each component's files go under `prefix`. Its
/// installer script, lists and `manifest.in` stay out.
fn unpack(
    archive: &Path,
    prefix: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in tar.entries().map_err(|e| e.to_string())? {
        stop()?;
        let mut entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        let Some(relative) = component_path(&path) else {
            continue;
        };
        let to = prefix.join(&relative);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        entry
            .unpack(&to)
            .map_err(|e| format!("{}: {e}", relative.display()))?;
    }
    Ok(())
}

/// Where a file of a component archive goes, relative to the prefix: `rustc-1.99.1-x/rustc/bin/rustc`
/// → `bin/rustc`. None for the archive's own files and anything that would leave the prefix.
fn component_path(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let parts: Vec<&std::ffi::OsStr> = path
        .components()
        .map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [_, _, rest @ ..] if !rest.is_empty() && rest != ["manifest.in"] => {
            Some(rest.iter().collect())
        }
        _ => None,
    }
}

/// Unpacks MinGW-w64's zip into `prefix`: its `mingw64/` folder, documentation left out.
fn unpack_mingw(
    archive: &Path,
    prefix: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        stop()?;
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(relative) = entry.enclosed_name().and_then(|p| mingw_path(&p)) else {
            continue;
        };
        let to = prefix.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&to).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = fs::File::create(&to).map_err(|e| format!("{}: {e}", relative.display()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", relative.display()))?;
    }
    Ok(())
}

/// Unpacks LLVM-MinGW under `llvm-mingw/`. Release archives have either a versioned top folder or
/// the toolchain folders at their root; both layouts are accepted, but paths may never escape it.
fn unpack_llvm_mingw(
    archive: &Path,
    prefix: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        stop()?;
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(relative) = entry.enclosed_name().and_then(|p| llvm_mingw_path(&p)) else {
            continue;
        };
        let to = prefix.join(LLVM_MINGW_DIR).join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&to).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = fs::File::create(&to).map_err(|e| format!("{}: {e}", relative.display()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", relative.display()))?;
    }
    Ok(())
}

fn llvm_mingw_path(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let parts: Vec<&std::ffi::OsStr> = path
        .components()
        .map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<Option<_>>()?;
    if parts.is_empty() {
        return None;
    }
    let contents = if parts[0].to_string_lossy().starts_with("llvm-mingw") {
        if parts.len() == 1 {
            return None;
        }
        &parts[1..]
    } else {
        &parts[..]
    };
    (!contents.is_empty()).then(|| contents.iter().collect())
}

/// Where a file of MinGW-w64's zip goes, relative to the prefix: `mingw64/bin/gcc.exe` as it is.
/// None for its documentation (`mingw64/share/`, 50 MB of the 925), the folder itself and anything
/// outside `mingw64/`.
fn mingw_path(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let parts: Vec<&std::ffi::OsStr> = path
        .components()
        .map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [top, first, ..] if *top == MINGW_DIR && *first != "share" => Some(parts.iter().collect()),
        _ => None,
    }
}

/// Whether this computer has what a build needs besides the toolchain. Rust brings its compiler,
/// but uses the system's linker on macOS (the Command Line Tools) and Linux (`cc`). On Linux the
/// game also builds against the system's sound and controller libraries ([`linux_needs`]).
/// Windows' `windows-gnu` toolchain brings its own linker, and MinGW-w64 for C and import
/// libraries ([`MINGW`]).
pub fn linker() -> Result<(), String> {
    link(true)
}

/// The headless build's ([`crate::native_mods::build_server`]): the same check, minus what only
/// the game links. A server build compiles without the default features, so it links none of
/// the system's sound or controller libraries and needs no pkg-config to find them: only a C
/// compiler and the C library's headers.
pub fn linker_server() -> Result<(), String> {
    link(false)
}

fn link(full: bool) -> Result<(), String> {
    let ok = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    match std::env::consts::OS {
        // `xcode-select -p` only says where they are; running `cc` without them would open
        // Apple's install dialog by surprise, so the build opens it itself, and says so.
        "macos" if !ok("xcode-select", &["-p"]) => Err(if ok("xcode-select", &["--install"]) {
            crate::i18n::tr(
                "Native mods need Apple's Command Line Tools to link the game. \
                     Apple's installer is open: finish it, then build again.",
            )
        } else {
            crate::i18n::tr(
                "Native mods need Apple's Command Line Tools to link the game, and \
                     Apple's installer didn't open. Install Xcode or its Command Line \
                     Tools from the App Store, then build again.",
            )
        }
        .to_string()),
        "linux" => linux_needs(
            ok,
            &fs::read_to_string("/etc/os-release").unwrap_or_default(),
            full,
        ),
        _ => Ok(()),
    }
}

/// What to do when Windows' Smart App Control refused one of the build's programs (#5911). It
/// lets only signed programs or ones Microsoft knows run, and a build runs programs it has just
/// compiled (every crate's build script, horizon-mixins, the game) and the toolchain's own
/// (`dlltool.exe`). Windows refuses them with os error 4551 ("An Application Control policy has
/// blocked this file"). Nothing is checked before the build: with Smart App Control on, a build
/// whose programs already ran before it was turned on still succeeds.
pub fn smart_app_control() -> String {
    crate::i18n::tr("Windows' Smart App Control is blocking the build (os error 4551). \
It only lets signed programs run, and a native build runs programs no one has signed: the ones it \
compiles on this computer and some of the compiler's own. To build native mods, turn it off in \
Windows Security > App & browser control > Smart App Control settings, then build again. On some \
Windows versions it can't be turned back on without reinstalling Windows. Content mods (.hmod) need \
no build and work with it on.")
    .to_string()
}

/// What to do when Windows refused the game itself as it started (#10354). Os error 4551 is Smart
/// App Control or an organization's own App Control policy; it doesn't say which.
pub fn app_control_game() -> String {
    crate::i18n::tr("Windows blocked the game (os error 4551). Smart App Control did it, or a rule of the organization \
that manages this PC. On a work or school PC, ask its administrator. On your own PC, Smart App \
Control may block this build because it isn't signed and Microsoft doesn't know it. One option is \
to turn Smart App Control off in Windows Security > App & browser control > Smart App Control \
settings, then press Play again. It protects the whole PC from every unknown program, not only \
from this one, and turning it off ends that protection. On some Windows versions it can't be \
turned back on without reinstalling Windows.")
    .to_string()
}

/// Whether `text` (a build's output, or the error starting one of its programs or the game) is
/// Windows refusing a program under an Application Control policy, Smart App Control's.
pub fn blocked_by_app_control(text: &str) -> bool {
    text.contains("os error 4551")
}

/// What a Linux build needs from the system, checked before anything is downloaded: a C compiler
/// (the linker; `ring` and `hidapi` compile C) with the C library's headers and, for the game
/// only (`full`), `pkg-config` and the development files of ALSA (`alsa-sys`, sound) and
/// libudev (`libudev-sys` and `hidapi`, controllers), which those crates look up with it. The
/// headless server build links none of those (`--no-default-features`, docs/server.md).
/// Desktop distributions ship the libraries but not these files, and SteamOS has GCC without
/// the C library's headers (`stdint.h` not found in `ring`, #4770), so a build without them
/// failed after starting. `ok` runs a check; `os` is `/etc/os-release`, which picks the install
/// command.
fn linux_needs(ok: impl Fn(&str, &[&str]) -> bool, os: &str, full: bool) -> Result<(), String> {
    let cc = ok("cc", &["--version"]);
    // GCC's and Clang's own `stdint.h` include the C library's.
    let headers = [
        "-fsyntax-only",
        "-x",
        "c",
        "-include",
        "stdint.h",
        "/dev/null",
    ];
    let mut missing: Vec<&str> = [
        (cc, crate::i18n::tr("a C compiler (cc)")),
        (
            !cc || ok("cc", &headers),
            crate::i18n::tr("the C library's headers"),
        ),
    ]
    .into_iter()
    .filter(|(found, _)| !found)
    .map(|(_, what)| what)
    .collect();
    if full {
        let pkg_config = ok("pkg-config", &["--version"]);
        let has = |name: &str| pkg_config && ok("pkg-config", &["--exists", name]);
        missing.extend(
            [
                (pkg_config, "pkg-config"),
                (has("alsa"), crate::i18n::tr("ALSA's development files")),
                (
                    has("libudev"),
                    crate::i18n::tr("libudev's development files"),
                ),
            ]
            .into_iter()
            .filter(|(found, _)| !found)
            .map(|(_, what)| what),
        );
    }
    if missing.is_empty() {
        return Ok(());
    }
    let field = |name: &str| {
        os.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .map(|v| v.trim_matches('"').to_owned())
            .unwrap_or_default()
    };
    let (id, like) = (field("ID"), field("ID_LIKE"));
    let family = |names: &[&str]| {
        std::iter::once(id.as_str())
            .chain(like.split_whitespace())
            .any(|n| names.contains(&n))
    };
    // Each runs without questions: the system's password prompt (pkexec) is the player's yes.
    let command = if family(&["debian", "ubuntu"]) {
        Some(if full {
            "apt-get install -y build-essential pkg-config libasound2-dev libudev-dev"
        } else {
            "apt-get install -y build-essential"
        })
    } else if family(&["fedora", "rhel"]) {
        Some(if full {
            "dnf install -y gcc pkgconf-pkg-config alsa-lib-devel systemd-devel"
        } else {
            "dnf install -y gcc glibc-devel"
        })
    } else if family(&["arch"]) && id != "steamos" {
        Some(if full {
            "pacman -S --needed --noconfirm base-devel alsa-lib systemd-libs"
        } else {
            "pacman -S --needed --noconfirm base-devel"
        })
    } else if family(&["suse", "opensuse"]) {
        Some(if full {
            "zypper --non-interactive install gcc pkg-config alsa-devel libudev-devel"
        } else {
            "zypper --non-interactive install gcc glibc-devel"
        })
    } else {
        None
    };
    // NixOS keeps every package in the store, where pkg-config finds them only inside a shell that
    // lists them (`nix-shell`, or `nix develop`); installing them in `environment.systemPackages`
    // changes nothing for a build started from the desktop (#5248). Its shell is the launcher's
    // `shell.nix`, so point at that rather than at a package manager that would not help.
    let how = match command {
        _ if id == "nixos" => crate::i18n::tr(
            "On NixOS they are only visible inside a shell that provides them: run \
             `nix-shell` in the launcher's folder (its shell.nix has these packages), \
             then build again.",
        )
        .to_string(),
        _ if id == "steamos" => crate::i18n::tr(
            "SteamOS ships without them and its system is read-only, so native mods \
             can't be built on it yet.",
        )
        .to_string(),
        // The `Install runs:` line after it is not display text: `tools_install_command`
        // reads the command there, so it stays untranslated in every language.
        Some(command) => format!(
            "{}\n{INSTALL_RUNS}{command}",
            crate::i18n::tr(
                "Install adds them (your system asks for your password), then the build \
                 starts again.",
            )
        ),
        None => crate::i18n::tr(
            "Install them with your distribution's package manager, then build again.",
        )
        .to_string(),
    };
    Err(crate::i18n::trf(
        "Native mods need these to build the game on Linux, and this computer lacks \
         them: {missing}. {how}",
        &[("missing", &missing.join(", ")), ("how", &how)],
    ))
}

/// What starts the line of [`linux_needs`]' refusal that names the command its Install button
/// runs. The line is command metadata, kept untranslated on purpose (`linux_needs`): the
/// refusal around it is translated, and this prefix is the same in every language, so
/// translation never disables Install.
const INSTALL_RUNS: &str = "Install runs: ";

/// The package manager command a refusal of [`linux_needs`] offers to run, if it names one.
pub fn tools_install_command(error: &str) -> Option<&str> {
    error.lines().last()?.strip_prefix(INSTALL_RUNS)
}

/// Runs `command` (from [`tools_install_command`]) as root through pkexec, which asks for the
/// player's password in the desktop's own prompt. Blocks until the package manager ends.
pub fn install_tools(command: &str) -> Result<(), String> {
    let output = Command::new("pkexec")
        .args(command.split_whitespace())
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            crate::i18n::trf(
                "The system's password prompt (pkexec) didn't start: {error}",
                &[("error", &e.to_string())],
            )
        })?;
    match output.status.code() {
        Some(0) => Ok(()),
        // pkexec: the prompt was dismissed (126) or the password not accepted (127).
        Some(126 | 127) => Err(crate::i18n::tr(
            "The build tools weren't installed: the password prompt was closed.",
        )
        .into()),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let last = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            Err(crate::i18n::trf(
                "The build tools weren't installed: {status} {last}",
                &[("status", &output.status.to_string()), ("last", last)],
            ))
        }
    }
}

/// Removes every toolchain, the native builds' Cargo homes and their scratch folder: the build
/// folder's `cargo` and [`moved_cargo_home`] both, whichever the build folder's drive uses now.
pub fn remove() -> Result<(), String> {
    remove_in(&backend::build_dir(), moved_cargo_home().as_deref())
}

/// [`remove`] for the build folder `build` and the Cargo home `moved` keeps outside it. The moved
/// home is claimed first ([`claim_moved_cargo_home_to_remove`]): while a build of any build folder
/// uses it, nothing is removed. Its lock and its folder in `%LOCALAPPDATA%` go last, as
/// uninstalling removes them ([`remove_moved_cargo_home_lock`]).
fn remove_in(build: &Path, moved: Option<&Path>) -> Result<(), String> {
    let claim = match moved {
        Some(home) => claim_moved_cargo_home_to_remove(home)
            .map_err(|error| {
                format!(
                    "{}: {}",
                    home.display(),
                    crate::native_mods::cache_error(error)
                )
            })?
            .map(|claim| (home, claim)),
        None => None,
    };
    let dirs = [
        Some(build.join("rust")),
        Some(build.join("cargo")),
        claim.as_ref().map(|(home, _)| home.to_path_buf()),
        Some(build.join("tmp")),
    ];
    for dir in dirs.into_iter().flatten() {
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    if let Some((home, claim)) = claim {
        remove_moved_cargo_home_lock(home, claim);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
