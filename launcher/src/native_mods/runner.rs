//! Build log, cache leases, cancellation, subprocess execution, and diagnostic parsing.
use super::*;

/// The build's log, kept until the next build.
pub fn log_path() -> PathBuf {
    root().join("build.log")
}

/// Makes the build log fresh for a new attempt: its folder made, the last build's log
/// emptied. The error says why it couldn't, so the Build log page can show it instead of
/// the old file's contents.
pub fn clear_log() -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    fs::write(log_path(), "").map_err(|e| format!("{}: {e}", log_path().display()))?;
    if let Err(error) = fs::remove_dir_all(root().join("compile-diagnostics")) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log_warning(&error.to_string());
        }
    }
    Ok(())
}

/// Starts a build attempt's log from the window: [`clear_log`] under the build lease, so a
/// build or cleanup already holding it keeps its log, result included (#18469). `Ok(false)`
/// when one does: the attempt waits for it and starts its log once it has the lease.
pub fn begin_log() -> Result<bool, String> {
    match crate::native_cache::Cache::acquire(&backend::build_dir()) {
        Err(crate::native_cache::Error::Busy) => Ok(false),
        // Any other failure is the build's to report; the log is still this attempt's.
        _lease => clear_log().map(|()| true),
    }
}

/// Appends `message` (with a newline) to the build log, so a failure that happens before any
/// command runs is still recorded.
pub fn append_log(message: &str) -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| format!("{}: {e}", root().display()))?;
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map_err(|e| format!("{}: {e}", log_path().display()))?;
    writeln!(log, "{message}").map_err(|e| e.to_string())
}

/// Stable step IDs make the planning breakdown comparable between builds and languages.
pub(super) fn timed(step: &str, since: std::time::Instant) -> Result<(), String> {
    append_log(&trf(
        "{step}: {ms} ms",
        &[
            ("step", step),
            (
                "ms",
                &format!("{:.3}", since.elapsed().as_secs_f64() * 1000.0),
            ),
        ],
    ))
}

/// Records the whole attempt, including selection or export after compilation, once it has the
/// build lease ([`lease`]).
pub(super) fn logged<T, E: From<String>>(
    said: impl Fn(&E) -> String,
    progress: &dyn Fn(Step),
    build: impl FnOnce(Result<&crate::native_cache::Cache, &str>) -> Result<T, E>,
) -> Result<T, E> {
    match lease(progress) {
        Ok(cache) => logged_then(said, cache, build, |result| result, clean_up),
        Err(cancelled) => Err(cancelled.into()),
    }
}

