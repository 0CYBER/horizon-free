"""Environment helpers for tests that run child processes."""
from contextlib import contextmanager
import os
import shutil
import subprocess
from pathlib import Path


def workflow_bash():
    """Find Bash for workflow steps that receive native paths from Python."""
    if os.name != "nt":
        # Workflow steps often run with a different cwd from the PATH lookup.
        bash = shutil.which("bash")
        return str(Path(bash).absolute()) if bash else None

    # On Windows shutil.which can search the current directory before PATH.
    paths = [Path(os.path.abspath(d)) for d in os.get_exec_path() if d]
    for folder in paths:
        if folder.name.lower() in ("system32", "windowsapps"):
            continue  # WSL launchers cannot use the native fixture paths.
        bash = folder / "bash.exe"
        if bash.is_file():
            return str(bash)
    # Git for Windows often puts only Git/cmd on PATH.
    for folder in paths:
        if folder.name.lower() == "cmd" and (folder / "git.exe").is_file():
            bash = folder.parent / "bin" / "bash.exe"
            if bash.is_file():
                return str(bash)
    return None


def bash_runs(bash, command):
    """Whether `bash` runs `command` without an error: the runners' steps use options of GNU's tools, and macOS's
    and BusyBox's tools of the same name lack some."""
    try:
        return bool(bash) and subprocess.run([bash, "-c", command], capture_output=True).returncode == 0
    except OSError:
        return False


def bash_at_least(bash, major, minor):
    """Whether `bash` is this version or later. macOS ships 3.2, which calls an empty array unbound under `set -u`
    (until 4.4) and goes on after a failed `[[` under `set -e` (until 4.1)."""
    return bash_runs(bash, f"(( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= {major * 100 + minor} ))")


def _empty_variable(key, value):
    # The Windows CRT treats an empty assignment as deletion. Keep the process
    # environment that children inherit in sync even when the CRT has lost a key.
    import ctypes

    set_variable = ctypes.WinDLL("kernel32", use_last_error=True).SetEnvironmentVariableW
    set_variable.argtypes = (ctypes.c_wchar_p, ctypes.c_wchar_p)
    if not set_variable(key, value):
        error = ctypes.get_last_error()
        if value is not None or error != 203:  # ERROR_ENVVAR_NOT_FOUND on a second deletion
            raise ctypes.WinError(error)


def _apply(values, clear):
    if clear:
        for key in os.environ.keys() - values.keys():
            old = os.environ.pop(key)
            if os.name == "nt" and old == "":
                _empty_variable(key, None)
    for key, value in values.items():
        if os.environ.get(key) != value:
            os.environ[key] = value
            if os.name == "nt" and value == "":
                _empty_variable(key, "")


@contextmanager
def patched_environment(values=None, clear=False, **overrides):
    """Patch the real environment so nested edits and removals reach children.

    Restore only changed entries. Rewriting an untouched empty GIT_CONFIG_VALUE_n
    with patch.dict can break the next Git command on Windows.
    """
    changes = {**(values or {}), **overrides}
    if os.name == "nt":
        changes = {key.upper(): value for key, value in changes.items()}
    original = os.environ.copy()
    try:
        _apply(changes, clear)
        yield os.environ
    finally:
        _apply(original, clear=True)
