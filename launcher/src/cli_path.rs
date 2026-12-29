//! macOS: the launcher's command line tool, reachable from Terminal.
//!
//! The .dmg installs Horizon.app in Applications, so `horizon-launcher` is on no PATH. The
//! launcher links itself into `~/.local/bin` (where `packaging/server/install.sh` puts Horizon's
//! programs on Linux) and, when that folder is not on the PATH, adds one marked line to the
//! startup file of the shell in `$SHELL`: `.zshrc` (macOS's shell), `.bash_profile`, fish's
//! `$XDG_CONFIG_HOME/fish/conf.d/horizon.fish` (default: `~/.config/fish/conf.d/horizon.fish`),
//! else `.profile`. Both steps are idempotent; the Settings switch
//! (`cli_path`) and `horizon-launcher cli-path --remove` take them away again.
use crate::i18n::{tr, trf};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The folder under the home directory, as `install.sh` uses on Linux.
pub const BIN: &str = ".local/bin";
/// What marks the line this module writes, so writing it twice keeps one.
const MARK: &str = "# Horizon command line tool";

/// The folder the command line tool is linked into: `~/.local/bin`.
pub fn bin_dir(home: &Path) -> PathBuf {
    home.join(BIN)
}

/// The link itself: `~/.local/bin/horizon-launcher`.
pub fn link_path(home: &Path) -> PathBuf {
    bin_dir(home).join(crate::backend::LAUNCHER_BINARY)
}

/// Whether `dir` is one of `path`'s entries.
pub fn on_path(dir: &Path, path: Option<&OsStr>) -> bool {
    let Some(path) = path else {
        return false;
    };
    std::env::split_paths(path).any(|entry| entry.as_path() == dir)
}

fn shell_name(shell: &str) -> &str {
    shell.rsplit('/').next().unwrap_or(shell)
}

/// The startup file an interactive `shell` (`$SHELL`, such as `/bin/zsh`) reads.
pub fn startup_file(shell: &str, home: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
    match shell_name(shell) {
        "zsh" => home.join(".zshrc"),
        // Bash reads the first of these that exists: a new .bash_profile would hide the
        // initialization the player already has in .bash_login or .profile.
        "bash" => [".bash_profile", ".bash_login", ".profile"]
            .iter()
            .map(|name| home.join(name))
            .find(|file| file.exists())
            .unwrap_or_else(|| home.join(".bash_profile")),
        "fish" => xdg_config_home
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("fish/conf.d/horizon.fish"))
            .unwrap_or_else(|| home.join(".config/fish/conf.d/horizon.fish")),
        _ => home.join(".profile"),
    }
}

/// Every startup file `remove` cleans, whichever shell wrote the line: all of Bash's
/// candidates, since Bash reads whichever of them exists first, and both the default
/// and current fish configuration files.
pub fn startup_files(home: &Path, xdg_config_home: Option<&Path>) -> Vec<PathBuf> {
    let mut files = vec![
        home.join(".zshrc"),
        home.join(".bash_profile"),
        home.join(".bash_login"),
        home.join(".profile"),
        startup_file("fish", home, None),
        startup_file("fish", home, xdg_config_home),
    ];
    files.sort();
    files.dedup();
    files
}

/// `text` for a shell: one line prepending `dir` to the PATH, marked as Horizon's.
pub fn path_line(dir: &Path, shell: &str) -> String {
    let dir = shell_quote(dir);
    if shell_name(shell) == "fish" {
        // --path keeps the change in this shell's PATH, not in fish's universal
        // fish_user_paths, which deleting the startup file would not take back.
        format!("fish_add_path --path --prepend {dir} {MARK}")
    } else {
        format!("export PATH={dir}:\"$PATH\" {MARK}")
    }
}

/// `path` in single quotes, so spaces and anything else in it reach the shell as one word.
fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// Whether `bytes` already has a line this module wrote.
fn has_line_bytes(bytes: &[u8]) -> bool {
    bytes
        .split(|&b| b == b'\n')
        .any(|line| line.trim_ascii_end().ends_with(MARK.as_bytes()))
}