/// The build lease, waited for while another build, a cache cleanup or Settings → Storage holds
/// it: the build says what it waits for, and Stop ends the wait with [`CANCELLED`] (#19294). Any
/// other failure only stops cleanup for explicit builds, and is theirs to tell: automatic
/// selection requires a held cache for its catalog and can refuse instead of accessing an
/// unsafe tree.
pub(super) fn lease(
    progress: &dyn Fn(Step),
) -> Result<Result<crate::native_cache::Cache, String>, String> {
    let mut waiting = false;
    loop {
        match crate::native_cache::Cache::acquire(&backend::build_dir()) {
            // Stop pressed as the holder let go still ends the build here, before anything.
            Ok(cache) => {
                check_cancelled()?;
                return holding_cargo_home(cache, progress);
            }
            Err(crate::native_cache::Error::Busy) => {}
            Err(error) => return Ok(Err(cache_error(error))),
        }
        if !waiting {
            waiting = true;
            progress(Step::Busy);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// The build lease `cache`, also holding the moved Cargo home when this build folder's builds run
/// Cargo there (#16702): every build folder of the account shares that home, so another one's
/// Storage clear or eviction must leave it while this build lasts. The build lets go of it before
/// its own cleanup ([`logged_then`]). A cleanup deleting it right now is waited for, as the lease
/// is; a home that can't be locked is told as a lease that can't be taken.
pub(super) fn holding_cargo_home(
    cache: crate::native_cache::Cache,
    progress: &dyn Fn(Step),
) -> Result<Result<crate::native_cache::Cache, String>, String> {
    let mut waiting = false;
    loop {
        match crate::rust_toolchain::share_moved_cargo_home() {
            Ok(home) => return Ok(Ok(cache.holding(home))),
            Err(crate::native_cache::Error::Busy) => {}
            Err(error) => return Ok(Err(cache_error(error))),
        }
        if !waiting {
            waiting = true;
            progress(Step::Busy);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Stamps shared build caches after an attempt, inside its lease, without evicting.
pub(super) fn clean_up(cache: &crate::native_cache::Cache) {
    crate::storage::eviction::after_build_logged(cache, log_warning)
}

/// [`logged`] with the `cache` [`lease`] gave, handing the result to `deliver` as soon as it is
/// logged, before `cleanup` runs under the same build lease: the window shows it without waiting
/// for the cleanup (#18669). Returns what `deliver` returned, once the cleanup has ended.
pub(super) fn logged_then<T, E: From<String>, R>(
    said: impl Fn(&E) -> String,
    cache: Result<crate::native_cache::Cache, String>,
    build: impl FnOnce(Result<&crate::native_cache::Cache, &str>) -> Result<T, E>,
    deliver: impl FnOnce(Result<T, E>) -> R,
    cleanup: impl FnOnce(&crate::native_cache::Cache),
) -> R {
    if let Err(error) = clear_log() {
        return deliver(Err(error.into()));
    }
    if let Err(warning) = &cache {
        log_warning(warning);
    }
    let result = build(cache.as_ref().map_err(String::as_str));
    // The result is written first: the cleanup below can take long on big caches.
    match &result {
        Ok(_) => {
            let _ = append_log("Build completed.");
        }
        Err(error) => {
            let _ = append_log(&format!("The build failed: {}", said(error)));
        }
    }
    let delivered = deliver(result);
    // Keep this build lease through installation/export, including failed builds. It does not
    // exclude independent game starts; automatic trimming can conservatively retain the cache.
    // The cleanup only touches the build caches, never `versions/` where a client build is
    // installed, so a game Build and play starts from the delivered result is out of its reach.
    // Cargo is done by now: the build lets go of the moved Cargo home first, or its own hold would
    // keep the cleanup from ever freeing that home (#16702).
    if let Ok(cache) = cache {
        cleanup(&cache.without_cargo_home());
    }
    delivered
}

/// Runs `run`, a build that hands its result to the given function ([`build_then`]), so that
/// `deliver` gets exactly one result: a panic before the result was handed on still delivers an
/// error, and its message goes to the build log. The window shows "Building" until a result
/// arrives (#18669).
pub fn deliver_once<T>(
    run: impl FnOnce(&dyn Fn(Result<T, Failed>)),
    deliver: impl FnOnce(Result<T, Failed>),
) {
    let deliver = std::cell::Cell::new(Some(deliver));
    let send = |result: Result<T, Failed>| {
        if let Some(deliver) = deliver.take() {
            deliver(result);
        }
    };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&send)));
    if let Err(panic) = ran {
        let reason = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("no message");
        let _ = append_log(&format!("Internal error: {reason}"));
        send(Err(Failed::Other(
            tr("The build stopped on an internal error. The build log has the details.").into(),
        )));
    }
}

pub fn cache_error(error: crate::storage::Error) -> String {
    match error {
        crate::native_cache::Error::Busy => {
            tr("A native build or cache cleanup is running. Try again when it finishes.").into()
        }
        crate::native_cache::Error::IncompleteUnit => tr("Native compilation outputs were kept because their executable completeness cannot be proven.").into(),
        crate::native_cache::Error::UnprovenExclusion => tr(
            "An older game build can use this cache without runtime leases.",
        )
        .into(),
        crate::native_cache::Error::Dependent(build) => trf(
            "This version supplies resources to native build {build}. Remove that build first.",
            &[("build", &build)],
        ),
        crate::native_cache::Error::InstanceVersion(instance) => trf(
            "In use by {names}. Pick another version for it first.",
            &[("names", &instance)],
        ),
        crate::native_cache::Error::UnsupportedFilesystem(folder) => {
            crate::refusals::unsupported_filesystem(folder.as_deref(), &backend::data_dir())
        }
        crate::native_cache::Error::Unsafe(path) => {
            crate::refusals::unexpected_entry(&path, &backend::data_dir())
        }
        crate::native_cache::Error::Io(error) => trf(
            "Could not access the native build cache: {error}",
            &[("error", &error.to_string())],
        ),
    }
}

/// Appends `text` to the build log, the way a compiler warning reads.
pub(super) fn log_warning(text: &str) {
    if let Ok(mut log) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(log, "warning: {text}");
    }
}

pub(super) fn write_verbose_line(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
}

pub(super) fn write_verbose_block(block: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(block.as_bytes());
    if !block.ends_with('\n') {
        let _ = stderr.write_all(b"\n");
    }
    let _ = stderr.flush();
}

/// Runs `cmd`, its output appended to the build log; `line` sees each line of its standard error.
/// An error ends with its first `error` lines and the last lines: a failed build script's output
/// alone could push the line naming its crate out of the last ones.
pub(super) fn run(cmd: Command, what: &str, line: impl FnMut(&str)) -> Result<(), String> {
    run_verbose(cmd, what, false, line)
}

/// [`run`] that optionally mirrors filtered standard-error lines live to stderr.
pub(super) fn run_verbose(
    cmd: Command,
    what: &str,
    verbose: bool,
    line: impl FnMut(&str),
) -> Result<(), String> {
    run_checked_inner(
        cmd,
        what,
        line,
        move |kept| {
            if verbose {
                write_verbose_line(kept);
            }
        },
        None::<fn(pipe::Reader)>,
    )
    .map_err(|e| e.error)
}

/// A failed command, with diagnostic ownership for build isolation.
pub(super) struct Ran {
    pub(super) error: String,
}

pub(super) fn run_checked_streaming(
    cmd: Command,
    what: &str,
    verbose: bool,
    line: impl FnMut(&str),
    on_stdout: impl FnOnce(pipe::Reader) + Send,
) -> Result<(), Ran> {
    run_checked_inner(
        cmd,
        what,
        line,
        move |kept| {
            if verbose {
                write_verbose_line(kept);
            }
        },
        Some(on_stdout),
    )
}

pub(super) fn run_checked_inner(
    mut cmd: Command,
    what: &str,
    mut line: impl FnMut(&str),
    mut mirror: impl FnMut(&str),
    on_stdout: Option<impl FnOnce(pipe::Reader) + Send>,
) -> Result<(), Ran> {
    let ran = |error: String| Ran { error };
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map_err(|e| ran(e.to_string()))?;
    if CANCEL.load(Ordering::Relaxed) {
        return Err(ran(CANCELLED.into()));
    }
    let _ = writeln!(log, "$ {cmd:?}");
    // The output is read for whose fault an error is: colour codes would hide that.
    cmd.env("CARGO_TERM_COLOR", "never");
    if on_stdout.is_some() {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdout(log.try_clone().map_err(|e| ran(e.to_string()))?);
    }
    let started = std::time::Instant::now();
    cmd.stderr(Stdio::piped());
    let mut child = backend::prepare_job::ManagedChild::spawn_build(cmd)
        .map_err(|e| ran(app_control(format!("Could not start {what}: {e}"))))?;
    let stdout = on_stdout.map(|handle| {
        let pipe = child.child_mut().stdout.take().expect("piped");
        (handle, pipe::Reader::new(pipe))
    });
    std::thread::scope(|scope| {
        let stdout_reader = stdout.map(|(handle, pipe)| scope.spawn(move || handle(pipe)));
        let mut tail = std::collections::VecDeque::new();
        let mut errors = culprit::Errors::default();
        let mut blocked = false;
        let stderr = pipe::Reader::new(child.child_mut().stderr.take().expect("piped"));
        let read_result = diagnostics::for_each_lossy_line(stderr, |text| {
            if let Some(kept) = log_text(&text) {
                let _ = writeln!(log, "{kept}");
                mirror(&kept);
            }
            line(&text);
            blocked |= rust_toolchain::blocked_by_app_control(&text);
            // Cargo's bar is no part of an error message.
            if parse_cargo(&text)
                .iter()
                .any(|said| matches!(said, Cargo::Progress(..)))
            {
                return;
            }
            errors.line(&text);
            if tail.len() == 12 {
                tail.pop_front();
            }
            tail.push_back(text);
        });
        if let Some(reader) = stdout_reader {
            let _ = reader.join();
        }
        let status = loop {
            let finished = child.try_finish();
            // Stop can arrive while try_finish checks or reaps the child.
            if CANCEL.load(Ordering::Relaxed) {
                child.terminate_and_reap();
                let _ = writeln!(log, "Build cancelled.");
                return Err(ran(CANCELLED.into()));
            }
            if let Some(status) = finished.map_err(|e| ran(e.to_string()))? {
                break status;
            }
            std::thread::sleep(pipe::POLL);
        };
        let took = started.elapsed();
        if status.success() {
            read_result.map_err(|e| ran(e.to_string()))?;
            // Every command of a native build says how long it took, so the log accounts for
            // the whole build and not only the steps that time themselves. The command's stdout
            // went into this log and may not have ended its last line.
            let mut last = *b"\n";
            if let Ok(mut read) = fs::File::open(log_path()) {
                if read.seek(SeekFrom::End(-1)).is_ok() {
                    let _ = read.read_exact(&mut last);
                }
            }
            let _ = writeln!(
                log,
                "{}{}",
                if last[0] == b'\n' { "" } else { "\n" },
                trf(
                    "{step}: {ms} ms",
                    &[("step", what), ("ms", &took.as_millis().to_string())],
                )
            );
            return Ok(());
        }
        let tail: Vec<String> = tail.into();
        errors.finish();
        let error = diagnostics::with_file_times_hint(diagnostics::with_internals_hint(failure(
            what,
            &status.to_string(),
            &errors.kept,
            &tail,
        )));
        Err(Ran {
            error: match blocked {
                true => with_app_control(error),
                false => app_control(error),
            },
        })
    })
}

/// What a cancelled build fails with: the card shows no error for it.
pub const CANCELLED: &str = "Build cancelled";

/// Ends the build with [`CANCELLED`] when the player cancelled it: checked between stages and
/// before anything is installed or selected, so a cancel never ends as a finished build.
pub(crate) fn check_cancelled() -> Result<(), String> {
    if CANCEL.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}

pub(super) static CANCEL: AtomicBool = AtomicBool::new(false);

/// Clears an earlier build's Stop. A build's starter calls it before the build's Stop can be
/// pressed (the window, before it shows the card and spawns the worker), so a Stop pressed
/// before the worker runs still ends that build; [`build_then`] doesn't clear it.
pub fn arm_cancel() {
    CANCEL.store(false, Ordering::Relaxed);
}

/// Stops the build under way: its command is killed and the build ends with [`CANCELLED`].
pub fn cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

/// `error` led by what to do when Windows' Smart App Control refused one of the build's
/// programs (#5911): cargo's own lines only say a build script was "never executed".
pub(super) fn app_control(error: String) -> String {
    match rust_toolchain::blocked_by_app_control(&error) {
        true => with_app_control(error),
        false => error,
    }
}

pub(super) fn with_app_control(error: String) -> String {
    format!("{}\n\n{error}", rust_toolchain::smart_app_control())
}

/// [`run`]'s error: the `errors` lines not already among the last ones (`tail`), then those.
pub fn failure(what: &str, status: &str, errors: &[String], tail: &[String]) -> String {
    let end = diagnostic(&tail.join("\n")).unwrap_or_else(|| tail.join("\n"));
    let first: Vec<&str> = errors
        .iter()
        .filter(|e| !e.lines().all(|line| tail.iter().any(|t| t == line)))
        .map(String::as_str)
        .collect();
    let (shown, first) = if first.is_empty() {
        ("The end of its output", String::new())
    } else {
        (
            "Its first errors and the end of its output",
            format!("{}\n…\n", first.join("\n")),
        )
    };
    format!(
        "{what} failed ({status}). {shown}, the whole of it in {}:\n{first}{end}",
        log_path().display()
    )
}

/// The mod among `ids` whose own compile `error` reports ([`failure`] led by `prebuilt::compiling`),
/// when its code is at fault: not for a linker, a full disk or a process that was ended.
pub fn compile_failed_mod<'a>(error: &str, ids: &'a [String]) -> Option<&'a String> {
    if !culprit::code_only(error) {
        return None;
    }
    ids.iter().find(|id| {
        // The launcher's own line: the compiler never begins one with a mod's words.
        let own = format!("{} failed (", compiling_mod(id));
        error.lines().any(|line| line.starts_with(&own))
    })
}

