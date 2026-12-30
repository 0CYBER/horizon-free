//! Opening a folder or file in the desktop's own handler, as `Blaze3D.openPath` does: vanilla
//! hands `path.normalize().toUri()` to `SDL_OpenURL`, which on Windows is ShellExecute's `open`
//! verb, so a folder opens in the user's default file manager (File Explorer when none is set).
//! Starting `explorer` directly, or `SHOpenFolderAndSelectItems` (which the `open` crate uses for
//! a directory), always opens File Explorer (#15259).
//!
//! Paths are resolved in the game's filesystem context before they are handed over: a desktop
//! process may not inherit Windows AppData virtualization.
#[cfg(not(windows))]
use std::path::PathBuf;
use std::{io, path::Path};

static DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A windowless client has no desktop to send files or links to. This is process-wide,
/// including requests made by background workers, and cannot be undone by a settings change.
pub fn enter_agent_session() {
    DISABLED.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn agent_session() -> bool {
    DISABLED.load(std::sync::atomic::Ordering::Relaxed)
}

fn require_desktop() -> io::Result<()> {
    if agent_session() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no desktop in an agent session",
        ));
    }
    Ok(())
}

/// How a path is handed to the desktop.
#[derive(Debug, PartialEq, Eq)]
pub enum Opener {
    /// ShellExecute's default verb on this `file:` URI (Windows).
    #[cfg(windows)]
    Shell(String),
    /// The desktop opener (`open` on macOS, `xdg-open` elsewhere) with this path.
    #[cfg(not(windows))]
    Program(&'static str, PathBuf),
}

/// The opener for `path`, which must exist. It names the path's physical location; on Windows
/// without the verbatim (`\\?\`) prefix where a plain path names it, as `Path.toUri` would.
pub fn opener(path: &Path) -> io::Result<Opener> {
    #[cfg(windows)]
    {
        let physical = dunce::canonicalize(path)?;
        Ok(Opener::Shell(file_uri(&physical, physical.is_dir())))
    }
    #[cfg(not(windows))]
    {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        Ok(Opener::Program(program, std::fs::canonicalize(path)?))
    }
}

/// Opens `path` without waiting for its handler.
pub fn open_path(path: &Path) -> io::Result<()> {
    require_desktop()?;
    match opener(path)? {
        // ShellExecuteExW with the default verb: `open` only takes its folder shortcut
        // (SHOpenFolderAndSelectItems) for a path that is a directory, never for a URI.
        #[cfg(windows)]
        Opener::Shell(uri) => open::that_detached(uri),
        #[cfg(not(windows))]
        Opener::Program(program, path) => spawn(program, path.as_os_str()),
    }
}

/// `Blaze3D.openUri`: the desktop's handler for a link, which is handed over as it is (no path
/// is resolved). On Windows ShellExecute keeps it one Unicode value, without passing its query
/// string through a command interpreter.
///
/// Defense in depth at this layer, whatever a caller checked: only `http`/`https` URIs (the
/// schemes every existing caller legitimately passes) reach the opener, as one argv value.
/// A value outside the allowlist — a `file:` or custom scheme, or a leading `-` that
/// `xdg-open`/`open` would read as one of its own options — is refused here instead.
pub fn open_uri(uri: &str) -> io::Result<()> {
    require_desktop()?;
    if !valid_open_uri(uri) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only http and https URIs can be opened",
        ));
    }
    #[cfg(windows)]
    return open::that_detached(uri);
    #[cfg(not(windows))]
    spawn(
        if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        },
        std::ffi::OsStr::new(uri),
    )
}

/// `Util.parseAndValidateUntrustedUri`'s shape: a syntactically valid scheme, allowlisted to
/// `http`/`https` (case-insensitive), and no whitespace or control characters. A leading `-`
/// can never pass: it is neither a valid scheme start nor in the allowlist.
fn valid_open_uri(uri: &str) -> bool {
    let Some(colon) = uri.find(':') else {
        return false;
    };
    let scheme = &uri[..colon];
    let mut chars = scheme.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    !uri.chars().any(|c| c.is_control() || c == ' ')
}

/// A web URL accepted from a client mod (`ClientHost::open_url`): `http://` or `https://`
/// (case-insensitive) with a non-empty host and no whitespace or control characters.
pub fn valid_web_url(uri: &str) -> bool {
    if !valid_open_uri(uri) || uri.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((_, rest)) = uri.split_once(':') else {
        return false;
    };
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return false;
    };
    let authority = after_slashes
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        let Some((inner, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty()
            && !after
                .strip_prefix(':')
                .is_some_and(|p| p.chars().all(|c| c.is_ascii_digit()))
        {
            return false;
        }
        inner
    } else {
        match host_port.split_once(':') {
            Some((h, port)) => {
                if !port.chars().all(|c| c.is_ascii_digit()) {
                    return false;
                }
                h
            }
            None => host_port,
        }
    };
    !host.is_empty()
}

