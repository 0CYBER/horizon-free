//! Controlled outer adapter: inject SDK externs before the existing compiler/cache chain.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, process::Command};

const PLAN: &str = "HORIZON_NATIVE_REGISTRY_RUSTC_PLAN";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub rustc: PathBuf,
    pub target: String,
    pub cache_wrapper: Option<PathBuf>,
    pub workspace_wrapper: Option<PathBuf>,
    pub search: Vec<PathBuf>,
    pub native: PathBuf,
    pub crates: BTreeMap<PathBuf, Bindings>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bindings {
    pub externs: BTreeMap<String, PathBuf>,
    pub link_args: Vec<String>,
}

impl Plan {
    pub fn configure(
        &self,
        command: &mut Command,
        path: &std::path::Path,
        adapter: &std::path::Path,
    ) -> Result<(), String> {
        std::fs::write(path, serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        command.env(PLAN, path).env("RUSTC_WRAPPER", adapter);
        if let Some(wrapper) = &self.workspace_wrapper {
            command.env("RUSTC_WORKSPACE_WRAPPER", wrapper);
        }
        Ok(())
    }

    pub(super) fn arguments(
        &self,
        mut args: Vec<OsString>,
        manifest: Option<PathBuf>,
        argfiles: &std::path::Path,
    ) -> Result<(PathBuf, Vec<OsString>), String> {
        let compiler = args.first().ok_or("rustc adapter: missing compiler")?;
        let expected = self.workspace_wrapper.as_ref().unwrap_or(&self.rustc);
        // Cargo passes the prior workspace wrapper only for workspace invocations. Registry
        // and host dependencies call rustc directly through this same outer adapter.
        let workspace =
            std::path::Path::new(compiler) == expected && self.workspace_wrapper.is_some();
        let rustc_index = usize::from(workspace);
        if args.get(rustc_index).map(PathBuf::from).as_ref() != Some(&self.rustc) {
            return Err("rustc adapter: compiler is not the pinned toolchain".into());
        }
        let rustc_args = &args[rustc_index + 1..];
        let mut inspected = Vec::with_capacity(rustc_args.len());
        expand_argfiles(rustc_args, 0, &mut inspected)?;
        let target = flag_values(&inspected, "--target").pop();
        let is_proc_macro = flag_values(&inspected, "--crate-type")
            .iter()
            .any(|kind| kind == "proc-macro");
        if target.as_deref() == Some(std::ffi::OsStr::new(&self.target)) && !is_proc_macro {
            if let Some(bindings) = manifest.as_ref().and_then(|path| self.crates.get(path)) {
                let mut sdk = Vec::new();
                for path in &self.search {
                    sdk.push(format!("-L\ndependency={}", path.display()));
                }
                sdk.push(format!("-L\nnative={}", self.native.display()));
                sdk.push("-C\nprefer-dynamic".into());
                for (name, path) in &bindings.externs {
                    sdk.push(format!("--extern\n{name}={}", path.display()));
                }
                for arg in &bindings.link_args {
                    sdk.push(format!("-C\nlink-arg={arg}"));
                }
                let text = sdk.join("\n");
                let hash = {
                    use std::hash::{Hash, Hasher};
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    text.hash(&mut hasher);
                    hasher.finish()
                };
                let file = argfiles.join(format!("sdk-args-{hash:016x}.txt"));
                if !file.exists() {
                    // Crates compile in parallel: write aside, then rename into place whole.
                    let partial = argfiles.join(format!(
                        "sdk-args-{hash:016x}.{}.partial",
                        std::process::id()
                    ));
                    std::fs::write(&partial, &text).map_err(|e| e.to_string())?;
                    std::fs::rename(&partial, &file).map_err(|e| e.to_string())?;
                }
                let mut arg = OsString::from("@");
                arg.push(&file);
                args.push(arg);
            }
        }
        if let Some(cache) = &self.cache_wrapper {
            Ok((cache.clone(), args))
        } else {
            Ok((PathBuf::from(args.remove(0)), args))
        }
    }
}

const MAX_ARGFILE_DEPTH: usize = 8;

fn expand_argfiles(args: &[OsString], depth: usize, out: &mut Vec<OsString>) -> Result<(), String> {
    if depth > MAX_ARGFILE_DEPTH {
        return Err("rustc adapter: response file nesting limit exceeded".into());
    }
    for arg in args {
        if let Some(path) = arg
            .to_str()
            .and_then(|s| s.strip_prefix('@'))
            .filter(|s| !s.is_empty())
        {
            match std::fs::read_to_string(path) {
                Ok(text) => {
                    let nested: Vec<OsString> = text
                        .strip_prefix('\u{feff}')
                        .unwrap_or(&text)
                        .lines()
                        .map(OsString::from)
                        .collect();
                    expand_argfiles(&nested, depth + 1, out)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    out.push(arg.clone());
                }
                Err(error) => {
                    return Err(format!(
                        "rustc adapter: could not read response file {path}: {error}"
                    ));
                }
            }
        } else {
            out.push(arg.clone());
        }
    }
    Ok(())
}

fn flag_values(args: &[OsString], key: &str) -> Vec<OsString> {
    let prefix = format!("{key}=");
    let mut values = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == key {
            if let Some(value) = iter.next() {
                values.push(value.clone());
            }
        } else if let Some(rest) = arg.to_str().and_then(|s| s.strip_prefix(&prefix)) {
            values.push(OsString::from(rest));
        }
    }
    values
}

