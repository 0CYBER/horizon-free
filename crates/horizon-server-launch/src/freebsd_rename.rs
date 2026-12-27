//! FreeBSD stand-in for the `libc` names `config.rs` uses.
//!
//! FreeBSD 15.1 added `renameat2` to libc. Older releases do not export it, so bind the call at
//! run time instead of linking it, and return `ENOTSUP` when it is absent or unsupported.
//! `config.rs` tries a hard link before calling this.

use std::ffi::{c_char, c_int, c_uint, c_void};

pub(crate) const AT_FDCWD: c_int = -100;
pub(crate) const RENAME_NOREPLACE: c_uint = 1;

const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
// FreeBSD <sys/errno.h>.
const EINVAL: c_int = 22;
const ENOTSUP: c_int = 45;
const ENOSYS: c_int = 78;

// On FreeBSD these live in libc: `dlsym` in <dlfcn.h>, and `errno` is the value returned by
// `__error()` in <errno.h>.
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn __error() -> *mut c_int;
}

fn set_errno(code: c_int) {
    // SAFETY: `__error` returns this thread's errno location on FreeBSD.
    unsafe { *__error() = code };
}

/// `renameat2` with `RENAME_NOREPLACE`, returning `ENOTSUP` when the symbol or flag is
/// unavailable. `config.rs` only uses this for the staged `server.toml` file publication.
///
/// # Safety
/// `from` and `to` must be valid NUL-terminated paths for the whole call, and the directory
/// descriptors must be open or `AT_FDCWD`.
pub(crate) unsafe fn renameat2(
    fromfd: c_int,
    from: *const c_char,
    tofd: c_int,
    to: *const c_char,
    flags: c_uint,
) -> c_int {
    type RenameAt2 =
        unsafe extern "C" fn(c_int, *const c_char, c_int, *const c_char, c_uint) -> c_int;
    // SAFETY: `dlsym` with `RTLD_DEFAULT` searches the loaded libc for the symbol.
    let symbol = unsafe { dlsym(RTLD_DEFAULT, c"renameat2".as_ptr()) };
    if symbol.is_null() {
        set_errno(ENOTSUP);
        return -1;
    }
    // SAFETY: `dlsym` returned the address of FreeBSD's `renameat2`.
    let renameat2: RenameAt2 = unsafe { std::mem::transmute(symbol) };
    // SAFETY: the caller guarantees both paths are valid NUL-terminated strings.
    let done = unsafe { renameat2(fromfd, from, tofd, to, flags) };
    if done == 0 {
        return 0;
    }
    // SAFETY: `__error` returns this thread's errno location on FreeBSD.
    let error = unsafe { *__error() };
    if error == EINVAL || error == ENOSYS || error == ENOTSUP {
        set_errno(ENOTSUP);
    }
    -1
}
