//! Runtime native outputs come from Cargo messages, never guessed linker arguments.
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum CargoEvent {
    BuildScriptExecuted {
        package_id: String,
        linked_libs: Vec<String>,
        linked_paths: Vec<String>,
    },
    CompilerArtifact {
        package_id: String,
        filenames: Vec<PathBuf>,
        target: Target,
    },
    CompilerMessage {
        message: Diagnostic,
    },
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}
#[derive(Deserialize)]
struct Diagnostic {
    rendered: Option<String>,
}

pub(super) struct Outputs {
    /// Each build script's package, linked libraries and search paths.
    scripts: Vec<(String, Vec<String>, Vec<String>)>,
    libraries: Vec<(String, Vec<PathBuf>)>,
    pub errors: Vec<String>,
}

fn dynamic(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    [".so", ".dll", ".dylib"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || name.contains(".so.")
}

/// An ELF library's dynamic entries.
#[derive(Default)]
struct Dynamic {
    /// `DT_NEEDED` sonames.
    needed: Vec<String>,
    /// `DT_RPATH` and `DT_RUNPATH` search paths.
    search: Vec<String>,
    soname: Option<String>,
}

fn elf_dynamic(path: &Path) -> Result<Dynamic, String> {
    let error = |e: object::read::Error| format!("{}: {e}", path.display());
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file = object::read::elf::ElfFile64::<object::Endianness>::parse(bytes.as_slice())
        .map_err(error)?;
    let table = file
        .elf_section_table()
        .dynamic_table(file.endian(), file.data())
        .map_err(error)?;
    let mut dynamic = Dynamic::default();
    for entry in &table {
        if !matches!(
            entry.tag,
            object::elf::DT_NEEDED
                | object::elf::DT_RPATH
                | object::elf::DT_RUNPATH
                | object::elf::DT_SONAME
        ) {
            continue;
        }
        let value = String::from_utf8_lossy(table.string(entry).map_err(error)?).into_owned();
        match entry.tag {
            object::elf::DT_NEEDED => dynamic.needed.push(value),
            object::elf::DT_SONAME => dynamic.soname = Some(value),
            _ => dynamic.search.push(value),
        }
    }
    Ok(dynamic)
}

/// `path` resolved where it exists.
fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// This build's target folder and Cargo's home, which hold everything a registry build compiled
/// or unpacked: anything else a build script names is the system's.
fn managed_roots(target: &Path) -> Result<Vec<PathBuf>, String> {
    [target.to_path_buf(), crate::rust_toolchain::cargo_home()]
        .into_iter()
        .filter(|root| root.exists())
        .map(|root| root.canonicalize().map_err(|e| e.to_string()))
        .collect()
}

impl Outputs {
    pub fn stream(
        mut reader: impl BufRead,
        mut raw_sink: impl Write,
        mut on_rendered: impl FnMut(&str),
    ) -> Result<Self, String> {
        let mut outputs = Self {
            scripts: Vec::new(),
            libraries: Vec::new(),
            errors: Vec::new(),
        };
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader
                .read_until(b'\n', &mut line)
                .map_err(|e| e.to_string())?
                == 0
            {
                break;
            }
            raw_sink.write_all(&line).map_err(|e| e.to_string())?;
            if line == b"\n" || line == b"\r\n" {
                continue;
            }
            let event = match serde_json::from_slice(&line) {
                Ok(event) => event,
                Err(err) => {
                    // Drain Cargo even after a malformed message so the raw log is complete.
                    std::io::copy(&mut reader, &mut raw_sink).map_err(|e| e.to_string())?;
                    raw_sink.flush().map_err(|e| e.to_string())?;
                    return Err(format!("Cargo build messages: {err}"));
                }
            };
            match event {
                CargoEvent::BuildScriptExecuted {
                    package_id,
                    linked_libs,
                    linked_paths,
                } => outputs
                    .scripts
                    .push((package_id, linked_libs, linked_paths)),
                CargoEvent::CompilerArtifact {
                    package_id,
                    filenames,
                    target,
                } if !target.kind.iter().any(|kind| kind == "proc-macro") => {
                    outputs.libraries.push((package_id, filenames))
                }
                CargoEvent::CompilerMessage { message } => {
                    if let Some(rendered) = message.rendered {
                        on_rendered(&rendered);
                        outputs.errors.push(rendered);
                    }
                }
                _ => {}
            }
        }
        raw_sink.flush().map_err(|e| e.to_string())?;
        Ok(outputs)
    }

    #[cfg(test)]
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::stream(
            std::io::BufReader::new(fs::File::open(path).map_err(|e| e.to_string())?),
            std::io::sink(),
            |_| {},
        )
    }

    pub fn runtime(
        &self,
        runtime: &BTreeSet<String>,
        target: &Path,
    ) -> Result<Vec<PathBuf>, String> {
        let roots = managed_roots(target)?;
        let mut candidates = Vec::new();
        for (id, files) in &self.libraries {
            if runtime.contains(id) {
                candidates.extend(files.iter().filter(|file| dynamic(file)).cloned());
            }
        }
        for (_, _, paths) in self.scripts.iter().filter(|(id, ..)| runtime.contains(id)) {
            for search in paths {
                let (kind, path) = search.split_once('=').unwrap_or(("native", search));
                let path = Path::new(path);
                if !path.is_absolute() {
                    return Err(format!(
                        "Native dependency emitted relative library search path {}",
                        path.display()
                    ));
                }
                let canonical = path
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                if !roots.iter().any(|root| canonical.starts_with(root)) {
                    continue;
                } // System libraries stay system libraries.
                if kind == "framework" {
                    return Err(format!(
                        "Bundled framework output {} is not supported by native mod packaging",
                        path.display()
                    ));
                }
                for entry in fs::read_dir(canonical).map_err(|e| e.to_string())? {
                    let file = entry.map_err(|e| e.to_string())?.path();
                    if dynamic(&file) {
                        candidates.push(file);
                    }
                }
            }
        }
        let mut files = BTreeMap::new();
        for path in candidates {
            let canonical = path.canonicalize().map_err(|e| e.to_string())?;
            if !roots.iter().any(|root| canonical.starts_with(root)) {
                return Err(format!(
                    "Native output {} escapes the managed build",
                    path.display()
                ));
            }
            let name = path
                .file_name()
                .ok_or("Native output has no filename")?
                .to_owned();
            if let Some(previous) = files.get(&name) {
                if fs::read(previous).map_err(|e| e.to_string())?
                    != fs::read(&path).map_err(|e| e.to_string())?
                {
                    return Err(format!(
                        "Conflicting native runtime outputs named {}",
                        name.to_string_lossy()
                    ));
                }
            } else {
                files.insert(name, path);
            }
        }
        Ok(files.into_values().collect())
    }

    /// The mod's copies of SDK native providers share the game's shared libraries. A static
    /// library, or a search path into this build or Cargo's sources, is native code of the
    /// provider's own: refused, as is a provider with no build record. Cargo's record can't show
    /// what the linker took for a bare `-lname`, so the ELF files decide: each library this build
    /// linked the provider into (`built`, each with the providers linked into it) must need a
    /// `libname.so*` soname that the prebuilt game (`game`) needs too, and must not search a folder
    /// the provider named. A record naming no library passes.
    pub fn system_providers(
        &self,
        providers: &[super::registry_inventory::Provider],
        target: &Path,
        built: &[(PathBuf, BTreeSet<String>)],
        game: &[PathBuf],
    ) -> Result<(), String> {
        let roots = managed_roots(target)?;
        let mut linked = Vec::new();
        for provider in providers {
            let scripts: Vec<_> = self
                .scripts
                .iter()
                .filter(|(id, ..)| *id == provider.id)
                .collect();
            if scripts.is_empty() {
                return Err(format!(
                    "{} (Cargo reported no build script output for it)",
                    provider.refusal
                ));
            }
            for (_, libraries, paths) in scripts {
                let own = libraries
                    .iter()
                    .find(|library| {
                        library
                            .split_once('=')
                            .is_some_and(|(kind, _)| kind.starts_with("static"))
                    })
                    .or_else(|| {
                        paths.iter().find(|search| {
                            let path = Path::new(
                                search
                                    .split_once('=')
                                    .map_or(search.as_str(), |(_, path)| path),
                            );
                            !path.is_absolute()
                                || path.canonicalize().ok().is_none_or(|path| {
                                    roots.iter().any(|root| path.starts_with(root))
                                })
                        })
                    });
                if let Some(own) = own {
                    return Err(format!(
                        "{} ({own} is native code of its own)",
                        provider.refusal
                    ));
                }
                for library in libraries {
                    // `[KIND[:MODIFIERS]=]NAME[:RENAME]`: the linker gets the last name.
                    let name = library
                        .split_once('=')
                        .map_or(library.as_str(), |(_, name)| name);
                    let name = name.rsplit(':').next().unwrap_or(name);
                    linked.push((provider, name, paths));
                }
            }
        }
        if linked.is_empty() {
            return Ok(());
        }
        let read = |files: &[PathBuf]| {
            files
                .iter()
                .map(|file| elf_dynamic(file))
                .collect::<Result<Vec<_>, _>>()
        };
        let game = read(game)?;
        for (provider, name, paths) in linked {
            let files: Vec<_> = built
                .iter()
                .filter(|(_, providers)| providers.contains(&provider.id))
                .map(|(file, _)| file.clone())
                .collect();
            if files.is_empty() {
                return Err(format!(
                    "{} (no library of this build links it)",
                    provider.refusal
                ));
            }
            let soname = |needed: &&String| {
                *needed == &format!("lib{name}.so") || needed.starts_with(&format!("lib{name}.so."))
            };
            let files = read(&files)?;
            for needed in files
                .iter()
                .map(|file| file.needed.iter().filter(soname).collect::<Vec<_>>())
            {
                if needed.is_empty() {
                    return Err(format!(
                        "{} (a mod library that links it needs no shared lib{name}.so: the linker took a static or bundled copy)",
                        provider.refusal
                    ));
                }
                if let Some(missing) = needed
                    .iter()
                    .find(|needed| !game.iter().any(|game| game.needed.contains(*needed)))
                {
                    return Err(format!(
                        "{} (the prebuilt game doesn't need {missing}: it has its own copy)",
                        provider.refusal
                    ));
                }
            }
            let folders: Vec<_> = paths
                .iter()
                .map(|search| {
                    resolved(Path::new(
                        search
                            .split_once('=')
                            .map_or(search.as_str(), |(_, path)| path),
                    ))
                })
                .collect();
            if let Some(entry) = files
                .iter()
                .flat_map(|file| &file.search)
                .flat_map(|runpath| runpath.split(':'))
                .find(|entry| {
                    folders
                        .iter()
                        .any(|folder| resolved(Path::new(entry)).starts_with(folder))
                })
            {
                return Err(format!(
                    "{} (the mod's library search path {entry} is a folder its provider named)",
                    provider.refusal
                ));
            }
        }
        Ok(())
    }
}

