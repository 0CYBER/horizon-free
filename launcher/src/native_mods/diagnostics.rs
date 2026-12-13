//! Compiler guidance for declared internals and lossy stderr line reading.
use std::io::BufRead;

/// Reads complete `\n`-delimited byte lines from `reader`, stripping a trailing `\n` (and
/// preceding `\r`) and substituting U+FFFD for invalid UTF-8 sequences so malformed compiler
/// output never aborts reading subsequent diagnostics.
pub(super) fn for_each_lossy_line(
    mut reader: impl BufRead,
    mut on_line: impl FnMut(String),
) -> std::io::Result<()> {
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = loop {
            match reader.read_until(b'\n', &mut raw) {
                Ok(n) => break n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        };
        if read == 0 {
            return Ok(());
        }
        if raw.last() == Some(&b'\n') {
            raw.pop();
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
        }
        on_line(String::from_utf8_lossy(&raw).into_owned());
    }
}

pub(super) fn with_internals_hint(error: String) -> String {
    if error.contains("internals")
        && ["E0432", "E0433", "E0603"]
            .iter()
            .any(|code| error.contains(code))
    {
        format!(
            "{error}\n{}",
            crate::i18n::tr(
                "Game internals must be declared: run cargo horizon-mod internals sync in the mod's folder, then build again."
            )
        )
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    #[test]
    fn lossy_line_reader_replaces_bad_bytes_and_retries_interrupted() {
        struct FlakyReader<'a> {
            chunks: &'a [std::io::Result<&'a [u8]>],
            index: usize,
        }
        impl Read for FlakyReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some(chunk) = self.chunks.get(self.index) else {
                    return Ok(0);
                };
                self.index += 1;
                match chunk {
                    Ok(bytes) => {
                        let n = bytes.len().min(buf.len());
                        buf[..n].copy_from_slice(&bytes[..n]);
                        Ok(n)
                    }
                    Err(err) => Err(std::io::Error::new(err.kind(), err.to_string())),
                }
            }
        }

        let chunks = [
            Ok(b"bad \xff" as &[u8]),
            Err(std::io::Error::from(std::io::ErrorKind::Interrupted)),
            Ok(b"\xfe bytes\r\n   Compiling foo v0.1.0\nerror[E0425]: missing\nwarning: unterminated"),
        ];
        let mut seen = Vec::new();
        for_each_lossy_line(
            BufReader::new(FlakyReader {
                chunks: &chunks,
                index: 0,
            }),
            |line| seen.push(line),
        )
        .unwrap();
        assert_eq!(
            seen,
            vec![
                "bad \u{FFFD}\u{FFFD} bytes",
                "   Compiling foo v0.1.0",
                "error[E0425]: missing",
                "warning: unterminated",
            ]
        );

        let failing = [
            Ok(b"first line\n" as &[u8]),
            Err(std::io::Error::other("pipe broke")),
        ];
        let mut seen = Vec::new();
        let err = for_each_lossy_line(
            BufReader::new(FlakyReader {
                chunks: &failing,
                index: 0,
            }),
            |line| seen.push(line),
        )
        .unwrap_err();
        assert_eq!(seen, vec!["first line"]);
        assert_eq!(err.kind(), std::io::ErrorKind::Other);
    }

    #[cfg(unix)]
    #[test]
    fn native_build_keeps_diagnostics_after_non_utf8_stderr() {
        let _guard = super::super::tests::scratch_state();
        super::super::clear_log().unwrap();
        let mut cmd = std::process::Command::new("sh");
        cmd.args([
            "-c",
            "printf 'garbled \\377\\376 line\\r\\n   Compiling foo v0.1.0\\nerror[E0425]: cannot find value `x`\\nwarning: unterminated tail' >&2; exit 101",
        ]);
        let mut streamed = Vec::new();
        let err = super::super::run(cmd, "Compiling the game", |line| {
            streamed.push(line.to_owned())
        })
        .unwrap_err();
        assert_eq!(
            streamed,
            vec![
                "garbled \u{FFFD}\u{FFFD} line",
                "   Compiling foo v0.1.0",
                "error[E0425]: cannot find value `x`",
                "warning: unterminated tail",
            ]
        );
        assert!(err.contains("101"), "{err}");
        assert!(err.contains("error[E0425]: cannot find value `x`"), "{err}");
        assert!(err.contains("warning: unterminated tail"), "{err}");
        let log = std::fs::read_to_string(super::super::log_path()).unwrap();
        assert!(log.contains("garbled \u{FFFD}\u{FFFD} line"), "{log}");
        assert!(log.contains("   Compiling foo v0.1.0"), "{log}");
        assert!(log.contains("error[E0425]: cannot find value `x`"), "{log}");
        assert!(log.contains("warning: unterminated tail"), "{log}");
    }
}