/// Whether `text` already has a line this module wrote.
pub fn has_line(text: &str) -> bool {
    has_line_bytes(text.as_bytes())
}

/// `bytes` with `line` at its end, or None when it (or another Horizon PATH line) is there.
fn add_line_bytes(bytes: &[u8], line: &str) -> Option<Vec<u8>> {
    if has_line_bytes(bytes) {
        return None;
    }
    let mut out = bytes.to_vec();
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(line.as_bytes());
    out.push(b'\n');
    Some(out)
}

/// `text` with `line` at its end, or None when it (or another Horizon PATH line) is there.
pub fn add_line(text: &str, line: &str) -> Option<String> {
    add_line_bytes(text.as_bytes(), line)
        .map(|bytes| String::from_utf8(bytes).expect("valid UTF-8 inputs stay UTF-8"))
}

/// `bytes` without the line this module wrote; everything else (including non-UTF-8 bytes) stays.
fn remove_line_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        if !line.trim_ascii_end().ends_with(MARK.as_bytes()) {
            out.extend_from_slice(line);
        }
    }
    out
}

/// `text` without the line this module wrote; everything else stays.
pub fn remove_line(text: &str) -> String {
    String::from_utf8(remove_line_bytes(text.as_bytes())).expect("valid UTF-8 input stays UTF-8")
}

/// Portion of a shell line before an unquoted `#` comment.
fn strip_shell_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_ws = true;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            prev_ws = false;
            continue;
        }
        match ch {
            '\\' if !in_single => {
                escaped = true;
                prev_ws = false;
            }
            '\'' if !in_double => {
                in_single = !in_single;
                prev_ws = false;
            }
            '"' if !in_single => {
                in_double = !in_double;
                prev_ws = false;
            }
            '#' if !in_single && !in_double && prev_ws => return &line[..i],
            c => prev_ws = c.is_whitespace() || matches!(c, ';' | '&' | '|'),
        }
    }
    line
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathValue {
    Assignment,
    Words,
    FishPath,
}

/// Check the entries in one assignment value or argument list, keeping quoted spaces.
fn value_mentions_dir(value: &str, dir: &str, kind: PathValue, mut quote: Option<char>) -> bool {
    let matches_entry = |entry: &str, home_alias| {
        let entry = entry.trim_end_matches('/');
        entry == dir
            || (home_alias
                && matches!(
                    entry,
                    "$HOME/.local/bin" | "${HOME}/.local/bin" | "~/.local/bin"
                ))
    };
    let mut entry = String::new();
    let mut home_alias = false;
    let mut chars = value.chars().peekable();
    while let Some(mut ch) = chars.next() {
        if quote == Some(ch) {
            quote = None;
            continue;
        }
        if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
            continue;
        }
        let escaped = ch == '\\'
            && chars.peek().is_some_and(|&next| {
                quote.is_none() || (quote == Some('"') && matches!(next, '$' | '"' | '\\' | '`'))
            });
        if escaped {
            ch = chars.next().unwrap();
        }

        let unquoted = quote.is_none() && !escaped;
        let end = unquoted && matches!(ch, ';' | ')' | '&' | '|');
        let blank = unquoted && ch.is_ascii_whitespace();
        if end || blank || (ch == ':' && kind != PathValue::Words) {
            if matches_entry(&entry, home_alias) {
                return true;
            }
            if end || (blank && kind == PathValue::Assignment) {
                return false;
            }
            entry.clear();
            home_alias = false;
        } else {
            if entry.is_empty() {
                home_alias =
                    (ch == '$' && !escaped && quote != Some('\'')) || (ch == '~' && unquoted);
            }
            entry.push(ch);
        }
    }
    matches_entry(&entry, home_alias)
}

