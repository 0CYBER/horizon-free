//! Java discovery and execution for the vanilla exporters. They call Mojang's own code, so they
//! stay Java; everything around them is here.

use std::cmp::Reverse;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub struct Jdk {
    pub javac: PathBuf,
    pub java: PathBuf,
}

const TIMEOUT: Duration = Duration::from_secs(3600);

/// Options for every JVM preparing starts (the exporters, the data generator, javac with `-J`).
/// They are short batch jobs that run side by side: the C2 compiler's background work costs
/// more CPU than it wins back, and the serial collector keeps their heaps small. Measured on the
/// pinned jars, a fresh preparation took 105 s with the defaults and 63-66 s with these, same
/// output; the serial collector was as fast as the parallel one and its JVMs together took
/// 1.25 GB instead of 2 GB.
pub(crate) const BATCH_OPTIONS: [&str; 2] = ["-XX:TieredStopAtLevel=1", "-XX:+UseSerialGC"];

/// The variables a JVM reads extra options from. A collector chosen there, such as a player's
/// global `-XX:+UseZGC`, stops a JVM started with [`BATCH_OPTIONS`]: "Multiple garbage collectors
/// selected" (#10067).
const JVM_OPTION_VARS: [&str; 3] = ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"];

/// Exporters and JDK probes write to pipes or log files: on Windows they open no terminal. They
/// run with [`BATCH_OPTIONS`] alone, whatever options the player's environment sets for Java.
pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    for var in JVM_OPTION_VARS {
        command.env_remove(var);
    }
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

/// `command` with stdin as a pipe for the parent to drop: the child reads
/// EOF at once, and the spawn never touches the null device (#20719).
fn dropped_pipe(mut command: Command) -> Command {
    command.stdin(Stdio::piped());
    command
}

fn executable(dir: &Path, name: &str) -> PathBuf {
    dir.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    })
}

/// `fs::canonicalize`, without the `\\?\` prefix it gives a Windows drive path: the
/// home goes into `JAVA_HOME` and the PATH of preparers, whose lookups don't take it.
fn real_path(path: PathBuf) -> PathBuf {
    let real = fs::canonicalize(&path).unwrap_or(path);
    if cfg!(windows) {
        without_verbatim(real)
    } else {
        real
    }
}

fn without_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// Resolve compiler symlinks before picking its sibling runtime. The first `java` on the
/// PATH may be an older, runtime-only install; it must not be paired with a newer `javac`.
fn path_homes(path: &OsStr, tool: &str) -> Vec<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| executable(&dir, tool))
        .filter(|javac| javac.is_file())
        .map(real_path)
        .filter_map(|javac| {
            let bin = javac.parent()?;
            // macOS's system tools are dispatchers, not a JDK home: JAVA_HOME=/usr
            // makes them call themselves. /usr/libexec/java_home finds the actual JDK.
            if bin.file_name()? != "bin"
                || (cfg!(target_os = "macos") && bin == Path::new("/usr/bin"))
            {
                return None;
            }
            Some(bin.parent()?.to_path_buf())
        })
        .collect()
}

/// The major version `javac -version` or `java -version` reports, including Java 8's `1.8`.
/// The probe's stdin is a dropped pipe, not the null device: on Windows
/// installs whose null driver is stopped, opening NUL for the child fails
/// the spawn outright (`failed to open NUL device for child stdin`), so a
/// working Java read as missing (#20719). A pipe the parent drops reads
/// as EOF, like NUL.
fn tool_major(
    program: &Path,
    name: &str,
    probe: &dyn Fn(Command) -> std::io::Result<Output>,
) -> Result<u32, String> {
    let mut cmd = command(program);
    cmd.arg("-version");
    let output = probe(dropped_pipe(cmd)).map_err(|e| format!("{}: {e}", program.display()))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    // macOS ships /usr/bin/java and /usr/bin/javac as placeholders.
    if text.contains("Unable to locate a Java Runtime") {
        return Err(format!(
            "{} is macOS's placeholder (no Java installed)",
            program.display()
        ));
    }
    if !output.status.success() {
        return Err(format!(
            "{} -version failed ({}): {}",
            program.display(),
            output.status,
            text.trim()
        ));
    }
    let marker = if name == "javac" { "javac" } else { "version" };
    let version = text
        .split_whitespace()
        .skip_while(|w| *w != marker)
        .nth(1)
        .ok_or_else(|| {
            format!(
                "{} -version printed no version: {}",
                program.display(),
                text.trim()
            )
        })?;
    let mut parts = version.trim_matches('"').split(['.', '-', '+', '_']);
    let first: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    Ok(if first == 1 {
        parts.next().and_then(|p| p.parse().ok()).unwrap_or(0)
    } else {
        first
    })
}

