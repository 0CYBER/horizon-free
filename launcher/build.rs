//! Embeds Horizon's icon (`packaging/icons/horizon.ico`) in the Windows executables, as icon
//! resource 1: Explorer and the task bar show it, and the window takes it as its icon. Beside it goes the version
//! resource, whose product name and version SignPath checks before it signs (packaging/windows/README.md).
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Resolve imports before main from System32, never a nearby injector DLL (#13108).
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // Unoptimised builds overflow Windows' default 1 MiB main-thread stack while the window
        // builds its first frame (0xC00000FD at start); release builds keep the default.
        if std::env::var("PROFILE").as_deref() == Ok("debug") {
            println!("cargo:rustc-link-arg-bins=/STACK:16777216");
        }
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let ico = format!("{dir}/../packaging/icons/horizon.ico");
    println!("cargo:rerun-if-changed={ico}");
    println!("cargo:rerun-if-env-changed=HORIZON_LAUNCHER_VERSION");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon(&ico);
        // The release's version, or Cargo.toml's (backend.rs, VERSION).
        let version = std::env::var("HORIZON_LAUNCHER_VERSION")
            .ok()
            .filter(|version| !version.is_empty())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let number = numeric_version(&version);
        resource
            .set("ProductName", "Horizon Launcher")
            .set("FileDescription", "Horizon Launcher")
            .set("CompanyName", "Horizon contributors")
            .set("LegalCopyright", "Horizon contributors, LGPL-3.0-or-later")
            .set("ProductVersion", &version)
            .set("FileVersion", &version)
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, number)
            .set_version_info(winresource::VersionInfo::FILEVERSION, number);
        if let Err(e) = resource.compile() {
            panic!("embedding {ico}: {e}");
        }
    }
}

/// `major.minor.patch` as Windows' 64-bit version number (16 bits each, the fourth is 0). A suffix is left out.
#[cfg(windows)]
fn numeric_version(version: &str) -> u64 {
    let numbers = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = numbers.split('.').map(|part| {
        part.parse::<u16>()
            .unwrap_or_else(|e| panic!("launcher version {version}: {e}"))
    });
    (0..4).fold(0, |number, _| {
        (number << 16) | u64::from(parts.next().unwrap_or(0))
    })
}