/// Split complete shell words or simple statements without splitting quoted values or arrays.
fn shell_parts(code: &str, separator: impl Fn(char) -> bool) -> impl Iterator<Item = &str> {
    let mut chars = code.char_indices();
    let mut start = 0;
    std::iter::from_fn(move || {
        let rest = code.get(start..)?;
        let mut quote = None;
        let mut depth = 0usize;
        while let Some((at, ch)) = chars.next() {
            match (quote, ch) {
                (Some(q), _) if q == ch => quote = None,
                (None, '\'' | '"') => quote = Some(ch),
                (None | Some('"'), '\\') => {
                    chars.next();
                }
                (None, '(') => depth += 1,
                (None, ')') => depth = depth.saturating_sub(1),
                (None, _) if depth == 0 && separator(ch) => {
                    let part = &code[start..at];
                    start = at + ch.len_utf8();
                    return Some(part);
                }
                _ => {}
            }
        }
        start = code.len() + 1;
        Some(rest)
    })
}

fn command_mentions_dir(code: &str, dir: &str) -> bool {
    let mut words = shell_parts(code, char::is_whitespace)
        .filter(|word| !word.is_empty())
        .peekable();
    words.next_if(|word| matches!(*word, "then" | "else"));
    if words.next_if_eq(&"fish_add_path").is_some() {
        return words.any(|word| value_mentions_dir(word, dir, PathValue::Words, None));
    }
    if words.next_if_eq(&"set").is_some() {
        // Fish `set [-gx ...] PATH ...` or `set [-U ...] fish_user_paths ...`.
        let kind = match words.find(|word| !word.starts_with('-')) {
            Some("PATH") => PathValue::FishPath,
            Some("fish_user_paths") => PathValue::Words,
            _ => return false,
        };
        return words.any(|word| value_mentions_dir(word, dir, kind, None));
    }

    let exported = words
        .next_if(|word| matches!(*word, "export" | "typeset" | "declare"))
        .is_some();
    for word in words {
        if !exported && !word.contains('=') {
            break;
        }
        let quote = word
            .chars()
            .next()
            .filter(|ch| exported && matches!(ch, '\'' | '"'));
        let word = if quote.is_some() { &word[1..] } else { word };
        for (marker, kind) in [
            ("PATH=", PathValue::Assignment),
            ("PATH+=", PathValue::Assignment),
            ("path=(", PathValue::Words),
            ("path+=(", PathValue::Words),
        ] {
            if word
                .strip_prefix(marker)
                .is_some_and(|value| value_mentions_dir(value, dir, kind, quote))
            {
                return true;
            }
        }
    }
    false
}

fn path_mentions_dir(code: &str, dir: &str) -> bool {
    shell_parts(code, |ch| matches!(ch, ';' | '&' | '|'))
        .any(|command| command_mentions_dir(command, dir))
}

/// Whether `bytes` already puts `dir` (or the usual `$HOME/.local/bin`) on the PATH.
/// Comments and unrelated variables (such as `XDG_BIN_HOME`) do not count.
fn mentions_dir_bytes(bytes: &[u8], dir: &Path) -> bool {
    let dir = dir.to_string_lossy();
    bytes.split(|&b| b == b'\n').any(|raw| {
        let line = String::from_utf8_lossy(raw);
        let code = strip_shell_comment(&line);
        path_mentions_dir(code, dir.as_ref())
    })
}

#[cfg(test)]
fn mentions_dir(text: &str, dir: &Path) -> bool {
    mentions_dir_bytes(text.as_bytes(), dir)
}

/// Whether `exe` lives somewhere that stays when this session ends: not inside a mounted
/// disk image (`/Volumes/...`), which is how a .dmg is opened before its app is dragged out.
pub fn durable(exe: &Path) -> bool {
    !exe.starts_with("/Volumes")
}

/// What `install` changed.
#[derive(Debug, PartialEq, Eq)]
pub struct Installed {
    /// The link in `~/.local/bin`.
    pub link: PathBuf,
    /// The startup file the PATH line went into; None when the PATH already had the folder.
    pub startup: Option<PathBuf>,
}