/// Starts the desktop opener on `arg` and reaps it without blocking the UI thread.
#[cfg(not(windows))]
fn spawn(program: &str, arg: &std::ffi::OsStr) -> io::Result<()> {
    let mut child = std::process::Command::new(program)
        .arg(arg)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// `Path.toUri` of an absolute Windows path: `file:///C:/a%20b/` (a share is
/// `file://server/share/`), a directory with a trailing slash. The characters a URI path can't
/// hold are escaped; other characters, non-ASCII ones too, stay as they are.
#[cfg_attr(not(windows), allow(dead_code))]
fn file_uri(path: &Path, directory: bool) -> String {
    // dunce leaves a share (a mapped drive canonicalizes to one), a path past MAX_PATH or one
    // with a reserved name verbatim: `\\?\UNC\server\share` is `\\server\share`, `\\?\C:\` is `C:\`.
    let text = path.to_string_lossy();
    let text = if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    };
    let text = text.replace('\\', "/");
    let mut uri = String::from(if text.starts_with("//") {
        "file:"
    } else {
        "file:///"
    });
    for c in text.chars() {
        match c {
            ' ' | '"' | '#' | '%' | '<' | '>' | '?' | '[' | ']' | '^' | '`' | '{' | '|' | '}' => {
                uri.push_str(&format!("%{:02X}", c as u32));
            }
            c if c.is_ascii_control() => uri.push_str(&format!("%{:02X}", c as u32)),
            c => uri.push(c),
        }
    }
    if directory && !uri.ends_with('/') {
        uri.push('/');
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "horizon-desktop-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn a_uri_escapes_what_a_path_cannot_hold_and_keeps_the_rest() {
        let path = Path::new("C:\\Users\\a b\\packs & textures #1 50% [x] \u{2603}");
        assert_eq!(
            file_uri(path, true),
            "file:///C:/Users/a%20b/packs%20&%20textures%20%231%2050%25%20%5Bx%5D%20\u{2603}/"
        );
        assert_eq!(
            file_uri(Path::new(r"C:\shots\2026-11-11_10.00.00.png"), false),
            "file:///C:/shots/2026-11-11_10.00.00.png"
        );
        assert_eq!(
            file_uri(Path::new(r"\\server\share\packs"), true),
            "file://server/share/packs/"
        );
    }

    /// What dunce leaves verbatim (a share or mapped drive, a path past MAX_PATH) names the
    /// same location as its plain form: the share's host, the drive's path.
    #[test]
    fn a_verbatim_path_gives_the_uri_of_its_plain_form() {
        assert_eq!(
            file_uri(Path::new(r"\\?\UNC\server\share\packs"), true),
            "file://server/share/packs/"
        );
        assert_eq!(
            file_uri(Path::new(r"\\?\C:\games\resourcepacks"), true),
            "file:///C:/games/resourcepacks/"
        );
    }

    /// The folder goes to the shell as a `file:` URI (ShellExecute's association), not to
    /// `explorer`, and names the folder's one physical path.
    #[cfg(windows)]
    #[test]
    fn windows_hands_the_shell_the_folder_as_a_file_uri() {
        let scratch = Scratch::new();
        let folder = scratch.0.join("packs & textures \u{2603}");
        fs::create_dir(&folder).unwrap();
        let logical = folder.join("..").join("packs & textures \u{2603}");
        let Opener::Shell(uri) = opener(&logical).unwrap();
        let physical = dunce::canonicalize(&folder).unwrap();
        assert_eq!(uri, file_uri(&physical, true));
        assert!(uri.starts_with("file:///"));
        assert!(!uri.contains("/../"));
        assert!(!uri.contains("?"));
        assert!(uri.ends_with("packs%20&%20textures%20\u{2603}/"));
    }

    #[cfg(not(windows))]
    #[test]
    fn the_desktop_opener_gets_the_folder_s_physical_path() {
        let scratch = Scratch::new();
        let folder = scratch.0.join("packs");
        fs::create_dir(&folder).unwrap();
        let logical = folder.join("..").join("packs");
        let Opener::Program(_, path) = opener(&logical).unwrap();
        assert_eq!(path, fs::canonicalize(&folder).unwrap());
    }

    /// The layer refuses everything but `http`/`https`, so a leading-dash value can never
    /// reach `xdg-open`/`open` as an option and no other scheme reaches ShellExecute.
    /// The validation helper only: no real opener is invoked.
    #[test]
    fn open_uri_allows_only_http_and_https_schemes() {
        for ok in [
            "https://example.com/path?q=1",
            "http://example.com",
            "HTTPS://EXAMPLE.COM",
        ] {
            assert!(valid_open_uri(ok), "{ok}");
        }
        for bad in [
            "-a",
            "--help",
            "-oProxyCommand=x",
            "file:///etc/passwd",
            "ftp://example.com",
            "javascript:alert(1)",
            "example.com/no-scheme",
            "https://exa mple.com",
            "https://example.com/\u{1}",
            "//example.com/path",
            "://example.com",
            "",
        ] {
            assert!(!valid_open_uri(bad), "{bad}");
        }
    }

    #[test]
    fn valid_web_url_requires_http_or_https_with_a_host() {
        for ok in [
            "https://example.com",
            "http://example.com/wiki?page=1#top",
            "HTTPS://LOCALHOST:8080/docs",
            "http://[::1]:8080/status",
        ] {
            assert!(valid_web_url(ok), "{ok}");
        }
        for bad in [
            "http:",
            "https:",
            "http://",
            "https:///path",
            "https://?query=1",
            "https://#frag",
            "https://:8080",
            "https://user@",
            "https://user@:8080",
            "https://[]",
            "https://[::1",
            "https://example.com:abc",
            "http:example.com",
            "file:///C:/Windows",
            "ftp://example.com",
            "javascript:alert(1)",
            "https://exa mple.com",
            "https://exa\u{00A0}mple.com",
            "https://example.com/\n",
            "",
        ] {
            assert!(!valid_web_url(bad), "{bad}");
        }
    }

    #[test]
    fn a_missing_folder_is_not_handed_over() {
        let scratch = Scratch::new();
        assert_eq!(
            opener(&scratch.0.join("missing")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
