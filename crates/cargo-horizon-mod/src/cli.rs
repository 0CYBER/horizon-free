//! Strict argument parser for `cargo horizon-mod` subcommands.
//!
//! Each subcommand declares the flags, flag arities, positional count, and whether `--`
//! passthrough arguments are accepted. Anything else — stray positional words, unknown flags,
//! dangling flag values, misplaced `--` separators, or repeated single-value flags — is rejected
//! before the subcommand does any SDK fetch, filesystem, or build work, naming the offending
//! argument.

/// How a flag is parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlagKind {
    /// Presence flag (`--wasm`, `--json`, `--uses`, `--all`).
    Bool,
    /// Single-value flag (`--name <value>`).
    Value,
    /// Repeatable value flag (`--with <path>`, `--build <name>`, `--take <prefix>`).
    MultiValue,
}

/// One flag accepted by a subcommand.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Flag {
    pub name: &'static str,
    pub kind: FlagKind,
}

impl Flag {
    pub(crate) const fn bool(name: &'static str) -> Self {
        Self {
            name,
            kind: FlagKind::Bool,
        }
    }

    pub(crate) const fn value(name: &'static str) -> Self {
        Self {
            name,
            kind: FlagKind::Value,
        }
    }

    pub(crate) const fn multi(name: &'static str) -> Self {
        Self {
            name,
            kind: FlagKind::MultiValue,
        }
    }
}

/// Allowed positional count for a subcommand.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Positionals {
    pub min: usize,
    pub max: Option<usize>,
}

impl Positionals {
    pub(crate) const NONE: Self = Self {
        min: 0,
        max: Some(0),
    };

    pub(crate) const fn exact(n: usize) -> Self {
        Self {
            min: n,
            max: Some(n),
        }
    }

    pub(crate) const fn at_most(max: usize) -> Self {
        Self {
            min: 0,
            max: Some(max),
        }
    }

    pub(crate) const fn at_least(min: usize) -> Self {
        Self { min, max: None }
    }
}

/// Argument grammar for a subcommand.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spec {
    /// Subcommand name shown in errors (e.g. `"build"`, `"check"`, `"registry build"`).
    pub command: &'static str,
    /// Usage line returned when required positionals are missing.
    pub usage: &'static str,
    pub flags: &'static [Flag],
    pub positionals: Positionals,
    /// Whether `-- <passthrough...>` is accepted.
    pub passthrough: bool,
}

/// Validated arguments produced by [`Spec::parse`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Parsed<'a> {
    flags: Vec<(&'static str, Vec<&'a str>)>,
    bools: Vec<&'static str>,
    positionals: Vec<&'a str>,
    passthrough: &'a [String],
}

impl<'a> Parsed<'a> {
    pub(crate) fn has(&self, name: &str) -> bool {
        self.bools.contains(&name)
    }

    pub(crate) fn value(&self, name: &str) -> Option<&'a str> {
        self.flags
            .iter()
            .find(|(flag, _)| *flag == name)
            .and_then(|(_, values)| values.first().copied())
    }

    pub(crate) fn values(&self, name: &str) -> &[&'a str] {
        self.flags
            .iter()
            .find(|(flag, _)| *flag == name)
            .map_or(&[], |(_, values)| values.as_slice())
    }

    pub(crate) fn positionals(&self) -> &[&'a str] {
        &self.positionals
    }

    pub(crate) fn passthrough(&self) -> &'a [String] {
        self.passthrough
    }
}

impl Spec {
    pub(crate) fn parse<'a>(&self, args: &'a [String]) -> Result<Parsed<'a>, String> {
        let mut parsed = Parsed {
            flags: Vec::new(),
            bools: Vec::new(),
            positionals: Vec::new(),
            passthrough: &[],
        };
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            if arg == "--" {
                if self.passthrough {
                    parsed.passthrough = &args[i + 1..];
                    break;
                }
                return Err(format!(
                    "unexpected `--` for `cargo horizon-mod {}`",
                    self.command
                ));
            }
            if arg.starts_with("--") {
                let Some(flag) = self.flags.iter().find(|f| f.name == arg) else {
                    return Err(format!(
                        "unknown option `{arg}` for `cargo horizon-mod {}`",
                        self.command
                    ));
                };
                match flag.kind {
                    FlagKind::Bool => {
                        if parsed.bools.contains(&flag.name) {
                            return Err(format!(
                                "duplicate option `{arg}` for `cargo horizon-mod {}`",
                                self.command
                            ));
                        }
                        parsed.bools.push(flag.name);
                        i += 1;
                    }
                    FlagKind::Value | FlagKind::MultiValue => {
                        let value = match args.get(i + 1).map(String::as_str) {
                            Some(v) if !v.starts_with("--") => v,
                            _ => return Err(format!("{} needs a value", flag.name)),
                        };
                        if let Some((_, values)) =
                            parsed.flags.iter_mut().find(|(name, _)| *name == flag.name)
                        {
                            if flag.kind == FlagKind::Value {
                                return Err(format!(
                                    "duplicate option `{}` for `cargo horizon-mod {}`",
                                    flag.name, self.command
                                ));
                            }
                            values.push(value);
                        } else {
                            parsed.flags.push((flag.name, vec![value]));
                        }
                        i += 2;
                    }
                }
            } else {
                if self
                    .positionals
                    .max
                    .is_some_and(|max| parsed.positionals.len() >= max)
                {
                    return Err(format!(
                        "unexpected argument `{arg}` for `cargo horizon-mod {}`",
                        self.command
                    ));
                }
                parsed.positionals.push(arg);
                i += 1;
            }
        }
        if parsed.positionals.len() < self.positionals.min {
            return Err(self.usage.to_owned());
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    const SAMPLE: Spec = Spec {
        command: "sample",
        usage: "cargo horizon-mod sample <file> [--flag] [--one <v>] [--many <v>]...",
        flags: &[
            Flag::bool("--flag"),
            Flag::value("--one"),
            Flag::multi("--many"),
        ],
        positionals: Positionals::exact(1),
        passthrough: false,
    };

    #[test]
    fn accepts_declared_flags_values_and_positionals() {
        let input = args(&[
            "-target.hmod",
            "--flag",
            "--one",
            "alpha",
            "--many",
            "a",
            "--many",
            "b",
        ]);
        let parsed = SAMPLE.parse(&input).unwrap();
        assert_eq!(parsed.positionals(), ["-target.hmod"]);
        assert!(parsed.has("--flag"));
        assert_eq!(parsed.value("--one"), Some("alpha"));
        assert_eq!(parsed.values("--many"), ["a", "b"]);
        assert!(parsed.passthrough().is_empty());
    }

    #[test]
    fn rejects_stray_word_unknown_flag_dangling_value_duplicate_and_separator() {
        for (input, offending) in [
            (args(&["a", "stray"]), "stray"),
            (args(&["a", "--bogus"]), "--bogus"),
            (args(&["a", "--flag", "--flag"]), "--flag"),
            (args(&["a", "-x"]), "-x"),
            (args(&["a", "--one"]), "--one"),
            (args(&["a", "--one", "--flag"]), "--one"),
            (args(&["a", "--one", "x", "--one", "y"]), "--one"),
            (args(&["a", "--", "rest"]), "--"),
        ] {
            let err = SAMPLE.parse(&input).unwrap_err();
            assert!(
                err.contains(offending),
                "{input:?}: expected `{offending}` in `{err}`"
            );
        }
    }
}