/// Links this launcher into `~/.local/bin` and puts that folder on the shell's PATH.
pub fn install(exe: &Path) -> Result<Installed, String> {
    let home = dirs::home_dir().ok_or_else(|| tr("No home folder.").to_string())?;
    if !durable(exe) {
        return Err(tr("Horizon runs from a disk image: move it to Applications first.").into());
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    install_in(
        exe,
        &home,
        &shell,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("XDG_CONFIG_HOME")
            .as_deref()
            .map(Path::new),
    )
}

fn install_in(
    exe: &Path,
    home: &Path,
    shell: &str,
    path: Option<&OsStr>,
    xdg_config_home: Option<&Path>,
) -> Result<Installed, String> {
    let dir = bin_dir(home);
    let link = link_path(home);
    fs::create_dir_all(&dir).map_err(|e| {
        trf(
            "Could not make {path}: {error}",
            &[
                ("path", &dir.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })?;
    put_link(exe, &link)?;
    let mut startup = None;
    if !on_path(&dir, path) {
        let file = startup_file(shell, home, xdg_config_home);
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                return Err(trf(
                    "Could not read {path}: {error}",
                    &[
                        ("path", &file.display().to_string()),
                        ("error", &e.to_string()),
                    ],
                ));
            }
        };
        let line = (!mentions_dir_bytes(&bytes, &dir)).then(|| path_line(&dir, shell));
        if let Some(next) = line
            .as_deref()
            .and_then(|line| add_line_bytes(&bytes, line))
        {
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    trf(
                        "Could not make {path}: {error}",
                        &[
                            ("path", &parent.display().to_string()),
                            ("error", &e.to_string()),
                        ],
                    )
                })?;
            }
            write_file(&file, &next).map_err(|e| {
                trf(
                    "Could not write {path}: {error}",
                    &[
                        ("path", &file.display().to_string()),
                        ("error", &e.to_string()),
                    ],
                )
            })?;
            startup = Some(file);
        }
    }
    Ok(Installed { link, startup })
}

fn temp_path_beside(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(OsStr::to_os_string)
        .unwrap_or_default();
    name.push(format!(".horizon-tmp.{}", std::process::id()));
    target.with_file_name(name)
}

/// Writes `bytes` to `file` atomically through a temporary file beside the resolved target.
/// Symlinked startup files (such as dotfiles) are written through to their target so the link
/// stays intact, and existing file permissions are preserved.
fn write_file(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let (target, perms) = match fs::metadata(file) {
        Ok(meta) => (fs::canonicalize(file)?, Some(meta.permissions())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if fs::symlink_metadata(file).is_ok_and(|meta| meta.file_type().is_symlink()) {
                // Dangling symlink: write through it so its target is created and the link stays.
                return fs::write(file, bytes);
            }
            (file.to_path_buf(), None)
        }
        Err(e) => return Err(e),
    };
    let temp = temp_path_beside(&target);
    fs::write(&temp, bytes)?;
    if let Some(perms) = perms {
        if let Err(e) = fs::set_permissions(&temp, perms) {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
    }
    if let Err(e) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _at: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        tr("Only Unix systems have symbolic links."),
    ))
}

/// Whether a link's target is one Horizon made: a launcher binary, wherever its app is now.
/// A link to anything else is the player's and is never replaced or removed.
fn managed(target: &Path) -> bool {
    target.file_name() == Some(OsStr::new(crate::backend::LAUNCHER_BINARY))
}