/// The folders JDK installers and tools put JDKs in, each JDK one folder below (#666: a
/// player installed Java 25 but JAVA_HOME and the PATH still named an older one).
fn jdk_parents() -> Vec<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut parents = Vec::new();
    if cfg!(windows) {
        let vendors = [
            "Eclipse Adoptium",
            "Java",
            "Microsoft",
            "Zulu",
            "BellSoft",
            "Amazon Corretto",
            "Semeru",
            "OpenJDK",
        ];
        for base in ["ProgramFiles", "ProgramW6432"].into_iter().filter_map(var) {
            parents.extend(vendors.iter().map(|v| base.join(v)));
        }
    } else if cfg!(target_os = "macos") {
        parents.push(PathBuf::from("/Library/Java/JavaVirtualMachines"));
        parents.extend(
            home.iter()
                .map(|h| h.join("Library/Java/JavaVirtualMachines")),
        );
    } else {
        parents.extend(["/usr/lib/jvm", "/usr/java", "/usr/local/lib/jvm"].map(PathBuf::from));
    }
    parents.extend(
        home.iter()
            .flat_map(|h| [h.join(".jdks"), h.join(".sdkman/candidates/java")]),
    );
    parents
}

/// `home` as text and numbers in turn, so that `jdk-21.0.10` sorts after `jdk-21.0.9`.
pub fn by_number(home: &Path) -> Vec<(String, u64)> {
    let mut parts = vec![(String::new(), 0u64)];
    let mut in_number = false;
    for c in home.to_string_lossy().chars() {
        let last = parts.last_mut().expect("starts with one part");
        match c.to_digit(10) {
            Some(digit) => last.1 = last.1.saturating_mul(10).saturating_add(digit.into()),
            None if in_number => parts.push((c.to_string(), 0)),
            None => last.0.push(c),
        }
        in_number = c.is_ascii_digit();
    }
    parts
}

/// The JDKs (folders with `bin/javac`) one level below `parents`; a macOS bundle's home is
/// its `Contents/Home`. Those named for `major` come first, then the others newest name first.
fn installed_jdks(parents: &[PathBuf], major: i64, tool: &str) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = parents
        .iter()
        .filter_map(|parent| fs::read_dir(parent).ok())
        .flatten()
        .flatten()
        .map(|entry| {
            let bundle = entry.path().join("Contents/Home");
            if bundle.is_dir() {
                bundle
            } else {
                entry.path()
            }
        })
        .filter(|home| executable(&home.join("bin"), tool).is_file())
        .collect();
    let named = |home: &Path| {
        home.iter().any(|part| {
            part.to_string_lossy()
                .split(|c: char| !c.is_ascii_digit())
                .any(|n| n == major.to_string())
        })
    };
    homes.sort_by_cached_key(|home| Reverse((named(home), by_number(home), home.clone())));
    homes.dedup();
    homes
}

/// The Java runtimes the official launcher downloaded into `runtime` (a game directory's
/// `runtime` folder: `<component>/<platform>/<component>/`, a macOS one in `jre.bundle`).
pub fn minecraft_runtimes(runtime: &Path) -> Vec<PathBuf> {
    let children = |dir: &Path| -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = fs::read_dir(dir)
            .map(|entries| entries.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        paths.sort();
        paths
    };
    let mut homes = Vec::new();
    for component in children(runtime) {
        for platform in children(&component) {
            homes.extend(runtime_home(
                &platform.join(component.file_name().unwrap_or_default()),
            ));
        }
    }
    homes
}

/// The Java home of one runtime the official launcher laid out at `dir`
/// (`<component>/<platform>/<component>/`): a macOS one keeps it in `jre.bundle/Contents/Home`.
/// None when neither has `bin/java`.
pub fn runtime_home(dir: &Path) -> Option<PathBuf> {
    [dir.join("jre.bundle/Contents/Home"), dir.to_path_buf()]
        .into_iter()
        .find(|home| executable(&home.join("bin"), "java").is_file())
}