/// Linux: no staged file may stand in for a system library the game loads. `staged` are the files
/// this build installs beside the game; `game` are the prebuilt game's executable and libraries.
/// A staged file the game would load instead: named as, or with the soname of, a library the
/// game needs and doesn't ship (`$ORIGIN` comes before the system's folders). The name is checked
/// before the contents: the loader maps segments, and loads files whose sections `object` can't
/// read, so an ELF file it can't read is refused too. A file that isn't ELF can't be loaded.
pub(super) fn shadows(staged: &[PathBuf], game: &[PathBuf]) -> Result<(), String> {
    let name = |file: &Path| {
        file.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    };
    let shipped: BTreeSet<_> = game.iter().filter_map(|file| name(file)).collect();
    let mut system = BTreeSet::new();
    for file in game {
        system.extend(
            elf_dynamic(file)?
                .needed
                .into_iter()
                .filter(|needed| !shipped.contains(needed)),
        );
    }
    let stand_in = |file: &Path, library: &str| {
        format!(
            "Native runtime output {} would stand in for {library}, a system library the game loads",
            file.display()
        )
    };
    for file in staged {
        if let Some(library) = name(file).filter(|name| system.contains(name)) {
            return Err(stand_in(file, &library));
        }
        let mut magic = [0; 4];
        if fs::File::open(file)
            .and_then(|mut opened| std::io::Read::read_exact(&mut opened, &mut magic))
            .is_err()
            || magic != *b"\x7fELF"
        {
            continue;
        }
        let dynamic = elf_dynamic(file).map_err(|error| {
            format!(
                "Native runtime output {} is an unreadable native library: {error}",
                file.display()
            )
        })?;
        if let Some(soname) = dynamic.soname.filter(|soname| system.contains(soname)) {
            return Err(stand_in(file, &soname));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_outputs_exclude_host_tools_and_preserve_native_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        // read_dir returns canonical-prefixed paths on Windows. Match that representation
        // without canonicalizing individual files, which would erase Unix aliases.
        fs::create_dir(&target).unwrap();
        let target = target.canonicalize().unwrap();
        let library = target.join("libnative.so.1");
        fs::write(&library, b"native").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&library, target.join("libnative.so")).unwrap();
        let host = dir.path().join("host.so");
        fs::write(&host, b"host").unwrap();
        let messages = dir.path().join("messages");
        let rows = [
            serde_json::json!({"reason":"build-script-executed","package_id":"runtime","linked_libs":[],"linked_paths":[format!("native={}",target.display())]}),
            serde_json::json!({"reason":"compiler-artifact","package_id":"host","filenames":[host],"target":{"kind":["proc-macro"]}}),
        ];
        fs::write(
            &messages,
            rows.iter()
                .map(|row| row.to_string() + "\n")
                .collect::<String>(),
        )
        .unwrap();
        let files = Outputs::read(&messages)
            .unwrap()
            .runtime(&BTreeSet::from(["runtime".into()]), &target)
            .unwrap();
        assert!(files.contains(&library));
        assert!(!files.contains(&host));
        #[cfg(unix)]
        assert!(files.contains(&target.join("libnative.so")));
    }
    #[test]
    fn escaping_and_conflicting_runtime_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::create_dir_all(target.join("one")).unwrap();
        fs::create_dir_all(target.join("two")).unwrap();
        let one = target.join("one/library.so");
        let two = target.join("two/library.so");
        fs::write(&one, b"one").unwrap();
        fs::write(&two, b"two").unwrap();
        let mut outputs = Outputs {
            scripts: vec![],
            libraries: vec![("runtime".into(), vec![one, two])],
            errors: vec![],
        };
        let runtime = BTreeSet::from(["runtime".into()]);
        assert!(outputs
            .runtime(&runtime, &target)
            .unwrap_err()
            .contains("Conflicting"));
        let outside = dir.path().join("outside.so");
        fs::write(&outside, b"outside").unwrap();
        outputs.libraries[0].1 = vec![outside];
        assert!(outputs
            .runtime(&runtime, &target)
            .unwrap_err()
            .contains("escapes"));
        outputs.libraries.clear();
        outputs.scripts = vec![("runtime".into(), vec![], vec!["native=relative".into()])];
        assert!(outputs
            .runtime(&runtime, &target)
            .unwrap_err()
            .contains("relative"));
    }

    #[test]
    fn an_sdk_provider_copy_must_link_system_libraries_only() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let out = target.join("build/out");
        let system = dir.path().join("system");
        fs::create_dir_all(&out).unwrap();
        fs::create_dir_all(&system).unwrap();
        let provider = super::super::registry_inventory::Provider {
            id: "alsa-sys".into(),
            refusal: "Native library alsa: mod package alsa-sys 0.3.1 would compile a second provider of SDK package alsa-sys 0.3.1".into(),
        };
        let check = |libraries: &[&str], paths: &[&Path]| {
            Outputs {
                scripts: vec![(
                    "alsa-sys".into(),
                    libraries.iter().map(|&library| library.into()).collect(),
                    paths
                        .iter()
                        .map(|path| format!("native={}", path.display()))
                        .collect(),
                )],
                libraries: vec![],
                errors: vec![],
            }
            .system_providers(std::slice::from_ref(&provider), &target, &[], &[])
        };
        // No library: nothing for the ELF check (below) to share.
        check(&[], &[]).unwrap();
        check(&[], &[&system]).unwrap();
        // A library it compiles, or ships in its own source, is a second copy of the game's.
        for error in [
            check(&["static=ring_core"], &[]),
            check(&["static:+whole-archive=ring_core"], &[]),
            check(&["asound"], &[&out]),
        ] {
            let error = error.unwrap_err();
            assert!(
                error.contains("second provider of SDK package alsa-sys 0.3.1"),
                "{error}"
            );
        }
        let none = Outputs {
            scripts: vec![],
            libraries: vec![],
            errors: vec![],
        };
        assert!(none
            .system_providers(&[provider], &target, &[], &[])
            .unwrap_err()
            .contains("no build script output"));
    }

    /// Real ELF fixtures: `libfake` as a shared library (soname `libfake.so.1`) in `shared/` and as
    /// an archive in `static/`, and libraries linked against either, as a provider's `-lfake` is.
    #[cfg(target_os = "linux")]
    struct Fake {
        _dir: tempfile::TempDir,
        root: PathBuf,
    }

    #[cfg(target_os = "linux")]
    impl Fake {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            for folder in ["target", "shared", "static", "staged"] {
                fs::create_dir_all(root.join(folder)).unwrap();
            }
            fs::write(root.join("fake.c"), "int fake(void) { return 1; }\n").unwrap();
            fs::write(
                root.join("user.c"),
                "int fake(void);\nint user(void) { return fake(); }\n",
            )
            .unwrap();
            let fake = Self { _dir: dir, root };
            let soname = "-Wl,-soname,libfake.so.1";
            fake.run(
                "cc",
                &[
                    "-shared",
                    "-fPIC",
                    soname,
                    "-o",
                    "shared/libfake.so",
                    "fake.c",
                ],
            );
            fake.run("cc", &["-c", "-fPIC", "-o", "fake.o", "fake.c"]);
            fake.run("ar", &["rcs", "static/libfake.a", "fake.o"]);
            fake
        }

        fn run(&self, program: &str, args: &[&str]) {
            let status = std::process::Command::new(program)
                .args(args)
                .current_dir(&self.root)
                .status()
                .unwrap();
            assert!(status.success(), "{program} {args:?}");
        }

        /// `lib<name>.so`, calling `fake()` and linked with `-L <search> -lfake`.
        fn library(&self, name: &str, search: &str, extra: &[&str]) -> PathBuf {
            let file = format!("lib{name}.so");
            let mut args = vec![
                "-shared",
                "-fPIC",
                "-o",
                &file,
                "user.c",
                "-Wl,--no-as-needed",
            ];
            args.extend(["-L", search, "-lfake"]);
            args.extend(extra);
            self.run("cc", &args);
            self.root.join(file)
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_sdk_provider_copy_must_need_the_shared_library_the_game_needs() {
        let fake = Fake::new();
        let rpath = format!("-Wl,-rpath,{}", fake.root.join("shared").display());
        let (mod_shared, mod_static, mod_rpath, game_shared, game_static) = (
            fake.library("mod_shared", "shared", &[]),
            fake.library("mod_static", "static", &[]),
            fake.library("mod_rpath", "shared", &[&rpath]),
            fake.library("game_shared", "shared", &[]),
            fake.library("game_static", "static", &[]),
        );
        let provider = super::super::registry_inventory::Provider {
            id: "fake-sys".into(),
            refusal: "Native library fake: mod package fake-sys 1.0.0 would compile a second provider of SDK package fake-sys 1.0.0".into(),
        };
        // `built`: each file with the providers linked into it.
        let check = |libraries: &[&str], search: &str, built: &[(&Path, bool)], game: &Path| {
            let built: Vec<_> = built
                .iter()
                .map(|&(file, linked)| {
                    let providers = linked.then(|| "fake-sys".to_owned());
                    (file.to_path_buf(), providers.into_iter().collect())
                })
                .collect();
            Outputs {
                scripts: vec![(
                    "fake-sys".into(),
                    libraries.iter().map(|&library| library.into()).collect(),
                    vec![format!("native={}", fake.root.join(search).display())],
                )],
                libraries: vec![],
                errors: vec![],
            }
            .system_providers(
                std::slice::from_ref(&provider),
                &fake.root.join("target"),
                &built,
                &[game.to_path_buf()],
            )
        };
        // Both need the one shared libfake.so.1, from no search path of the mod's own.
        check(&["fake"], "shared", &[(&mod_shared, true)], &game_shared).unwrap();
        // A library this build linked without the provider (horizon_patch) need not need it.
        check(
            &["fake"],
            "shared",
            &[(&mod_shared, true), (&mod_static, false)],
            &game_shared,
        )
        .unwrap();
        // A record naming no library (rayon-core's `links`) has nothing to share.
        check(&[], "static", &[(&mod_static, true)], &game_static).unwrap();
        for error in [
            // The same bare `-lfake` record, but the linker took the archive: no DT_NEEDED.
            check(&["fake"], "static", &[(&mod_static, true)], &game_shared),
            // The game's own copy is static (hidapi's static backend): nothing to share.
            check(&["fake"], "shared", &[(&mod_shared, true)], &game_static),
            // The mod would load its provider's library, not the game's.
            check(&["fake"], "shared", &[(&mod_rpath, true)], &game_shared),
            // The provider's library took the archive; another built library needing the shared
            // copy doesn't make it shared.
            check(
                &["fake"],
                "static",
                &[(&mod_static, true), (&mod_shared, false)],
                &game_shared,
            ),
        ] {
            let error = error.unwrap_err();
            assert!(error.contains("mod package fake-sys 1.0.0"), "{error}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_staged_file_may_stand_in_for_a_system_library_the_game_loads() {
        let fake = Fake::new();
        let game = fake.library("game", "shared", &[]);
        let mod_library = fake.library("mod", "shared", &[]);
        let staged = |name: &str| {
            let file = fake.root.join("staged").join(name);
            fs::copy(fake.root.join("shared/libfake.so"), &file).unwrap();
            file
        };
        // The game needs libfake.so.1, which the SDK doesn't ship: a system library.
        let game_alone = std::slice::from_ref(&game);
        shadows(std::slice::from_ref(&mod_library), game_alone).unwrap();
        // Another dependency's bundled copy, by its file name or by its soname.
        for file in [staged("libfake.so.1"), staged("libbundled.so")] {
            let error = shadows(&[mod_library.clone(), file], game_alone).unwrap_err();
            assert!(error.contains("would stand in for libfake.so.1"), "{error}");
        }
        // The loader maps segments, not sections: an intact ELF header whose section table
        // `object` can't read still loads. A reserved name is refused whatever the contents, and
        // any other such file is refused as unreadable.
        let unreadable = |name: &str| {
            let file = staged(name);
            let mut bytes = fs::read(&file).unwrap();
            bytes[0x28..0x30].copy_from_slice(&u64::MAX.to_le_bytes()); // e_shoff
            fs::write(&file, bytes).unwrap();
            assert!(elf_dynamic(&file).is_err());
            file
        };
        let error = shadows(&[unreadable("libfake.so.1")], game_alone).unwrap_err();
        assert!(error.contains("would stand in for libfake.so.1"), "{error}");
        let error = shadows(&[unreadable("libother.so")], game_alone).unwrap_err();
        assert!(error.contains("unreadable native library"), "{error}");
        // A file that isn't ELF can't be loaded as a library.
        let text = fake.root.join("staged/libtext.so");
        fs::write(&text, "INPUT(-lfake)").unwrap();
        shadows(&[text], game_alone).unwrap();
        // The SDK ships that file itself: the game loads it from beside the executable anyway.
        let sdk = fake.root.join("sdk");
        fs::create_dir_all(&sdk).unwrap();
        let shipped = sdk.join("libfake.so.1");
        fs::copy(fake.root.join("shared/libfake.so"), &shipped).unwrap();
        shadows(&[staged("libfake.so.1")], &[game, shipped]).unwrap();
    }

    #[test]
    fn malformed_message_keeps_the_rest_of_the_raw_log() {
        let input = b"plain stdout\r\n{\"reason\":\"build-finished\"}\nlast";
        let mut raw = Vec::new();
        assert!(Outputs::stream(&input[..], &mut raw, |_| {}).is_err());
        assert_eq!(raw, input);
    }

    #[test]
    fn stream_mirrors_compiler_messages_before_eof_and_preserves_raw_jsonl() {
        use std::sync::mpsc;

        struct ChannelReader {
            rx: mpsc::Receiver<Vec<u8>>,
            buf: Vec<u8>,
            pos: usize,
        }
        impl std::io::Read for ChannelReader {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                while self.pos >= self.buf.len() {
                    match self.rx.recv() {
                        Ok(next) => {
                            self.buf = next;
                            self.pos = 0;
                        }
                        Err(_) => return Ok(0),
                    }
                }
                let n = out.len().min(self.buf.len() - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        let first =
            r#"{"reason":"compiler-message","message":{"rendered":"warning: unused variable\n"}}"#;
        let second = r#"{"reason":"compiler-artifact","package_id":"demo 0.1.0","filenames":["/tmp/libdemo.so"],"target":{"kind":["dylib"]}}"#;
        let (tx, rx) = mpsc::channel();
        let (seen_tx, seen_rx) = mpsc::channel();

        let worker = std::thread::spawn(move || {
            let mut raw = Vec::new();
            let outputs = Outputs::stream(
                std::io::BufReader::new(ChannelReader {
                    rx,
                    buf: Vec::new(),
                    pos: 0,
                }),
                &mut raw,
                |rendered| {
                    seen_tx.send(rendered.to_owned()).unwrap();
                },
            )
            .unwrap();
            (outputs, String::from_utf8(raw).unwrap())
        });

        // Send only the first line and keep the channel open (not EOF): the rendered diagnostic
        // must arrive before the second line or EOF.
        tx.send(format!("{first}\n").into_bytes()).unwrap();
        assert_eq!(
            seen_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            "warning: unused variable\n"
        );
        tx.send(format!("{second}\n").into_bytes()).unwrap();
        drop(tx);

        let (outputs, raw) = worker.join().unwrap();
        assert_eq!(raw, format!("{first}\n{second}\n"));
        assert_eq!(outputs.errors, vec!["warning: unused variable\n"]);
        assert_eq!(outputs.libraries.len(), 1);
    }
}
