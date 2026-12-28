//! Which mod a failed build of several is about. A mod is only blamed for what is proven: Cargo
//! names its own crate as the one whose code didn't compile, or the build works with the mods before it
//! and fails once it is added. Everything else (no network, a full disk, a step of the launcher's
//! own) stops the build and blames nobody.
use super::{
    compile_failed_mod, internals, mod_id_from_file, refused_mod, stopped::Stopped, CANCELLED,
};
use crate::i18n::tr;

/// The step that resolves the mods' crates, by the name its error starts with.
pub(super) const RESOLVING: &str = "Checking the pinned registry index";
/// The step that downloads them.
pub(super) const DOWNLOADING: &str = "Downloading the mods' pinned crates";

/// A mod of the build, in the order they compile (a library before the mods that need it).
pub(super) struct Mod<'a> {
    pub id: &'a str,
    /// Its crate.
    pub package: &'a str,
    /// Whether the build may go on without it: it was made for another build.
    pub blameable: bool,
    /// Whether nothing says it fits, so it is added after the ones that do.
    pub untested: bool,
    /// The mods it can't be built without, by position.
    pub needs: Vec<usize>,
}

/// The mods that made a build stop.
#[derive(Default)]
pub(super) struct Found {
    pub mods: Vec<String>,
    /// How a build of only the mod found (and those it needs) stopped, when there was one: that
    /// says more about it than the error of all.
    pub error: Option<Stopped>,
}