/// Finds a JDK whose compiler and runtime are both at least `major`, the version
/// research-lock.json pins: `JAVA_HOME`, else JDKs on the PATH, else, on macOS, the JDK
/// `/usr/libexec/java_home -v <major>` reports, else the homes in `more` (the launcher's pick,
/// Minecraft's own runtimes), else the folders installers use (`jdk_parents`).
pub fn find(major: i64, more: &[PathBuf]) -> Result<Jdk, String> {
    find_with_probe(major, more, true, &|mut cmd| cmd.output())
}

/// Finds a compatible runtime; precompiled exporters do not need javac.
pub fn find_runtime(major: i64, more: &[PathBuf]) -> Result<Jdk, String> {
    find_with_probe(major, more, false, &|mut cmd| cmd.output())
}

/// As [`find`] (or [`find_runtime`] when `compiler` is false), with the caller
/// supervising the version probes and macOS's Java home lookup.
pub fn find_with_probe(
    major: i64,
    more: &[PathBuf],
    compiler: bool,
    probe: &dyn Fn(Command) -> std::io::Result<Output>,
) -> Result<Jdk, String> {
    let tool = if compiler { "javac" } else { "java" };
    let need = format!(
        "Java {major} is needed ({tool}, e.g. Eclipse Temurin {major}). \
         Install it, or set JAVA_HOME to it, and try again."
    );
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("JAVA_HOME").filter(|h| !h.is_empty()) {
        let bin = Path::new(&home).join("bin");
        candidates.push((
            executable(&bin, "javac"),
            executable(&bin, "java"),
            "JAVA_HOME",
        ));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for home in path_homes(&path, tool) {
            let bin = home.join("bin");
            candidates.push((executable(&bin, "javac"), executable(&bin, "java"), "PATH"));
        }
    }
    if cfg!(target_os = "macos") {
        let mut cmd = command("/usr/libexec/java_home");
        cmd.args(["-v", &major.to_string()]).stderr(Stdio::null());
        if let Ok(out) = probe(cmd) {
            let home = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !home.is_empty() {
                let bin = Path::new(&home).join("bin");
                candidates.push((
                    executable(&bin, "javac"),
                    executable(&bin, "java"),
                    "/usr/libexec/java_home",
                ));
            }
        }
    }
    for home in more {
        let bin = home.join("bin");
        candidates.push((
            executable(&bin, "javac"),
            executable(&bin, "java"),
            "Minecraft's Java",
        ));
    }
    for home in installed_jdks(&jdk_parents(), major, tool) {
        let bin = home.join("bin");
        candidates.push((
            executable(&bin, "javac"),
            executable(&bin, "java"),
            "an installed JDK",
        ));
    }
    let mut problems = Vec::new();
    for (javac, java, from) in candidates {
        if (compiler && !javac.is_file()) || !java.is_file() {
            problems.push(format!(
                "{from} ({}) has no compatible Java tools",
                javac.parent().unwrap().display()
            ));
            continue;
        }
        let checked = [(&javac, "javac"), (&java, "java")]
            .into_iter()
            .filter(|(_, name)| compiler || *name == "java")
            .try_for_each(|(program, name)| {
                let found = tool_major(program, name, probe)?;
                if i64::from(found) >= major {
                    Ok(())
                } else {
                    Err(format!("{name} {found} ({})", program.display()))
                }
            });
        match checked {
            // Absolute: the exporters run in another working directory, where a relative
            // `JAVA_HOME`, `--java-home` or `PATH` entry would name nothing.
            Ok(()) => {
                return Ok(Jdk {
                    javac: std::path::absolute(&javac).unwrap_or(javac),
                    java: std::path::absolute(&java).unwrap_or(java),
                });
            }
            Err(e) => problems.push(format!("{from}: {e}")),
        }
    }
    if problems.is_empty() {
        Err(format!("{need} No {tool} was found."))
    } else {
        Err(format!("{need} Found: {}.", problems.join("; ")))
    }
}