/// The mod among `ids` whose build script, features or Cargo.toml sections stopped the build
/// `error` describes, and why: `error` holds that refusal word for word (the build log keeps it).
pub fn refused_mod<'a>(error: &str, ids: &'a [String]) -> Option<(&'a String, Refusal)> {
    ids.iter().find_map(|id| {
        Refusal::of_mod(id)
            // The whole line: one mod's id can end another's (`ore`, `fast-ore`).
            .find(|refusal| {
                let refusal = refusal.to_string();
                error.lines().any(|line| line.trim_end() == refusal)
            })
            .map(|refusal| (id, refusal))
    })
}

/// Extracts the mod id from a mixin manifest or mod file path (e.g. `.../mixins.incoming/<mod_id>/...`
/// or `.../mods.incoming/<mod_id>/...`).
pub(super) fn mod_id_from_file(file: &str) -> Option<&str> {
    for prefix in ["mixins.incoming", "mods.incoming"] {
        if let Some(pos) = file.find(prefix) {
            let rest = &file[pos + prefix.len()..];
            let sub = rest.trim_start_matches(['/', '\\']);
            if let Some(end) = sub.find(['/', '\\']) {
                let id = &sub[..end];
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    None
}

/// A horizon-mixins diagnostic (`{"code", "message", "file"}`) in one line, led by the mod it
/// names (`mod_id`, its `injection_id`, or extracted from its `file` path for `E_MODULE_CONFLICT`),
/// so a player with several mods sees which one doesn't apply to the build's Horizon: their files'
/// paths are deep in the launcher's folder.
pub(super) fn diagnostic(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let value: serde_json::Value = serde_json::from_str(&text[start..]).ok()?;
    let mod_id = value["mod_id"]
        .as_str()
        .or_else(|| value["file"].as_str().and_then(mod_id_from_file));
    let culprit = match (mod_id, value["injection_id"].as_str()) {
        (Some(m), Some(i)) => format!("{m} ({i}): "),
        (Some(m), None) => format!("{m}: "),
        _ => String::new(),
    };
    let mut line = format!(
        "{culprit}{}: {}",
        value["code"].as_str()?,
        value["message"].as_str()?
    );
    if let Some(file) = value["file"].as_str() {
        line += &format!(" ({file})");
    }
    Some(line)
}