/// The mods that made the build of `mods` stop with `error`; none when that isn't proven.
/// `build` compiles the mods at some positions (ascending), reusing what earlier runs compiled.
pub(super) fn find(
    error: &Stopped,
    mods: &[Mod<'_>],
    mut build: impl FnMut(&[usize]) -> Result<(), Stopped>,
) -> Found {
    if !theirs(error) {
        return Found::default();
    }
    // The build may also go on without a mod made for this very one, when it gave the mod other
    // versions of its crates than the ones it locked.
    let may_go = |m: &Mod<'_>| m.blameable || error.moved.contains(m.id);
    // The launcher's own refusal of a mod always leaves it out: nothing else can build with it.
    let blamed = |named: Vec<usize>, error: &Stopped| -> Vec<String> {
        let named = named
            .into_iter()
            .filter(|&at| may_go(&mods[at]) || error.is_refusal());
        named.map(|at| mods[at].id.to_owned()).collect()
    };
    let named = named(error, mods);
    if !named.is_empty() {
        return Found {
            mods: blamed(named, error),
            error: None,
        };
    }
    let order = order(mods, may_go);
    let base = order.iter().filter(|(rank, _)| *rank == 0).count();
    let mut run = |count: usize| {
        let mut set: Vec<usize> = order[..count].iter().map(|(_, at)| *at).collect();
        set.sort_unstable();
        build(&set)
    };
    // Without any of them it must work, or it isn't about a mod.
    if base == order.len() || run(base).is_err() {
        return Found::default();
    }
    // The first `works` build, the first `fails` don't.
    let (mut works, mut fails) = (base, order.len());
    while fails - works > 1 {
        let middle = works + (fails - works) / 2;
        match run(middle) {
            Ok(()) => works = middle,
            Err(error) if !theirs(&error) => return Found::default(),
            Err(error) => {
                let named = self::named(&error, mods);
                if !named.is_empty() {
                    return Found {
                        mods: blamed(named, &error),
                        error: Some(error),
                    };
                }
                fails = middle;
            }
        }
    }
    let culprit = order[works].1;
    let error = build(&with_needs(mods, culprit)).err();
    if error.as_ref().is_some_and(|stop| !theirs(stop)) {
        return Found::default();
    }
    Found {
        mods: vec![mods[culprit].id.to_owned()],
        error,
    }
}

/// The positions of the mod at `at` and of all it can't be built without, ascending.
fn with_needs(mods: &[Mod<'_>], at: usize) -> Vec<usize> {
    let mut all = std::collections::BTreeSet::new();
    let mut pending = vec![at];
    while let Some(at) = pending.pop() {
        if all.insert(at) {
            pending.extend(&mods[at].needs);
        }
    }
    all.into_iter().collect()
}

/// The positions of `mods` with a rank, sorted: the mods the build can't go on without, then
/// those that fit, then the untested ones, each after the mods it needs.
fn order(mods: &[Mod<'_>], may_go: impl Fn(&Mod<'_>) -> bool) -> Vec<(u8, usize)> {
    let mut ranks: Vec<u8> = Vec::with_capacity(mods.len());
    for m in mods {
        let own = match (may_go(m), m.untested) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        };
        let needed = m.needs.iter().filter_map(|&at| ranks.get(at).copied());
        ranks.push(needed.fold(own, u8::max));
    }
    let mut order: Vec<(u8, usize)> = ranks.into_iter().zip(0..).collect();
    order.sort_unstable();
    order
}

/// The mods `error` names as the ones that didn't compile or whose files were refused.
fn named(error: &Stopped, mods: &[Mod<'_>]) -> Vec<usize> {
    // The launcher knew which mod it was working on: what the text says doesn't count.
    if let Some(id) = error.mod_id() {
        return (0..mods.len()).filter(|&at| mods[at].id == id).collect();
    }
    // A file of the mod that was refused, not a path somewhere in a tool's output.
    let file = mod_id_from_file(error).filter(|_| !error.contains(" failed ("));
    let crates = not_compiled(error);
    let is = |m: &Mod<'_>| {
        let facade = internals::package(m.id);
        compile_failed_mod(error, &[m.id.to_owned()]).is_some()
            || file == Some(m.id)
            || crates.iter().any(|c| *c == m.package || *c == facade)
    };
    (0..mods.len()).filter(|&at| is(&mods[at])).collect()
}

/// The crates that Cargo's own lines in `error` say didn't compile. The compiler shows an error of
/// a mod's own words the same way, but says where in the code it is.
fn not_compiled(error: &str) -> Vec<&str> {
    let lines: Vec<&str> = error.lines().collect();
    let placed = |at: usize| {
        let more = lines[at + 1..].iter();
        more.take_while(|line| goes_on(line))
            .any(|line| line.trim_start().starts_with("--> "))
    };
    (0..lines.len())
        .filter_map(|at| Some((at, lines[at].strip_prefix(DID_NOT_COMPILE)?)))
        .filter(|(at, _)| !placed(*at))
        .filter_map(|(_, named)| named.split('`').next())
        .collect()
}

/// Whether `line` is more of the message above it.
fn goes_on(line: &str) -> bool {
    line.starts_with(' ')
}

/// How Cargo's line about a crate that didn't compile starts.
const DID_NOT_COMPILE: &str = "error: could not compile `";

/// The errors in a tool's output, read line by line: what its failure shows of them, and whether
/// they can be a mod's fault. Only an error the compiler reports at a place in a source file can.
/// A linker, a killed process, a full disk or a file that can't be read say so without one.
#[derive(Default)]
pub(super) struct Errors {
    /// The first few, those that aren't about code, and every crate that didn't compile.
    pub kept: Vec<String>,
    /// Whether one was reported at a place in the code.
    in_code: bool,
    /// Whether one wasn't.
    elsewhere: bool,
    /// Whether the computer is to blame.
    computer: bool,
    /// The error whose place is still to come.
    open: Option<String>,
}

impl Errors {
    fn of(output: &str) -> Self {
        let mut errors = Self::default();
        output.lines().for_each(|line| errors.line(line));
        errors.finish();
        errors
    }

    pub(super) fn line(&mut self, text: &str) {
        let trimmed = text.trim_start();
        if self.open.is_some() && trimmed.starts_with("--> ") {
            let error = self.open.take().expect("checked");
            if about_code(&error) {
                self.in_code = true;
                self.keep(format!("{error}\n{text}"), false);
            } else {
                self.elsewhere(error);
            }
            return;
        }
        let cargos = |open: &String| open.starts_with(DID_NOT_COMPILE);
        if !goes_on(text) && self.open.as_ref().is_some_and(cargos) {
            self.finish();
        }
        let computer = !is_source(trimmed) && names_the_computer(text);
        let error = text.starts_with("error");
        if error || computer || trimmed.is_empty() || trimmed == "\u{2026}" {
            self.finish();
        }
        let didnt_compile = text.starts_with(DID_NOT_COMPILE);
        if didnt_compile && !computer {
            // Cargo's, unless a place in the code follows: then the mod's code says it.
            self.open = Some(text.to_owned());
        } else if computer {
            self.keep(text.to_owned(), didnt_compile || !self.computer);
            self.computer = true;
        } else if ["error: aborting due to", "error: build failed"]
            .iter()
            .any(|end| text.starts_with(end))
        {
            self.keep(text.to_owned(), false);
        } else if error {
            self.open = Some(text.to_owned());
        }
    }

    /// Ends the output: an error still open has no place in the code.
    pub(super) fn finish(&mut self) {
        if let Some(error) = self.open.take() {
            if error.starts_with(DID_NOT_COMPILE) {
                // Without a count of errors, the compiler itself ended without reporting any.
                self.elsewhere |= !error.contains(" due to ");
                self.keep(error, true);
            } else {
                self.elsewhere(error);
            }
        }
    }

    fn elsewhere(&mut self, error: String) {
        self.keep(error, !self.elsewhere);
        self.elsewhere = true;
    }

    fn keep(&mut self, error: String, always: bool) {
        if always || self.kept.len() < 4 {
            self.kept.push(error);
        }
    }
}

/// Whether the error `line`, reported at a place in the code, is about that code: not one of the
/// compiler's own, nor a library beside it that is missing, damaged or another compiler's.
fn about_code(line: &str) -> bool {
    let not = [
        "E0460", "E0461", "E0462", "E0463", "E0464", "E0514", "E0786",
    ];
    !line.starts_with("error: internal compiler error")
        && !not.iter().any(|code| line.contains(&format!("[{code}]")))
}

/// Whether `line` of a diagnostic quotes the source file ("43 |     let x = 1;").
fn is_source(line: &str) -> bool {
    let number = line.split_once('|').map(|(number, _)| number.trim());
    number.is_some_and(|number| number.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `text` says that the computer or the player ended a process or refused it something.
fn names_the_computer(text: &str) -> bool {
    [
        "os error",
        "(signal: ",
        "exit code: 0xc",
        "memory allocation of",
        "LLVM ERROR",
        "No space left on device",
    ]
    .iter()
    .any(|sign| text.contains(sign))
}

/// Only a rejected row or site is evidence against a mod. Damage to
/// the SDK, a patcher failure or an unknown diagnostic stops isolation.
fn rejected_patch(error: &str) -> bool {
    let mut rejected = false;
    for code in error.lines().flat_map(|line| line.trim_start().split(": ")) {
        if !code.starts_with("E_") {
            continue;
        }
        match code {
            "E_MIXIN_INVALID"
            | "E_MIXIN_OVERWRITE_FINGERPRINT"
            | "E_LOOP_UNKNOWN"
            | "E_LOOP_ENTRY_REPLACED"
            | "E_LOOP_HELPER"
            | "E_MIXIN_TARGET_MISSING"
            | "E_MIXIN_TARGET_AMBIGUOUS"
            | "E_MIXIN_NOT_REPLACEABLE"
            | "E_MIXIN_MODULE_DESTINATION"
            | "E_MIXIN_MODULE_SOURCE"
            | "E_MIXIN_BRIDGE_TARGET"
            | "E_OVERWRITE_CONFLICT"
            | "E_BRIDGE_CONFLICT"
            | "E_BRIDGE_TARGET"
            | "E_MODULE_CONFLICT"
            | "E_MATCH_COUNT"
            | "E_ORDINAL"
            | "E_SELECTOR"
            | "E_SLICE"
            | "E_SLICE_COUNT"
            | "E_SLICE_ORDER"
            | "E_SLICE_ORDINAL"
            | "E_SLICE_SCOPE"
            | "E_TARGET_AMBIGUOUS"
            | "E_TARGET_NOT_FOUND"
            | "E_FINGERPRINT"
            | "E_AFTER_RESULT"
            | "E_ARGUMENT"
            | "E_ARGUMENT_SIGNATURE"
            | "E_CAPTURE_TYPE"
            | "E_INVALID_BINDING"
            | "E_INVALID_CAPTURE"
            | "E_INVALID_HELPER"
            | "E_LOCAL_NOT_FOUND"
            | "E_LOCAL_NOT_VISIBLE"
            | "E_OPERATION_SIGNATURE"
            | "E_UNSUPPORTED_CFG"
            | "E_UNSUPPORTED_CONTROL_FLOW"
            | "E_UNSUPPORTED_LOCAL"
            | "E_UNSUPPORTED_MACRO"
            | "E_UNSUPPORTED_MACRO_SITE"
            | "E_UNSUPPORTED_SCOPE"
            | "E_UNSUPPORTED_SIGNATURE"
            | "E_UNSUPPORTED_SITE"
            | "E_VALUE_SIGNATURE"
            | "E_VARIABLE"
            | "E_VARIABLE_TYPE" => rejected = true,
            _ => return false,
        }
    }
    rejected
}

/// Whether `error` can be a mod's fault: not when the player stopped the build, nor when the
/// network or the computer did.
fn theirs(error: &Stopped) -> bool {
    if error.is_refusal() {
        return true;
    }
    let preparing_patch = error.preparing_patch;
    let error: &str = error;
    let failed = |step: &str| error.starts_with(&format!("{step} failed ("));
    let has = |texts: &[&str]| texts.iter().any(|text| error.contains(text));
    if error == CANCELLED
        || Errors::of(error).computer
        || has(&[
            tr("Registry dependency compilation was not approved"),
            tr("Compiling the mod's own proc macros was not approved"),
        ])
    {
        return false;
    }
    // The pinned patcher diagnoses rejected sites separately from rustc.
    // Prove the failing subset by rebuilding, never trust an id in its text.
    if preparing_patch || failed("Applying the mixins to their functions") {
        return rejected_patch(error);
    }
    if failed(RESOLVING) {
        // Cargo looked at the index and found that the crates don't go together.
        return has(&[
            "failed to select a version",
            "no matching package",
            "failed to parse manifest",
            "failed to load manifest",
            "cyclic package dependency",
        ]);
    }
    if failed(DOWNLOADING) {
        // The registry answered that it has no such crate.
        return has(&["got 404"]);
    }
    !error.contains(" failed (") || code_only(error)
}

/// What the player reads about `mod_id`, which made a build stop with `error`: why, and whether
/// its author or Horizon has to fix it.
pub(super) fn reason(error: &Stopped, mod_id: &str) -> String {
    if let Some(why) = error.why(mod_id) {
        return why.to_owned();
    }
    let ids = [mod_id.to_owned()];
    if let Some(why) = refused_mod(error, &ids).and_then(|(_, refusal)| refusal.left_out()) {
        return why;
    }
    if code_only(error) {
        return super::fit::code_did_not_compile(mod_id);
    }
    // The launcher's own comparison with the game's crates, not a rule for the mod.
    let pins = format!("{mod_id}: ");
    let ours = |line: &str| {
        line.starts_with("Cargo.lock: ")
            || line.starts_with(&pins) && line.contains("its own Cargo.lock pins")
    };
    let prepared = !error.lines().any(ours);
    match prepared {
        true => super::fit::stopped_the_build(mod_id),
        false => super::fit::not_prepared(mod_id),
    }
}

/// Whether every error in the output `error` quotes is one the compiler reports at a place in the
/// code, and there is one: only then is a mod whose compile failed at fault.
pub(super) fn code_only(error: &str) -> bool {
    let errors = Errors::of(error);
    errors.in_code && !errors.elsewhere && !errors.computer
}

/// A bounded source diagnostic without preceding Cargo output.
pub(super) fn compile_excerpt(error: &str) -> Option<String> {
    let errors = Errors::of(error);
    if !errors.in_code || errors.elsewhere || errors.computer {
        return None;
    }
    let (message, location) = errors.kept.iter().find_map(|line| line.split_once('\n'))?;
    let message: String = message.chars().take(3500).collect();
    let location: String = location.chars().take(499).collect();
    Some(format!("{message}\n{location}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn a_damaged_sdk_never_leaves_out_the_mods_that_use_it() {
        let mods = ["first", "second"].map(|id| Mod {
            id,
            package: id,
            blameable: true,
            untested: true,
            needs: vec![],
        });
        for why in [
            "game::tick: E_MIXIN_SOURCE: unexpected hash",
            "E_MIXIN_INDEX: wrong build",
            "E_MIXINS_PATCH: cannot apply patch",
            "E_MATCH_COUNT: expected one site\nE_IO: read failed",
            "E_UNKNOWN: unknown failure",
        ] {
            let build = |set: &[usize]| {
                if set.is_empty() {
                    Ok(())
                } else {
                    Err(Stopped::from(format!(
                        "Applying the mixins to their functions failed (exit status: 1).\n{why}"
                    )))
                }
            };
            let found = find(&build(&[0, 1]).unwrap_err(), &mods, build);
            assert!(found.mods.is_empty(), "{why}");
        }
    }

    #[test]
    fn a_failed_confirmation_build_never_blames_a_mod_for_an_sdk_error() {
        let mods = [Mod {
            id: "first",
            package: "first",
            blameable: true,
            untested: true,
            needs: vec![],
        }];
        let failure = |code| {
            Stopped::from(format!("Applying the mixins to their functions failed (exit status: 1).\n{code}: cannot apply"))
        };
        let found = find(&failure("E_MATCH_COUNT"), &mods, |set| {
            if set.is_empty() {
                Ok(())
            } else {
                Err(failure("E_MIXIN_INDEX"))
            }
        });
        assert!(found.mods.is_empty());
    }

    #[test]
    fn direct_patch_preparation_errors_leave_the_installed_set_alone() {
        let mods = [Mod {
            id: "first",
            package: "first",
            blameable: true,
            untested: true,
            needs: vec![],
        }];
        for why in [
            "E_MIXIN_INDEX: functions.json describes a different build",
            "E_MIXIN_SOURCE: first:before: game::tick: unexpected hash",
            "E_MIXINS_PATCH: cannot apply patch",
            "source archive unavailable",
        ] {
            let build = |set: &[usize]| {
                if set.is_empty() {
                    Ok(())
                } else {
                    Err(Stopped::preparing_patch(why.into()))
                }
            };
            let initial = find(&build(&[0]).unwrap_err(), &mods, build);
            assert!(initial.mods.is_empty(), "{why}");
            let site = Stopped::preparing_patch(
                "E_MIXIN_TARGET_MISSING: first:before: game::tick: missing".into(),
            );
            assert!(find(&site, &mods, build).mods.is_empty(), "{why}");
            let reproduced = find(&site, &mods, |set| {
                if set.is_empty() {
                    Ok(())
                } else {
                    Err(site.clone())
                }
            });
            assert_eq!(reproduced.mods, ["first"]);
        }
    }

    #[test]
    fn a_rejected_mixin_leaves_the_other_two_mods_buildable() {
        let mods = ["first", "broken", "last"].map(|id| Mod {
            id,
            package: id,
            blameable: true,
            untested: true,
            needs: vec![],
        });
        for prefix in ["broken (row): ", ""] {
            let build = |set: &[usize]| {
                if set.contains(&1) {
                    Err(Stopped::from(format!("Applying the mixins to their functions failed (exit status: 1).\n{prefix}E_UNSUPPORTED_SITE: bad expression")))
                } else {
                    Ok(())
                }
            };
            let found = find(&build(&[0, 1, 2]).unwrap_err(), &mods, build);
            assert_eq!(found.mods, ["broken"]);
            let kept: Vec<_> = (0..3)
                .filter(|&i| !found.mods.iter().any(|id| id == mods[i].id))
                .collect();
            assert_eq!(kept, [0, 2]);
            build(&kept).unwrap();
        }
    }

    #[test]
    fn compile_excerpt_starts_with_the_error_after_cargo_output() {
        let error = "error[E0308]: mismatched types\n --> src/lib.rs:4:9";
        assert_eq!(compile_excerpt(error).as_deref(), Some(error));
        let verbose = format!("warning: {}\n{error}", "x".repeat(5000));
        assert_eq!(compile_excerpt(&verbose).as_deref(), Some(error));
    }

    #[test]
    fn the_reason_says_who_has_to_fix_it() {
        use super::super::prebuilt::Refusal;
        let build = Refusal::BuildScript {
            mod_id: "ore".into(),
        }
        .to_string();
        let code = "Compiling ore failed (exit status: 1). The end of its output:\nerror[E0063]: missing field `facing`\n --> src/lib.rs:4:9\nerror: could not compile `ore` (lib) due to 1 previous error";
        for (error, says) in [
            (build.as_str(), "until its author changes that"),
            (code, "Ask its author for an update"),
            ("Cargo.lock: serde moved from [1.0.1] to 1.0.2; resolution is not pinned by a mod lock", "a problem in Horizon, not in the mod"),
            ("ore: serde resolved to 1.0.2, but its own Cargo.lock pins [1.0.1]", "a problem in Horizon, not in the mod"),
            ("ore: itoa: git source is refused", "The build log says why"),
        ] {
            let said = reason(&error.into(), "ore");
            assert!(said.contains("ore") && said.contains(says), "{error}\n{said}");
        }
    }

    /// A mod as a real crate: its `[dependencies]` and its code.
    type Crate = (&'static str, &'static str, &'static str);
    const GOOD: &str = "pub fn works() -> u32 { 1 }";

    /// Real Cargo builds of any of `mods` in `root`, whose crates come from a local registry with
    /// a `helper` that compiles and a `broken` that doesn't.
    struct Builds<'a> {
        root: &'a Path,
        mods: Vec<Crate>,
        runs: Vec<Vec<usize>>,
        /// The compiler's.
        flags: &'static str,
        /// The mods whose crates the build changed.
        moved: BTreeSet<String>,
    }

    impl<'a> Builds<'a> {
        fn new(root: &'a Path, mods: Vec<Crate>) -> Self {
            // The build log's folder.
            fs::create_dir_all(super::super::root()).unwrap();
            for (name, code) in [("helper", GOOD), ("broken", "pub fn no() -> u32 { \"\" }")] {
                let dir = root.join("vendor").join(name);
                write(&dir.join("src/lib.rs"), code);
                let package = format!("[package]\nname='{name}'\nversion='1.0.0'\n");
                write(&dir.join("Cargo.toml"), &package);
                let sum = "a".repeat(64);
                let sum = format!(r#"{{"package":"{sum}","files":{{}}}}"#);
                write(&dir.join(".cargo-checksum.json"), &sum);
            }
            write(
                &root.join(".cargo/config.toml"),
                "[source.crates-io]\nreplace-with='local'\n[source.local]\ndirectory='vendor'\n",
            );
            Self {
                root,
                mods,
                runs: Vec::new(),
                flags: "",
                moved: BTreeSet::new(),
            }
        }

        fn build(&mut self, set: &[usize]) -> Result<(), Stopped> {
            self.runs.push(set.to_vec());
            let mut members = vec!["'base'".to_owned()];
            write(&self.root.join("base/src/lib.rs"), "");
            write(
                &self.root.join("base/Cargo.toml"),
                "[package]\nname='base'\nversion='1.0.0'\n",
            );
            for &at in set {
                let (id, deps, code) = self.mods[at];
                let dir = self.root.join(id);
                write(&dir.join("src/lib.rs"), code);
                let package = format!("[package]\nname='{id}-crate'\nversion='1.0.0'\nedition='2021'\n[dependencies]\n{deps}\n");
                write(&dir.join("Cargo.toml"), &package);
                members.push(format!("'{id}'"));
            }
            let workspace = format!(
                "[workspace]\nresolver='2'\nmembers=[{}]\n",
                members.join(",")
            );
            write(&self.root.join("Cargo.toml"), &workspace);
            let cargo = |args: &[&str]| {
                let mut cargo = Command::new("cargo");
                cargo.args(args).arg("--offline").current_dir(self.root);
                cargo.env("CARGO_TARGET_DIR", self.root.join("target"));
                cargo.env("RUSTFLAGS", self.flags);
                // As on a computer set to always colour Cargo's output.
                cargo.env("CARGO_TERM_COLOR", "always");
                cargo
            };
            let resolve = cargo(&["update", "--workspace"]);
            super::super::run_verbose(resolve, RESOLVING, false, |_| {})?;
            let compile = cargo(&["build", "--workspace"]);
            let step = tr("Compiling registry mod libraries");
            Ok(super::super::run_verbose(compile, step, false, |_| {})?)
        }

        /// The culprits of building all the mods; `fits` are known to fit.
        fn culprits(&mut self, fits: &[&str]) -> Vec<String> {
            let crates = self.mods.clone();
            let packages: Vec<String> = crates
                .iter()
                .map(|(id, ..)| format!("{id}-crate"))
                .collect();
            let mods: Vec<Mod<'_>> = crates
                .iter()
                .zip(&packages)
                .map(|((id, deps, _), package)| Mod {
                    id,
                    package,
                    blameable: *id != "made_for_it",
                    untested: !fits.contains(id),
                    needs: (0..crates.len())
                        .filter(|&at| deps.contains(&format!("../{}'", crates[at].0)))
                        .collect(),
                })
                .collect();
            let all: Vec<usize> = (0..mods.len()).collect();
            let mut error = self.build(&all).unwrap_err();
            error.moved = self.moved.clone();
            self.runs.clear();
            // Shown when the test fails.
            println!("{error}");
            find(&error, &mods, |set| self.build(set)).mods
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_mod_that_does_not_compile_is_the_only_one_blamed() {
        let _guard = super::super::tests::scratch_state();
        let root = tempfile::tempdir().unwrap();
        // Many errors, so that the last lines alone don't say whose they are.
        let mut builds = Builds::new(
            root.path(),
            vec![
                ("works", "helper='1'", GOOD),
                ("fails", "", "pub fn a() -> u32 { \"\" } pub fn b() -> u32 { \"\" } pub fn c() -> u32 { \"\" } pub fn d() -> u32 { \"\" } pub fn e() -> u32 { \"\" }"),
                ("works_too", "", GOOD),
            ],
        );
        assert_eq!(builds.culprits(&[]), ["fails"]);
        // Cargo named it: nothing had to be built again.
        assert!(builds.runs.is_empty());
        builds.build(&[0, 2]).unwrap();
    }

    #[test]
    fn a_mod_whose_crate_does_not_compile_is_found_beside_the_ones_that_work() {
        let _guard = super::super::tests::scratch_state();
        let root = tempfile::tempdir().unwrap();
        let mods: Vec<Crate> = vec![
            ("made_for_it", "", GOOD),
            ("needs_it", "broken='1'", GOOD),
            ("works", "helper='1'", GOOD),
            ("works_too", "works-crate={path='../works'}", GOOD),
        ];
        let mut builds = Builds::new(root.path(), mods.clone());
        assert_eq!(builds.culprits(&["works"]), ["needs_it"]);
        assert_eq!(builds.runs[0], [0], "first without any of them");
        builds.build(&[0, 2, 3]).unwrap();

        // The mod made for this very build is the broken one: nobody else is blamed for it.
        let mut own = mods;
        own[0].1 = "broken='1'";
        own[1].1 = "";
        builds.mods = own;
        assert!(builds.culprits(&["works"]).is_empty());
        // Unless this build gave it other versions of its crates: then it goes, and the rest play.
        builds.moved = BTreeSet::from(["made_for_it".to_owned()]);
        assert_eq!(builds.culprits(&["works", "made_for_it"]), ["made_for_it"]);
        builds.build(&[1, 2, 3]).unwrap();
    }

    #[test]
    fn a_mod_whose_dependency_cannot_be_resolved_is_the_only_one_blamed() {
        let _guard = super::super::tests::scratch_state();
        for deps in ["helper='2'", "nowhere='1'"] {
            let root = tempfile::tempdir().unwrap();
            let mut builds = Builds::new(
                root.path(),
                vec![
                    ("works", "helper='1'", GOOD),
                    ("cannot", deps, GOOD),
                    ("works_too", "", GOOD),
                ],
            );
            assert_eq!(builds.culprits(&[]), ["cannot"], "{deps}");
            builds.build(&[0, 2]).unwrap();
        }
    }

    /// A mod's code can say anything in an error, and Cargo prints it.
    #[test]
    fn a_mod_cannot_put_the_blame_on_another() {
        let _guard = super::super::tests::scratch_state();
        for says in [
            "could not compile `works-crate` (lib) due to 1 previous error",
            "no\nerror: could not compile `works-crate` (lib) due to 1 previous error",
            "Compiling works failed (exit status: 1). mods.incoming/works/src/lib.rs",
        ] {
            let root = tempfile::tempdir().unwrap();
            let code = format!("compile_error!({says:?});");
            let mods = vec![("works", "", GOOD), ("blames", "", code.as_str())];
            // The code lives as long as the test process.
            let mods = mods.into_iter().map(|(id, deps, code)| {
                let code: &'static str = Box::leak(code.to_owned().into_boxed_str());
                (id, deps, code)
            });
            let mut builds = Builds::new(root.path(), mods.collect());
            assert_eq!(builds.culprits(&[]), ["blames"], "{says}");
        }
        // Nor in its Cargo.toml: the launcher says which mod it refused.
        let mods = ["other", "ore"].map(|id| Mod {
            id,
            package: id,
            blameable: false,
            untested: false,
            needs: vec![],
        });
        let forged = "x: git source is refused\nE_NATIVE_MOD: other: no\nother: no\nerror: could not compile `other` (lib) due to 1 previous error\nmods.incoming/other/x (os error 2)";
        let found = find(&Stopped::refused("ore", forged), &mods, |_| unreachable!());
        assert_eq!(found.mods, ["ore"]);
        // One that isn't a refusal needs a mod the build may go on without.
        let found = find(
            &Stopped::from("no").while_on("ore"),
            &mods,
            |_| unreachable!(),
        );
        assert!(found.mods.is_empty());
    }

    #[test]
    fn a_linker_that_does_not_run_is_no_mods_fault() {
        let _guard = super::super::tests::scratch_state();
        let root = tempfile::tempdir().unwrap();
        let library = "[lib]\ncrate-type=['cdylib']";
        let mods = vec![("works", "", GOOD), ("links", library, GOOD)];
        let mut builds = Builds::new(root.path(), mods);
        builds.flags = "-Clinker=missing-linker";
        // Cargo names the crate, whose code is fine.
        let error = builds.build(&[0, 1]).unwrap_err();
        assert!(error.contains("could not compile `links-crate`"), "{error}");
        assert!(builds.culprits(&[]).is_empty());
        assert!(builds.runs.is_empty(), "nothing is tried");
    }

    #[test]
    fn nobody_is_blamed_for_the_network_the_computer_or_the_player() {
        let mods = [Mod {
            id: "a",
            package: "a-crate",
            blameable: true,
            untested: true,
            needs: vec![],
        }];
        let step = |step: &str, why: &str| format!("{step} failed (exit status: 101). …:\n{why}");
        let compiling = tr("Compiling registry mod libraries");
        for error in [
            step(RESOLVING, "error: failed to download from `https://index.crates.io/config.json`\nCaused by:\n  [6] Could not resolve hostname"),
            step(DOWNLOADING, "error: failed to download `x v1.0.0`\n  spurious network error"),
            step(compiling, "error: couldn't create a temp dir: Permission denied (os error 13)\n\nerror: could not compile `a-crate` (lib) due to 1 previous error"),
            step(compiling, "error[E0308]: mismatched types\n --> a/src/lib.rs:1:2\n\nmemory allocation of 65536 bytes failed\nerror: could not compile `a-crate` (lib) due to 1 previous error"),
            step(compiling, "error: internal compiler error: no\n --> a/src/lib.rs:1:2\n\nerror: could not compile `a-crate` (lib) due to 1 previous error"),
            step(compiling, "error: could not compile `a-crate` (lib)"),
            step(&super::super::compiling_mod("a"), "error: linking with `cc` failed: exit status: 1\n  |\n  = note: ld: final link failed\n\nerror: aborting due to 1 previous error"),
            step(compiling, "error: could not compile `a-crate` (lib)\n  No space left on device (os error 28)"),
            step(compiling, "error: could not compile `a-crate` (lib)\n  process didn't exit successfully (signal: 9, SIGKILL: kill)"),
            "/n/stage: Permission denied (os error 13)".to_owned(),
            CANCELLED.to_owned(),
            tr("Registry dependency compilation was not approved").to_owned(),
        ] {
            let found = find(&error.clone().into(), &mods, |_| panic!("tried: {error}"));
            assert!(found.mods.is_empty(), "{error}");
        }
        // A trial that the network stops proves nothing either.
        let error = step(RESOLVING, "error: failed to select a version for `x`");
        let mods = ["a", "b", "c"].map(|id| Mod {
            id,
            package: id,
            blameable: true,
            untested: true,
            needs: vec![],
        });
        let found = find(&error.into(), &mods, |set| match set.len() {
            0 => Ok(()),
            _ => Err(step(RESOLVING, "error: failed to download").into()),
        });
        assert!(found.mods.is_empty());
    }
}