/// Add a repair hint only for a failure the exporter actually reported.
pub(crate) fn export_failure(error: String, java: &Path, log: &Path) -> String {
    // An incomplete JDK can still pass `java -version`. Diagnose its actual failure,
    // rather than requiring one vendor's runtime layout from every Java installation.
    let mut bytes = Vec::new();
    let read = fs::File::open(log).and_then(|file| file.take(64 * 1024).read_to_end(&mut bytes));
    if read.is_ok()
        && String::from_utf8_lossy(&bytes).lines().any(|line| {
            let missing = [
                "java.io.FileNotFoundException: ",
                "java.nio.file.NoSuchFileException: ",
            ]
            .into_iter()
            .find_map(|exception| line.split_once(exception).map(|(_, path)| path));
            missing.is_some_and(|path| {
                ["/lib/tzdb.dat", r"\lib\tzdb.dat"]
                    .into_iter()
                    .filter_map(|name| path.split_once(name).map(|(_, rest)| rest))
                    .any(|rest| rest.is_empty() || rest.starts_with(" ("))
            })
        })
    {
        return format!(
            "{error}\nJava at {} cannot load its timezone data (lib/tzdb.dat). \
             Repair that Java installation or select another compatible Java runtime.",
            java.display()
        );
    }
    error
}

/// A classpath with the platform's separator.
pub fn classpath<'a>(paths: impl IntoIterator<Item = &'a Path>) -> String {
    let separator = if cfg!(windows) { ";" } else { ":" };
    paths
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(separator)
}