fn wrapper_command(program: PathBuf, args: Vec<OsString>) -> Command {
    let mut command = crate::process::command(program);
    command.args(args).env_remove(PLAN);
    command
}

pub(super) fn wrapper() -> Option<i32> {
    let path = PathBuf::from(std::env::var_os(PLAN)?);
    let result = (|| -> Result<i32, String> {
        let plan: Plan = serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let (program, args) = plan.arguments(
            std::env::args_os().skip(1).collect(),
            std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from),
            path.parent()
                .ok_or("rustc adapter: the plan has no folder")?,
        )?;
        let status = wrapper_command(program, args)
            .status()
            .map_err(|e| e.to_string())?;
        Ok(status.code().unwrap_or(1))
    })();
    Some(match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan() -> Plan {
        Plan {
            rustc: "/pinned/rustc".into(),
            target: "game-target".into(),
            cache_wrapper: Some("/cache".into()),
            workspace_wrapper: Some("/workspace-wrapper".into()),
            search: vec!["/sdk/deps".into()],
            native: "/sdk/native".into(),
            crates: BTreeMap::from([(
                "/mod".into(),
                Bindings {
                    externs: BTreeMap::from([("mod_api".into(), "/sdk/api.rmeta".into())]),
                    link_args: vec!["-rpath".into()],
                },
            )]),
        }
    }
    #[test]
    fn only_target_workspace_code_receives_sdk_bindings_and_cache_chain_survives() {
        let plan = plan();
        let dir = std::env::temp_dir().join(format!("registry-rustc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (manifest, target, kind, inject) in [
            ("/mod", "game-target", "lib", true),
            ("/mod", "game-target", "proc-macro", false),
            ("/registry", "game-target", "lib", false),
            ("/mod", "host-target", "lib", false),
        ] {
            let args: Vec<OsString> = [
                "/workspace-wrapper",
                "/pinned/rustc",
                "--target",
                target,
                "--crate-type",
                kind,
            ]
            .into_iter()
            .map(Into::into)
            .collect();
            let (program, output) = plan
                .arguments(args.clone(), Some(manifest.into()), &dir)
                .unwrap();
            assert_eq!(program, PathBuf::from("/cache"));
            assert!(output.starts_with(&args));
            let argfile = output
                .iter()
                .find_map(|arg| arg.to_str()?.strip_prefix('@'));
            assert_eq!(argfile.is_some(), inject);
            if let Some(argfile) = argfile {
                let text = std::fs::read_to_string(argfile).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                assert!(lines
                    .windows(2)
                    .any(|pair| pair == ["--extern", "mod_api=/sdk/api.rmeta"]));
                assert!(lines
                    .windows(2)
                    .any(|pair| pair == ["-L", "dependency=/sdk/deps"]));
            }
        }
        let args = vec![OsString::from("/pinned/rustc"), "-vV".into()];
        assert_eq!(plan.arguments(args.clone(), None, &dir).unwrap().1, args);
        assert!(plan
            .arguments(vec!["/other/rustc".into()], None, &dir)
            .unwrap_err()
            .contains("pinned"));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn no_cache_invokes_workspace_wrapper_or_compiler_directly() {
        let mut plan = plan();
        plan.cache_wrapper = None;
        let (program, args) = plan
            .arguments(
                vec![
                    "/workspace-wrapper".into(),
                    "/pinned/rustc".into(),
                    "-vV".into(),
                ],
                None,
                std::path::Path::new("/unused"),
            )
            .unwrap();
        assert_eq!(program, PathBuf::from("/workspace-wrapper"));
        assert_eq!(args[0], "/pinned/rustc");
        assert_eq!(
            plan.arguments(
                vec!["/pinned/rustc".into(), "-vV".into()],
                None,
                std::path::Path::new("/unused")
            )
            .unwrap()
            .0,
            PathBuf::from("/pinned/rustc")
        );
    }
    #[test]
    fn response_file_args_receive_sdk_bindings_and_skip_proc_macros() {
        let plan = plan();
        let dir = std::env::temp_dir().join(format!("registry-rustc-rsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content, inject) in [
            (
                "target.rsp",
                "--crate-name\r\nhorizon_patch\r\n--target\r\ngame-target\r\n--crate-type\r\ndylib\r\n",
                true,
            ),
            (
                "target-eq.rsp",
                "--target=game-target\n--crate-type=lib\n",
                true,
            ),
            (
                "proc-macro.rsp",
                "--target\ngame-target\n--crate-type\nproc-macro\n",
                false,
            ),
            (
                "host.rsp",
                "--target\nhost-target\n--crate-type\nlib\n",
                false,
            ),
        ] {
            let rsp = dir.join(name);
            std::fs::write(&rsp, content).unwrap();
            let rsp_arg = OsString::from(format!("@{}", rsp.display()));
            let args: Vec<OsString> = vec![
                "/workspace-wrapper".into(),
                "/pinned/rustc".into(),
                rsp_arg.clone(),
            ];
            let (program, output) = plan
                .arguments(args.clone(), Some("/mod".into()), &dir)
                .unwrap();
            assert_eq!(program, PathBuf::from("/cache"));
            assert!(output.starts_with(&args));
            let injected: Vec<&str> = output[args.len()..]
                .iter()
                .filter_map(|arg| arg.to_str()?.strip_prefix('@'))
                .collect();
            assert_eq!(injected.len(), usize::from(inject), "case {name}");
            if let Some(argfile) = injected.first() {
                let text = std::fs::read_to_string(argfile).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                assert!(lines
                    .windows(2)
                    .any(|pair| pair == ["--extern", "mod_api=/sdk/api.rmeta"]));
                assert!(lines
                    .windows(2)
                    .any(|pair| pair == ["-L", "dependency=/sdk/deps"]));
            }
        }
        let cycle = dir.join("cycle.rsp");
        std::fs::write(&cycle, format!("@{}\n", cycle.display())).unwrap();
        let err = plan
            .arguments(
                vec![
                    "/pinned/rustc".into(),
                    OsString::from(format!("@{}", cycle.display())),
                ],
                Some("/mod".into()),
                &dir,
            )
            .unwrap_err();
        assert!(err.contains("nesting limit"), "unexpected error: {err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn wrapper_command_isolates_child_from_console_on_windows() {
        const ROLE_ENV: &str = "HORIZON_TEST_REGISTRY_RUSTC_ROLE";
        const PARENT_PID_ENV: &str = "HORIZON_TEST_REGISTRY_RUSTC_PARENT_PID";
        const TEST_NAME: &str =
            "native_mods::registry_rustc::tests::wrapper_command_isolates_child_from_console_on_windows";

        match std::env::var(ROLE_ENV).ok().as_deref() {
            Some("child") => {
                use windows_sys::Win32::System::Console::{
                    GetConsoleProcessList, GetConsoleWindow,
                };
                use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

                assert!(
                    std::env::var_os(PLAN).is_none(),
                    "wrapper_command must scrub {PLAN} from child env"
                );
                let parent_pid: u32 = std::env::var(PARENT_PID_ENV)
                    .expect("missing parent pid")
                    .parse()
                    .expect("invalid parent pid");
                let mut pids = [0u32; 16];
                // SAFETY: Win32 console queries take a valid buffer and return opaque handles/counts.
                let (hwnd, visible, count) = unsafe {
                    let hwnd = GetConsoleWindow();
                    let visible = !hwnd.is_null() && IsWindowVisible(hwnd) != 0;
                    let count =
                        GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) as usize;
                    (hwnd, visible, count)
                };
                assert!(
                    !visible,
                    "wrapped child opened a visible console window ({hwnd:?})"
                );
                let attached = &pids[..count.min(pids.len())];
                assert!(
                    !attached.contains(&parent_pid),
                    "wrapped child inherited parent console (parent={parent_pid}, attached={attached:?}); CREATE_NO_WINDOW is missing"
                );
                return;
            }
            Some("driver") => {
                assert_eq!(
                    std::env::var(PLAN).ok().as_deref(),
                    Some("sentinel"),
                    "driver must receive seeded {PLAN}"
                );
                let exe = std::env::current_exe().unwrap();
                let output = wrapper_command(
                    exe,
                    vec![
                        "--include-ignored".into(),
                        "--exact".into(),
                        TEST_NAME.into(),
                        "--test-threads=1".into(),
                    ],
                )
                .env(ROLE_ENV, "child")
                .env(PARENT_PID_ENV, std::process::id().to_string())
                .output()
                .unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    output.status.success() && stdout.contains("1 passed"),
                    "console isolation child failed (status={}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
                    output.status
                );
                return;
            }
            _ => {}
        }

        let exe = std::env::current_exe().unwrap();
        let output = Command::new(exe)
            .args([
                "--include-ignored",
                "--exact",
                TEST_NAME,
                "--test-threads=1",
            ])
            .env(ROLE_ENV, "driver")
            .env(PLAN, "sentinel")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "console isolation driver failed (status={}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
    }
}
