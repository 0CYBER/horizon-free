//! The programs the launcher runs in the background: on Windows they open no console window
//! (the launcher has none to share), and keep the streams their caller gives them.
pub mod leases;
#[cfg(test)]
mod output_tests;
#[cfg(unix)]
pub mod supervisor;

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::process::Command;

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    hide_console(&mut command);
    command
}

/// Windows' flag for a console program started without a console window. `creation_flags` sets
/// the whole value, so a caller adding its own flags includes this one
/// ([`crate::rust_toolchain::low_priority`]).
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// [`command`] for a `Command` made elsewhere.
pub fn hide_console(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// A child's output, line by line until it ends, each without its `\n` or `\r\n` like
/// [`BufRead::lines`]. Bytes that aren't UTF-8 (a Windows code page, a native library) become
/// `U+FFFD` instead of ending the reading: that would close the pipe while the child still writes,
/// and a Rust child then panics with "Broken pipe" on its next `println!`.
pub fn output_lines(from: impl Read) -> impl Iterator<Item = String> {
    let mut from = BufReader::new(from);
    let mut bytes = Vec::new();
    std::iter::from_fn(move || {
        bytes.clear();
        loop {
            match from.read_until(b'\n', &mut bytes) {
                Ok(0) => return None,
                Ok(_) => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    })
}

/// All of a child's output as text, with `U+FFFD` for bytes that aren't UTF-8 rather than nothing.
pub fn output_text(mut from: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = from.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod output_text_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn a_line_that_is_not_utf8_does_not_end_the_reading() {
        let input = b"a\n\xff\xfe\nb\r\nc";
        let mut from = Cursor::new(input.to_vec());
        let lines: Vec<String> = output_lines(&mut from).collect();
        assert_eq!(lines, ["a", "\u{FFFD}\u{FFFD}", "b", "c"]);
        assert_eq!(from.position(), input.len() as u64, "read to the end");
    }

    #[test]
    fn text_that_is_not_utf8_keeps_the_rest() {
        assert_eq!(output_text(Cursor::new(b"x\xffy".to_vec())), "x\u{FFFD}y");
    }
}