impl Jdk {
    /// The JDK's home, the folder above `bin` (what `JAVA_HOME` names).
    pub fn home(&self) -> PathBuf {
        self.java
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    /// `javac --release <major> -proc:none` with Python's `subprocess.run(..., check=True,
    /// stdout=log, stderr=STDOUT, timeout=3600)`.
    pub fn javac(&self, major: i64, args: &[String], log: &fs::File) -> Result<(), String> {
        let mut command = command(&self.javac);
        command
            .args(BATCH_OPTIONS.map(|option| format!("-J{option}")))
            .args(["--release", &major.to_string(), "-proc:none"])
            .args(args);
        run(command, log)
    }

    pub fn java(&self, args: &[String], cwd: Option<&Path>, log: &fs::File) -> Result<(), String> {
        let mut command = command(&self.java);
        command.args(BATCH_OPTIONS).args(args);
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        run(command, log)
    }
}

fn run(command: Command, log: &fs::File) -> Result<(), String> {
    let out = log.try_clone().map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let program = Path::new(command.get_program())
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // A dropped pipe, not the null device, for the same reason as
    // `tool_major`'s probe (#20719).
    let mut child = dropped_pipe(command)
        .stdout(out)
        .stderr(err)
        .spawn()
        .map_err(|e| format!("Cannot start {program}: {e}"))?;
    drop(child.stdin.take());
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("{program} failed ({status})"))
            };
        }
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} took over an hour and was stopped"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn stdin_is_pipe() -> bool {
        use std::os::unix::fs::FileTypeExt;
        fs::metadata("/dev/stdin").is_ok_and(|m| m.file_type().is_fifo())
    }

    #[cfg(windows)]
    fn stdin_is_pipe() -> bool {
        use std::os::windows::io::AsRawHandle;
        extern "system" {
            fn GetFileType(handle: *mut std::ffi::c_void) -> u32;
        }
        // FILE_TYPE_PIPE
        unsafe { GetFileType(std::io::stdin().as_raw_handle() as *mut _) == 3 }
    }

    #[cfg(not(any(unix, windows)))]
    fn stdin_is_pipe() -> bool {
        false
    }

    /// Re-exec'd as the fake Java tool: records whether stdin is a pipe and
    /// how many bytes it yields before EOF, within a deadline, so an
    /// undropped pipe fails fast instead of hanging the suite.
    #[test]
    fn fake_tool_records_stdin() {
        let Ok(marker) = std::env::var("HORIZON_TEST_FAKE_TOOL_STDIN") else {
            return;
        };
        let pipe = stdin_is_pipe();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 512];
            let mut total = 0u64;
            let result = loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break Ok(total),
                    Ok(n) => total += n as u64,
                    Err(e) => break Err(e.to_string()),
                }
            };
            let _ = tx.send(result);
        });
        let verdict = match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(n)) => format!("pipe={pipe} bytes={n}"),
            Ok(Err(_)) => "read-error".to_string(),
            Err(_) => "blocked".to_string(),
        };
        let _ = fs::write(&marker, &verdict);
        eprintln!("javac 21.0.1");
        std::process::exit(if verdict.starts_with("pipe=") { 0 } else { 3 });
    }

    /// #20719: both spawn paths give the tool a dropped pipe for stdin — a
    /// pipe (the null device fails the spawn on some Windows installs) whose
    /// write end is already gone (the tool reads EOF, never blocks).
    #[test]
    #[ignore = "daily"]
    fn probes_and_tools_get_a_dropped_pipe_for_stdin() {
        let dir = std::env::temp_dir().join(format!("horizon-java-stdin-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("stdin.txt");
        let exe = std::env::current_exe().unwrap();
        let recorded = |what: &str| {
            let text = fs::read_to_string(&marker)
                .unwrap_or_else(|e| panic!("{what}: fake tool left no record: {e}"));
            assert_eq!(text, "pipe=true bytes=0", "{what}: {text}");
            fs::remove_file(&marker).unwrap();
        };
        // The `run` path, end to end through its dropped pipe. The marker
        // variable is set only for the spawned child, never for this
        // process: a `fake_tool_records_stdin` running here concurrently
        // would otherwise see it and exit the whole suite.
        let mut tool = command(&exe);
        tool.env("HORIZON_TEST_FAKE_TOOL_STDIN", &marker);
        tool.args([
            "--exact",
            "java::tests::fake_tool_records_stdin",
            "--nocapture",
        ]);
        let log = fs::File::create(dir.join("tool.log")).unwrap();
        run(tool, &log).unwrap();
        recorded("run");
        // The version probe, through a shim that re-execs the fake tool
        // (the probe's `-version` argument would not parse as libtest's).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let shim = dir.join("javac");
            fs::write(
                &shim,
                format!(
                    "#!/bin/sh\nHORIZON_TEST_FAKE_TOOL_STDIN='{}' exec '{}' --exact \
                     java::tests::fake_tool_records_stdin --nocapture\n",
                    marker.display(),
                    exe.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                tool_major(&shim, "javac", &|mut cmd| cmd.output()).unwrap(),
                21
            );
            recorded("probe");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_timezone_data_explains_which_java_to_repair() {
        let dir = std::env::temp_dir().join(format!("horizon-java-tzdb-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("export.log");
        let java = Path::new("selected-runtime/bin/java");
        for failure in [
            r"Caused by: java.io.FileNotFoundException: C:\Java\jdk-25\lib\tzdb.dat (missing)",
            "Caused by: java.nio.file.NoSuchFileException: /opt/java/lib/tzdb.dat",
            "Caused by: java.nio.file.NoSuchFileException: /opt/java (25)/lib/tzdb.dat",
        ] {
            fs::write(&log, failure).unwrap();
            let error = export_failure("java failed (-1)".into(), java, &log);
            assert!(error.contains("java failed (-1)"), "{error}");
            assert!(error.contains("selected-runtime"), "{error}");
            assert!(error.contains("timezone data"), "{error}");
            assert!(error.contains("Repair"), "{error}");
        }
        fs::remove_file(log).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unrelated_export_failures_keep_their_original_diagnostic() {
        let dir = std::env::temp_dir().join(format!("horizon-java-other-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("export.log");
        for text in [
            "Using tzdb.dat\njava.io.FileNotFoundException: missing-pack.json",
            "java.lang.IllegalStateException: tzdb.dat was mentioned",
            "java.io.FileNotFoundException: /opt/java/lib/not-tzdb.dat.backup",
            "java.io.FileNotFoundException: /pack/tzdb.dat (missing)",
        ] {
            fs::write(&log, text).unwrap();
            assert_eq!(
                export_failure("java failed (-1)".into(), Path::new("java"), &log),
                "java failed (-1)"
            );
        }
        fs::remove_file(&log).unwrap();
        assert_eq!(
            export_failure("java failed (-1)".into(), Path::new("java"), &log),
            "java failed (-1)"
        );
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn jvms_ignore_the_players_global_options() {
        let command = command("java");
        for var in JVM_OPTION_VARS {
            assert!(
                command
                    .get_envs()
                    .any(|(name, value)| name == var && value.is_none()),
                "{var} reaches the JVM"
            );
        }
    }

    #[test]
    fn verbatim_drive_paths_lose_their_prefix() {
        let jdk = r"C:\Program Files\Eclipse Adoptium\jdk-25\bin\javac.exe";
        assert_eq!(
            without_verbatim(PathBuf::from(format!(r"\\?\{jdk}"))),
            PathBuf::from(jdk)
        );
        // A UNC share keeps its verbatim form: stripping it would leave no valid path.
        let unc = r"\\?\UNC\server\jdk\bin\javac.exe";
        assert_eq!(without_verbatim(PathBuf::from(unc)), PathBuf::from(unc));
        assert_eq!(
            without_verbatim(PathBuf::from("/usr/lib/jvm/bin/javac")),
            PathBuf::from("/usr/lib/jvm/bin/javac")
        );
    }

    #[test]
    fn a_later_patch_sorts_after_an_earlier_one() {
        let sorted = [
            "/jvm/java-8-openjdk",
            "/jvm/jdk-9",
            "/jvm/jdk-21",
            "/jvm/jdk-21.0.9",
            "/jvm/jdk-21.0.10+7",
            "/jvm/jdk-25",
        ];
        assert!(sorted.is_sorted_by_key(|home| by_number(Path::new(home))));
    }

    #[test]
    fn installed_jdks_prefer_the_pinned_major() {
        let dir = std::env::temp_dir().join(format!("horizon-prepare-jdks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let parent = dir.join("Eclipse Adoptium");
        for jdk in [
            "jdk-21.0.5.11-hotspot",
            "jdk-25.0.1.8-hotspot",
            "jdk-26.0.0-hotspot",
            "jre-25.0.1",
        ] {
            let bin = parent.join(jdk).join("bin");
            fs::create_dir_all(&bin).unwrap();
            if jdk.starts_with("jdk") {
                fs::write(executable(&bin, "javac"), b"").unwrap();
            }
        }
        // A macOS bundle keeps its home in Contents/Home.
        let bundle = dir.join("JavaVirtualMachines/temurin-25.jdk/Contents/Home");
        fs::create_dir_all(bundle.join("bin")).unwrap();
        fs::write(executable(&bundle.join("bin"), "javac"), b"").unwrap();
        let found = installed_jdks(
            &[
                parent.clone(),
                dir.join("JavaVirtualMachines"),
                dir.join("missing"),
            ],
            25,
            "javac",
        );
        assert_eq!(
            found,
            [
                bundle,
                parent.join("jdk-25.0.1.8-hotspot"),
                parent.join("jdk-26.0.0-hotspot"),
                parent.join("jdk-21.0.5.11-hotspot"),
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn minecraft_runtimes_are_found_in_the_launchers_layout() {
        let dir =
            std::env::temp_dir().join(format!("horizon-prepare-runtimes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let make = |home: PathBuf, javac: bool| {
            fs::create_dir_all(home.join("bin")).unwrap();
            if javac {
                fs::write(executable(&home.join("bin"), "java"), b"").unwrap();
            }
            home
        };
        let gamma = make(
            dir.join("java-runtime-gamma/linux/java-runtime-gamma"),
            true,
        );
        let epsilon = make(
            dir.join(
                "java-runtime-epsilon/mac-os-arm64/java-runtime-epsilon/jre.bundle/Contents/Home",
            ),
            true,
        );
        make(dir.join("jre-legacy/linux/jre-legacy"), false);
        assert_eq!(minecraft_runtimes(&dir), [epsilon, gamma]);
        assert!(minecraft_runtimes(&dir.join("missing")).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_downloaded_runtime_names_its_java_home() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-prepare-runtime-home-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let put_java = |home: &Path| {
            fs::create_dir_all(home.join("bin")).unwrap();
            fs::write(executable(&home.join("bin"), "java"), b"").unwrap();
        };
        // The folder Mojang's download is put in, as the launcher gets it back (#17894).
        let mac = dir.join("java-runtime-epsilon/mac-os-arm64/java-runtime-epsilon");
        put_java(&mac.join("jre.bundle/Contents/Home"));
        assert_eq!(
            runtime_home(&mac),
            Some(mac.join("jre.bundle/Contents/Home"))
        );
        let linux = dir.join("java-runtime-epsilon/linux/java-runtime-epsilon");
        put_java(&linux);
        assert_eq!(runtime_home(&linux), Some(linux.clone()));
        assert_eq!(runtime_home(&dir.join("missing")), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
