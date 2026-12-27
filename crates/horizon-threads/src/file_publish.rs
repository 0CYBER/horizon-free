//! OS file publication and removal through open handles or descriptors.

use std::io;
#[cfg(windows)]
use std::mem::{offset_of, size_of, size_of_val};
#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle};
#[cfg(windows)]
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{HANDLE, RtlNtStatusToDosError};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
};
#[cfg(windows)]
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

// FILE_RENAME_INFORMATION ends in a variable-length UTF-16 name.
#[cfg(windows)]
#[repr(C)]
struct RenameBuffer {
    replace: u32,
    root: HANDLE,
    name_bytes: u32,
    name: [u16; 256],
}

#[cfg(windows)]
const _: () =
    assert!(offset_of!(RenameBuffer, root) == offset_of!(FILE_RENAME_INFORMATION, RootDirectory));
#[cfg(windows)]
const _: () = assert!(
    offset_of!(RenameBuffer, name_bytes) == offset_of!(FILE_RENAME_INFORMATION, FileNameLength)
);
#[cfg(windows)]
const _: () =
    assert!(offset_of!(RenameBuffer, name) == offset_of!(FILE_RENAME_INFORMATION, FileName));

/// Rename the file relative to an open destination directory. The source handle
/// needs DELETE access. The destination name must be one file name.
#[cfg(windows)]
pub fn rename_new(
    file: BorrowedHandle<'_>,
    target: BorrowedHandle<'_>,
    name: &str,
) -> io::Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/', ':', '\0']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut info = RenameBuffer {
        replace: 0,
        root: target.as_raw_handle(),
        name_bytes: 0,
        name: [0; 256],
    };
    for (index, col) in name.encode_utf16().enumerate() {
        *info
            .name
            .get_mut(index)
            .ok_or(io::ErrorKind::InvalidInput)? = col;
        info.name_bytes += size_of::<u16>() as u32;
    }
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: both handles and the correctly laid out buffers are live during
    // the synchronous call. The kernel receives a basename relative to target.
    let result = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
            FileRenameInformation,
        )
    };
    if result < 0 {
        // SAFETY: this maps the status value returned by NtSetInformationFile.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    Ok(())
}

/// FreeBSD 15.1 added `renameat2` to libc. Resolve it at run time so a binary still links and
/// starts on older releases that do not export the symbol.
#[cfg(target_os = "freebsd")]
fn renameat2_noreplace(
    fromfd: libc::c_int,
    from: *const libc::c_char,
    tofd: libc::c_int,
    to: *const libc::c_char,
) -> io::Result<()> {
    type RenameAt2 = unsafe extern "C" fn(
        libc::c_int,
        *const libc::c_char,
        libc::c_int,
        *const libc::c_char,
        libc::c_uint,
    ) -> libc::c_int;
    // SAFETY: `dlsym` with `RTLD_DEFAULT` searches the loaded libc for the symbol.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"renameat2".as_ptr()) };
    if symbol.is_null() {
        return Err(io::Error::from_raw_os_error(libc::ENOSYS));
    }
    // SAFETY: `dlsym` returned the address of `renameat2` from libc.
    let renameat2: RenameAt2 = unsafe { std::mem::transmute(symbol) };
    // SAFETY: callers pass valid NUL-terminated names for the call.
    let renamed = unsafe { renameat2(fromfd, from, tofd, to, libc::RENAME_NOREPLACE) };
    if renamed == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Rename the staged file relative to two open directories, refusing an existing target.
/// The name must be one path component.
#[cfg(target_os = "freebsd")]
pub fn rename_noreplace(
    source: &impl std::os::fd::AsFd,
    target: &impl std::os::fd::AsFd,
    name: &str,
) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::fd::AsRawFd;

    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = CString::new(name).map_err(|_| io::ErrorKind::InvalidInput)?;
    match renameat2_noreplace(
        source.as_fd().as_raw_fd(),
        name.as_ptr(),
        target.as_fd().as_raw_fd(),
        name.as_ptr(),
    ) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
            ) =>
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "export filesystem does not support atomic no-replace rename",
            ))
        }
        Err(error) => Err(error),
    }
}

/// Delete the file or empty directory when its remaining handles close.
#[cfg(windows)]
pub fn delete_on_close(file: &impl AsHandle) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the borrow keeps the handle open and the disposition stays live
    // with the size required for this information class.
    let result = unsafe {
        SetFileInformationByHandle(
            file.as_handle().as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of_val(&disposition) as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
