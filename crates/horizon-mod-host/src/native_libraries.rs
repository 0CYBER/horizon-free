//! Checked, process-lifetime native library loading.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    ffi::CStr,
    fmt, io,
    path::{Path, PathBuf},
};

/// Commit used for the pinned SDK ABI.
pub const GAME_BUILD_ID: &str = env!("HORIZON_GAME_BUILD_ID");
/// Compiler release used for the pinned Rust ABI.
pub const RUSTC_VERSION: &str = env!("HORIZON_RUSTC_VERSION");

#[derive(Deserialize)]
struct Record {
    libraries: Vec<Library>,
}
#[derive(Deserialize)]
struct Library {
    file: String,
    sha256: String,
    #[serde(rename = "mod")]
    id: String,
    identity: String,
}

#[derive(Debug)]
enum StartupError {
    Executable(io::Error),
    ReadRecord(PathBuf, io::Error),
    ParseRecord(PathBuf, serde_json::Error),
    Library {
        id: String,
        path: PathBuf,
        failure: LibraryFailure,
    },
}

#[derive(Debug)]
enum LibraryFailure {
    Incompatible(String),
    InvalidPath,
    Metadata(io::Error),
    Symlink,
    Read(io::Error),
    Hash { expected: String, actual: String },
    Open(libloading::Error),
    BuildSymbol(libloading::Error),
    NullIdentity,
    DecodeIdentity(std::str::Utf8Error),
    Identity { expected: String, actual: String },
    DescriptorSymbol(libloading::Error),
}

impl Error for StartupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        use LibraryFailure::*;
        match self {
            Self::Executable(e) | Self::ReadRecord(_, e) => Some(e),
            Self::ParseRecord(_, e) => Some(e),
            Self::Library { failure, .. } => match failure {
                Metadata(e) | Read(e) => Some(e),
                Open(e) | BuildSymbol(e) | DescriptorSymbol(e) => Some(e),
                DecodeIdentity(e) => Some(e),
                _ => None,
            },
        }
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use LibraryFailure::*;
        match self {
            Self::Executable(e) => write!(f, "locating executable: {e}"),
            Self::ReadRecord(path, e) => write!(f, "reading {}: {e}", path.display()),
            Self::ParseRecord(path, e) => write!(f, "parsing {}: {e}", path.display()),
            Self::Library { id, path, failure } => {
                write!(f, "mod {id}: {}: ", path.display())?;
                match failure {
                    Incompatible(identity) => write!(
                        f,
                        "incompatible build identity {identity:?}; game {GAME_BUILD_ID} rustc {RUSTC_VERSION}"
                    ),
                    InvalidPath => f.write_str("invalid library file"),
                    Metadata(e) => write!(f, "checking library metadata: {e}"),
                    Symlink => f.write_str("library file is a symbolic link"),
                    Read(e) => write!(f, "reading library: {e}"),
                    Hash { expected, actual } => {
                        write!(f, "hash mismatch (expected {expected}, found {actual})")
                    }
                    Open(e) => write!(f, "opening library: {e}"),
                    BuildSymbol(e) => write!(f, "looking up horizon_native_build: {e}"),
                    NullIdentity => f.write_str("null build identity"),
                    DecodeIdentity(e) => write!(f, "decoding build identity: {e}"),
                    Identity { expected, actual } => write!(
                        f,
                        "identity {actual:?}, expected {expected:?}; game {GAME_BUILD_ID} rustc {RUSTC_VERSION}"
                    ),
                    DescriptorSymbol(e) => write!(f, "looking up horizon_native_mod_v1: {e}"),
                }
            }
        }
    }
}

type Build = unsafe extern "C" fn() -> *const core::ffi::c_char;
type Descriptor = unsafe fn() -> &'static mod_api::__private::native::NativeMod;

impl Library {
    fn error(&self, folder: &Path, failure: LibraryFailure) -> StartupError {
        StartupError::Library {
            id: self.id.clone(),
            path: folder.join(&self.file),
            failure,
        }
    }

    fn build<'a>(
        &self,
        folder: &Path,
        library: &'a libloading::Library,
    ) -> Result<libloading::Symbol<'a, Build>, StartupError> {
        // SAFETY: the trusted native SDK exports this C entry point with the Build signature.
        unsafe { library.get(b"horizon_native_build\0") }
            .map_err(|e| self.error(folder, LibraryFailure::BuildSymbol(e)))
    }

    fn descriptor<'a>(
        &self,
        folder: &Path,
        library: &'a libloading::Library,
    ) -> Result<libloading::Symbol<'a, Descriptor>, StartupError> {
        // SAFETY: the pinned SDK exports the descriptor with this Rust ABI.
        unsafe { library.get(b"horizon_native_mod_v1\0") }
            .map_err(|e| self.error(folder, LibraryFailure::DescriptorSymbol(e)))
    }
}

