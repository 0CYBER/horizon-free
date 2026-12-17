"""Process environment overrides for tests that run child processes."""
from contextlib import contextmanager
import os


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