/// Makes `at` a link to `exe`: leaves the one already right, retargets Horizon's own, and
/// never replaces a program that is not a link.
fn put_link(exe: &Path, at: &Path) -> Result<(), String> {
    match fs::symlink_metadata(at) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = fs::read_link(at).ok();
            if target.as_deref() == Some(exe) {
                return Ok(());
            }
            if !target.as_deref().is_some_and(managed) {
                return Err(trf(
                    "{path} is not a link Horizon made; leaving it.",
                    &[("path", &at.display().to_string())],
                ));
            }
            fs::remove_file(at).map_err(|e| {
                trf(
                    "Could not replace {path}: {error}",
                    &[
                        ("path", &at.display().to_string()),
                        ("error", &e.to_string()),
                    ],
                )
            })?;
        }
        Ok(_) => {
            return Err(trf(
                "{path} is not a link Horizon made; leaving it.",
                &[("path", &at.display().to_string())],
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(trf(
                "Could not read {path}: {error}",
                &[
                    ("path", &at.display().to_string()),
                    ("error", &e.to_string()),
                ],
            ));
        }
    }
    symlink(exe, at).map_err(|e| {
        trf(
            "Could not link {path}: {error}",
            &[
                ("path", &at.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })
}

/// What `remove` changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Removed {
    /// Whether the link was there to remove.
    pub link: bool,
    /// The startup files the PATH line left.
    pub startup: Vec<PathBuf>,
}

/// Takes the link and the PATH line away, leaving everything else.
pub fn remove() -> Result<Removed, String> {
    let home = dirs::home_dir().ok_or_else(|| tr("No home folder.").to_string())?;
    remove_in(
        &home,
        std::env::var_os("XDG_CONFIG_HOME")
            .as_deref()
            .map(Path::new),
    )
}

fn remove_in(home: &Path, xdg_config_home: Option<&Path>) -> Result<Removed, String> {
    let link = link_path(home);
    let mut removed = Removed::default();
    let ours = fs::symlink_metadata(&link).is_ok_and(|meta| meta.file_type().is_symlink())
        && fs::read_link(&link).is_ok_and(|target| managed(&target));
    if ours {
        fs::remove_file(&link).map_err(|e| {
            trf(
                "Could not remove {path}: {error}",
                &[
                    ("path", &link.display().to_string()),
                    ("error", &e.to_string()),
                ],
            )
        })?;
        removed.link = true;
    }
    for file in startup_files(home, xdg_config_home) {
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(trf(
                    "Could not read {path}: {error}",
                    &[
                        ("path", &file.display().to_string()),
                        ("error", &e.to_string()),
                    ],
                ));
            }
        };
        let next = remove_line_bytes(&bytes);
        if next == bytes {
            continue;
        }
        write_file(&file, &next).map_err(|e| {
            trf(
                "Could not write {path}: {error}",
                &[
                    ("path", &file.display().to_string()),
                    ("error", &e.to_string()),
                ],
            )
        })?;
        removed.startup.push(file);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_entries_are_folders_not_prefixes() {
        let path = std::env::join_paths(["/a/bin", "/home/me/.local/bin"]).unwrap();
        assert!(on_path(Path::new("/home/me/.local/bin"), Some(&path)));
        assert!(!on_path(Path::new("/home/me/.local"), Some(&path)));
        assert!(!on_path(Path::new("/home/me/.local/bin"), None));
    }

    #[test]
    fn each_shell_reads_its_own_startup_file() {
        let home = Path::new("/home/me");
        assert_eq!(startup_file("/bin/zsh", home, None), home.join(".zshrc"));
        assert_eq!(
            startup_file("/usr/local/bin/bash", home, None),
            home.join(".bash_profile")
        );
        assert_eq!(
            startup_file("fish", home, None),
            home.join(".config/fish/conf.d/horizon.fish")
        );
        assert_eq!(startup_file("/bin/dash", home, None), home.join(".profile"));
    }

    #[test]
    fn the_path_line_is_added_once_and_removed_cleanly() {
        let dir = Path::new("/home/me/.local/bin");
        let line = path_line(dir, "/bin/zsh");
        let once = add_line("export FOO=1\n", &line).unwrap();
        assert!(has_line(&once));
        assert_eq!(add_line(&once, &line), None);
        assert_eq!(remove_line(&once), "export FOO=1\n");
        // Only its own line goes, wherever it is.
        let text = format!("one\n{line}\ntwo\n");
        assert_eq!(remove_line(&text), "one\ntwo\n");
    }

    #[test]
    fn fish_gets_fish_syntax() {
        let line = path_line(Path::new("/home/me/.local/bin"), "fish");
        // --path: this shell's PATH, not the universal fish_user_paths the file can't remove.
        assert!(
            line.starts_with("fish_add_path --path --prepend "),
            "{line}"
        );
        assert!(!line.contains("export PATH"), "{line}");
    }

    #[test]
    fn a_folder_already_named_in_the_profile_is_not_added_again() {
        let dir = Path::new("/home/me/.local/bin");
        assert!(mentions_dir("export PATH=\"$HOME/.local/bin:$PATH\"", dir));
        assert!(mentions_dir("path=(~/.local/bin $path)", dir));
        assert!(mentions_dir(
            "export PATH=\"/home/me/.local/bin:$PATH\"",
            dir
        ));
        assert!(mentions_dir("fish_add_path ~/.local/bin", dir));
        assert!(mentions_dir("set -gx PATH $HOME/.local/bin $PATH", dir));
        assert!(!mentions_dir("export PATH=\"/usr/bin:$PATH\"", dir));
        // Unrelated variables and aliases do not put the folder on PATH.
        assert!(!mentions_dir(
            "export XDG_BIN_HOME=\"$HOME/.local/bin\"",
            dir
        ));
        assert!(!mentions_dir("alias foo=\"$HOME/.local/bin/foo\"", dir));
        assert!(!mentions_dir("echo ~/.local/bin # PATH=", dir));
        // A comment mentions it without putting it on the PATH.
        assert!(!mentions_dir("# Add ~/.local/bin later", dir));
        assert!(!mentions_dir(
            "# export PATH=\"$HOME/.local/bin:$PATH\"",
            dir
        ));
    }

    #[test]
    fn profile_path_entries_require_complete_directories() {
        let dir = Path::new("/home/me here/.local/bin");
        for line in [
            r#"export PATH="$PATH:${HOME}/.local/bin/""#,
            r#"export "PATH=$HOME/.local/bin:$PATH""#,
            "set -gx EDITOR vim; fish_add_path --path ~/.local/bin",
            "true; set -U fish_user_paths ~/.local/bin",
            r#"PATH+=":/home/me here/.local/bin/""#,
            "PATH=/home/me\\ here/.local/bin:$PATH",
            r#"path+=("$HOME"/.local/bin/ $path)"#,
            "fish_add_path --path ~/.local/bin/",
            r#"set -gx PATH "/home/me here/.local/bin/" $PATH"#,
            "set -U fish_user_paths $fish_user_paths $HOME/.local/bin/",
        ] {
            assert!(mentions_dir(line, dir), "{line}");
        }
        for line in [
            r#"export PATH="$HOME/.local/bin-old:$PATH""#,
            r#"export PATH="/home/me here/.local/bin"/tools:$PATH"#,
            r#"export PATH="/other/home/me here/.local/bin:$PATH""#,
            r#"export PATH="/home/me here/.local/bin :$PATH""#,
            r#"export PATH="$PATH" OTHER="$HOME/.local/bin""#,
            "export NOTE='example PATH=$HOME/.local/bin goes here'",
            "echo ' PATH=$HOME/.local/bin'",
            "set -gx EDITOR 'one; fish_add_path --path ~/.local/bin'",
            "set -gx EDITOR vim;# fish_add_path --path ~/.local/bin",
            "export PATH='$HOME/.local/bin':$PATH",
            "path=(~/.local/bin-old $path) # ~/.local/bin",
            "fish_add_path --path $HOME/.local/bin/tools",
            "set -gx PATH ~/.local/bin-old $PATH",
            "set -U fish_user_paths '~/.local/bin'",
        ] {
            assert!(!mentions_dir(line, dir), "{line}");
        }
    }

    #[test]
    fn bash_writes_the_startup_file_it_already_reads() {
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join(".profile");
        fs::write(&profile, "export FOO=1\n").unwrap();
        assert_eq!(startup_file("/bin/bash", home.path(), None), profile);
        let login = home.path().join(".bash_login");
        fs::write(&login, "").unwrap();
        assert_eq!(startup_file("/bin/bash", home.path(), None), login);
        let bash_profile = home.path().join(".bash_profile");
        fs::write(&bash_profile, "").unwrap();
        assert_eq!(startup_file("/bin/bash", home.path(), None), bash_profile);
        // Removal cleans every file Bash may read, whichever one has the line.
        let files = startup_files(home.path(), None);
        for file in [&profile, &login, &bash_profile] {
            assert!(files.contains(file), "{file:?} not in {files:?}");
        }
    }

    #[test]
    fn a_path_with_a_quote_stays_one_shell_word() {
        assert_eq!(
            shell_quote(Path::new("/it's here/bin")),
            "'/it'\\''s here/bin'"
        );
    }

    #[test]
    fn a_launcher_on_a_mounted_disk_image_is_not_linked() {
        assert!(!durable(Path::new(
            "/Volumes/Horizon/Horizon.app/Contents/MacOS/horizon-launcher"
        )));
        assert!(durable(Path::new(
            "/Applications/Horizon.app/Contents/MacOS/horizon-launcher"
        )));
    }

    #[cfg(unix)]
    #[test]
    fn installing_links_the_launcher_and_adds_one_path_line() {
        let home = tempfile::tempdir().unwrap();
        let exe = home
            .path()
            .join("Horizon.app/Contents/MacOS/horizon-launcher");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "").unwrap();
        let path = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();

        let first = install_in(&exe, home.path(), "/bin/zsh", Some(&path), None).unwrap();
        assert_eq!(first.link, home.path().join(".local/bin/horizon-launcher"));
        assert_eq!(fs::read_link(&first.link).unwrap(), exe);
        assert_eq!(first.startup, Some(home.path().join(".zshrc")));
        let profile = fs::read_to_string(home.path().join(".zshrc")).unwrap();
        assert_eq!(profile.matches(MARK).count(), 1);

        // Again: one link, one line.
        let second = install_in(&exe, home.path(), "/bin/zsh", Some(&path), None).unwrap();
        assert_eq!(second.startup, None);
        assert_eq!(
            fs::read_to_string(home.path().join(".zshrc")).unwrap(),
            profile
        );

        // A launcher moved (another app folder): the link follows it.
        let moved = home
            .path()
            .join("Applications/Horizon.app/Contents/MacOS/horizon-launcher");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::write(&moved, "").unwrap();
        install_in(&moved, home.path(), "/bin/zsh", Some(&path), None).unwrap();
        assert_eq!(fs::read_link(&first.link).unwrap(), moved);

        // Removing takes the link and the line, not the rest of the profile.
        fs::write(
            home.path().join(".zshrc"),
            format!("{profile}export FOO=1\n"),
        )
        .unwrap();
        let removed = remove_in(home.path(), None).unwrap();
        assert!(removed.link);
        assert_eq!(removed.startup, vec![home.path().join(".zshrc")]);
        assert!(fs::symlink_metadata(&first.link).is_err());
        assert_eq!(
            fs::read_to_string(home.path().join(".zshrc")).unwrap(),
            "export FOO=1\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn installing_adds_the_path_entry_when_the_profile_only_has_neighbors() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("player's home");
        fs::create_dir(&home).unwrap();
        let exe = home.join("horizon-launcher");
        fs::write(&exe, "").unwrap();
        let profile = home.join(".zshrc");

        let neighbors = format!(
            "export PATH=\"$HOME/.local/bin-old:$PATH\"\r\nexport PATH={}:\"$PATH\" # keep this\r\n",
            shell_quote(&bin_dir(&home).join("tools"))
        );
        let mut original = b"# caf\xe9\r\n".to_vec();
        original.extend_from_slice(neighbors.as_bytes());
        fs::write(&profile, &original).unwrap();

        let installed = install_in(&exe, &home, "zsh", None, None).unwrap();
        assert_eq!(installed.startup.as_deref(), Some(profile.as_path()));
        let after_install = fs::read(&profile).unwrap();
        let added = after_install.strip_prefix(original.as_slice()).unwrap();
        assert_eq!(
            added,
            format!("{}\n", path_line(&bin_dir(&home), "zsh")).as_bytes()
        );
        assert_eq!(
            install_in(&exe, &home, "zsh", None, None).unwrap().startup,
            None
        );
        assert_eq!(fs::read(&profile).unwrap(), after_install);
    }

    #[cfg(unix)]
    #[test]
    fn installing_preserves_profiles_that_already_add_the_path() {
        let home = tempfile::tempdir().unwrap();
        let exe = home.path().join("horizon-launcher");
        fs::write(&exe, "").unwrap();
        for (shell, text) in [
            ("/bin/zsh", "export \"PATH=$HOME/.local/bin:$PATH\"\n"),
            ("/bin/fish", "true; fish_add_path --path ~/.local/bin\n"),
        ] {
            let profile = startup_file(shell, home.path(), None);
            fs::create_dir_all(profile.parent().unwrap()).unwrap();
            fs::write(&profile, text).unwrap();

            let installed = install_in(&exe, home.path(), shell, None, None).unwrap();
            assert_eq!(installed.startup, None);
            assert_eq!(fs::read(&profile).unwrap(), text.as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_foreign_link_is_neither_replaced_nor_removed() {
        let home = tempfile::tempdir().unwrap();
        let exe = home
            .path()
            .join("Horizon.app/Contents/MacOS/horizon-launcher");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "").unwrap();
        let wrapper = home.path().join("bin/my-wrapper");
        fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
        fs::write(&wrapper, "").unwrap();
        let at = link_path(home.path());
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        symlink(&wrapper, &at).unwrap();

        let error = install_in(&exe, home.path(), "/bin/zsh", None, None).unwrap_err();
        assert!(error.contains("not a link Horizon made"), "{error}");
        assert_eq!(fs::read_link(&at).unwrap(), wrapper);
        // Removing leaves it too: it is not Horizon's to take away.
        let removed = remove_in(home.path(), None).unwrap();
        assert!(!removed.link);
        assert_eq!(fs::read_link(&at).unwrap(), wrapper);
    }

    #[cfg(unix)]
    #[test]
    fn installing_never_replaces_a_program_that_is_not_our_link() {
        let home = tempfile::tempdir().unwrap();
        let exe = home.path().join("horizon-launcher");
        fs::write(&exe, "").unwrap();
        let at = link_path(home.path());
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, "a real program").unwrap();
        let error = install_in(&exe, home.path(), "/bin/zsh", None, None).unwrap_err();
        assert!(error.contains("not a link Horizon made"), "{error}");
        assert_eq!(fs::read_to_string(&at).unwrap(), "a real program");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_startup_file_writes_through_and_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let exe = home
            .path()
            .join("Horizon.app/Contents/MacOS/horizon-launcher");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "").unwrap();

        let dotfiles = home.path().join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("zshrc");
        fs::write(&target, "export FOO=1\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();

        let zshrc = home.path().join(".zshrc");
        symlink(&target, &zshrc).unwrap();

        let path = std::env::join_paths(["/usr/bin"]).unwrap();
        let installed = install_in(&exe, home.path(), "/bin/zsh", Some(&path), None).unwrap();
        assert_eq!(installed.startup, Some(zshrc.clone()));
        assert!(fs::symlink_metadata(&zshrc)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&zshrc).unwrap(), target);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(has_line(&fs::read_to_string(&target).unwrap()));

        let removed = remove_in(home.path(), None).unwrap();
        assert_eq!(removed.startup, vec![zshrc.clone()]);
        assert!(fs::symlink_metadata(&zshrc)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&zshrc).unwrap(), target);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "export FOO=1\n");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_startup_file_installs_and_removes_cleanly() {
        let home = tempfile::tempdir().unwrap();
        let exe = home
            .path()
            .join("Horizon.app/Contents/MacOS/horizon-launcher");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "").unwrap();

        let original = b"# caf\xe9\nexport FOO=1\n";
        let zshrc = home.path().join(".zshrc");
        fs::write(&zshrc, original).unwrap();

        let path = std::env::join_paths(["/usr/bin"]).unwrap();
        let installed = install_in(&exe, home.path(), "/bin/zsh", Some(&path), None).unwrap();
        assert_eq!(installed.startup, Some(zshrc.clone()));
        let after_install = fs::read(&zshrc).unwrap();
        assert!(after_install.starts_with(original));
        assert!(has_line_bytes(&after_install));

        let removed = remove_in(home.path(), None).unwrap();
        assert_eq!(removed.startup, vec![zshrc.clone()]);
        assert_eq!(fs::read(&zshrc).unwrap(), original);
    }
}