fn verify(folder: &Path, libraries: &[Library]) -> Result<(), StartupError> {
    for library in libraries {
        // A platform serves its event loop between libraries (Android's UI thread waits).
        horizon_client::spans::startup::tick("mods.verify");
        if library.identity.split_whitespace().next() != Some(GAME_BUILD_ID)
            || library.identity.split_whitespace().last() != Some(RUSTC_VERSION)
        {
            return Err(library.error(
                folder,
                LibraryFailure::Incompatible(library.identity.clone()),
            ));
        }
        // File names are untrusted build-record input, not paths outside this installation.
        if Path::new(&library.file).components().count() != 1
            || !matches!(
                Path::new(&library.file).components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err(library.error(folder, LibraryFailure::InvalidPath));
        }
        // The launcher installs real files (copies or hard links), never symlinks: a link could
        // lead out of the installation.
        let path = folder.join(&library.file);
        let is_link = std::fs::symlink_metadata(&path)
            .map_err(|e| library.error(folder, LibraryFailure::Metadata(e)))?
            .file_type()
            .is_symlink();
        if is_link {
            return Err(library.error(folder, LibraryFailure::Symlink));
        }
        let bytes =
            std::fs::read(&path).map_err(|e| library.error(folder, LibraryFailure::Read(e)))?;
        let actual = format!("{:x}", Sha256::digest(bytes));
        if actual != library.sha256 {
            return Err(library.error(
                folder,
                LibraryFailure::Hash {
                    expected: library.sha256.clone(),
                    actual,
                },
            ));
        }
    }
    Ok(())
}

fn load(
    folder: &Path,
) -> Result<Vec<&'static mod_api::__private::native::NativeMod>, StartupError> {
    let path = folder.join("native-mods.json");
    let record = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Record>(&bytes)
            .map_err(|e| StartupError::ParseRecord(path, e))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StartupError::ReadRecord(path, e)),
    };
    verify(folder, &record.libraries)?;
    let mut loaded = Vec::new();
    for row in &record.libraries {
        horizon_client::spans::startup::tick("mods.open");
        let path = folder.join(&row.file);
        // SAFETY: loading native code is an explicit trust boundary. Keep every handle forever,
        // including on refusal, so returned Rust references and function pointers never dangle.
        let library: libloading::Library = unsafe {
            #[cfg(windows)]
            {
                libloading::os::windows::Library::load_with_flags(&path, 0x100 | 0x1000)
                    .map(Into::into)
            }
            #[cfg(not(windows))]
            {
                libloading::Library::new(&path)
            }
        }
        .map_err(|e| row.error(folder, LibraryFailure::Open(e)))?;
        let library = Box::leak(Box::new(library));
        unsafe {
            let build = row.build(folder, library)?;
            let pointer = build();
            if pointer.is_null() {
                return Err(row.error(folder, LibraryFailure::NullIdentity));
            }
            let identity = CStr::from_ptr(pointer)
                .to_str()
                .map_err(|e| row.error(folder, LibraryFailure::DecodeIdentity(e)))?;
            if identity != row.identity
                || identity.split_whitespace().next() != Some(GAME_BUILD_ID)
                || identity.split_whitespace().last() != Some(RUSTC_VERSION)
            {
                return Err(row.error(
                    folder,
                    LibraryFailure::Identity {
                        expected: row.identity.clone(),
                        actual: identity.to_owned(),
                    },
                ));
            }
        }
        loaded.push((row, library));
    }
    // No registration factory is called until every library has passed identity validation.
    loaded
        .into_iter()
        .map(|(row, library)| unsafe {
            let entry = row.descriptor(folder, library)?;
            Ok(entry())
        })
        .collect()
}

/// Start the fixed executable, registering checked native libraries before the engine seal.
pub fn main() {
    horizon_guest_stack::run_main(|| {
        crate::exit_if_compile_child();
        crate::register_platform();
        let startup = horizon_client::entry::prepare();
        let result = std::env::current_exe()
            .map_err(StartupError::Executable)
            .and_then(|exe| load(exe.parent().expect("executable parent")));
        let libraries = result.unwrap_or_else(|error| {
            eprintln!("Horizon: refusing native startup: {error}");
            std::process::exit(1);
        });
        let mut entries = Vec::new();
        let mut slots = Vec::new();
        let mut built = Vec::new();
        let mut installs = Vec::new();
        // Every patch copy is installed and checked before any mod's hook factory runs, as the
        // generated `main` did: a factory may call a patched function, and a refused install stops
        // the start before any mod code beyond the installs has run.
        for library in &libraries {
            horizon_client::spans::startup::tick("mods.installs");
            installs.extend((library.installs)());
        }
        horizon_client::entry::installed(&installs);
        for library in libraries {
            horizon_client::spans::startup::tick("mods.entries");
            entries.extend((library.entries)());
            slots.extend((library.slots)());
            built.extend_from_slice(library.built);
        }
        crate::main_with(
            entries,
            &slots,
            Box::leak(built.into_boxed_slice()),
            startup,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_record_is_optional_but_malformed_record_keeps_json_cause() {
        let folder = std::env::temp_dir().join(format!("native-record-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        assert!(load(&folder).unwrap().is_empty());
        let record = folder.join("native-mods.json");
        std::fs::write(&record, b"{").unwrap();
        let Err(error) = load(&folder) else {
            panic!("malformed native record was accepted");
        };
        assert!(matches!(&error, StartupError::ParseRecord(path, _) if path == &record));
        assert!(error.source().unwrap().is::<serde_json::Error>());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn missing_exports_identify_the_symbol_phase_and_library() {
        // The test executable is a real loaded image without native mod exports.
        #[cfg(unix)]
        let image = libloading::os::unix::Library::this().into();
        #[cfg(windows)]
        let image = libloading::os::windows::Library::this().unwrap().into();
        let folder = Path::new("mods");
        let row = Library {
            file: "example.so".into(),
            id: "example".into(),
            identity: String::new(),
            sha256: String::new(),
        };
        let build = row.build(folder, &image).unwrap_err();
        let descriptor = row.descriptor(folder, &image).unwrap_err();
        for error in [&build, &descriptor] {
            assert!(matches!(
                error,
                StartupError::Library { id, path, .. }
                    if id == "example" && path == &folder.join("example.so")
            ));
            assert!(error.source().unwrap().is::<libloading::Error>());
        }
        assert!(matches!(
            build,
            StartupError::Library {
                failure: LibraryFailure::BuildSymbol(_),
                ..
            }
        ));
        assert!(matches!(
            descriptor,
            StartupError::Library {
                failure: LibraryFailure::DescriptorSymbol(_),
                ..
            }
        ));
    }

    #[test]
    fn hash_phase_refuses_missing_corrupt_and_traversal_by_mod_name() {
        let folder = std::env::temp_dir().join(format!("native-hash-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut row = Library {
            file: "test.so".into(),
            sha256: format!("{:x}", Sha256::digest(b"valid")),
            id: "example".into(),
            identity: format!("{GAME_BUILD_ID} example 1 {RUSTC_VERSION}"),
        };
        assert!(matches!(
            verify(&folder, std::slice::from_ref(&row)),
            Err(StartupError::Library { id, failure: LibraryFailure::Metadata(e), .. })
                if id == "example" && e.kind() == io::ErrorKind::NotFound
        ));
        std::fs::write(folder.join("test.so"), b"valid").unwrap();
        verify(&folder, std::slice::from_ref(&row)).unwrap();
        for identity in [
            format!("wrong example 1 {RUSTC_VERSION}"),
            format!("{GAME_BUILD_ID} example 1 wrong"),
        ] {
            let valid = std::mem::replace(&mut row.identity, identity);
            let error = verify(&folder, std::slice::from_ref(&row)).unwrap_err();
            assert!(matches!(
                error,
                StartupError::Library { id, failure: LibraryFailure::Incompatible(_), .. }
                    if id == "example"
            ));
            row.identity = valid;
        }
        assert!(serde_json::from_str::<Record>("{}").is_err());
        assert!(serde_json::from_str::<Record>(r#"{"libraries": []}"#).is_ok());
        std::fs::write(folder.join("test.so"), b"corrupt").unwrap();
        assert!(matches!(
            verify(&folder, std::slice::from_ref(&row)),
            Err(StartupError::Library { id, failure: LibraryFailure::Hash { .. }, .. })
                if id == "example"
        ));
        // A link with the right bytes is still refused: it could lead out of the installation.
        #[cfg(unix)]
        {
            std::fs::write(folder.join("real.so"), b"valid").unwrap();
            std::os::unix::fs::symlink(folder.join("real.so"), folder.join("link.so")).unwrap();
            row.file = "link.so".into();
            let error = verify(&folder, std::slice::from_ref(&row)).unwrap_err();
            assert!(matches!(
                error,
                StartupError::Library { id, failure: LibraryFailure::Symlink, .. }
                    if id == "example"
            ));
        }
        row.file = "../test.so".into();
        assert!(matches!(
            verify(&folder, &[row]),
            Err(StartupError::Library { id, failure: LibraryFailure::InvalidPath, .. })
                if id == "example"
        ));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
