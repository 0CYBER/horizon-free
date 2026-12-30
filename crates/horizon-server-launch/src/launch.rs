//! `[launch]` (docs/hosting.md): the owner's own commands around the game. A shell command before
//! every start, one after every end, a program the game runs through, and environment variables.
//! The supervisor runs them, so they also run for a crash restart and a start at login.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    process::{Command, Stdio},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Launch {
    /// A shell command run in the server folder before the game; the game starts only if it succeeds.
    pub before: String,
    /// A command line the game runs through, such as `nice -n 5` (quotes group a word).
    pub wrapper: String,
    /// A shell command run in the server folder each time the game has ended.
    pub after: String,
    /// `NAME=value` pairs for the game and both commands (quotes group a value).
    pub env: String,
}

impl Launch {
    pub(crate) fn check(&self) -> Result<(), String> {
        for (field, value) in [
            ("before", &self.before),
            ("wrapper", &self.wrapper),
            ("after", &self.after),
            ("env", &self.env),
        ] {
            if value.contains('\0') {
                return Err(format!("launch.{field} holds a NUL character"));
            }
        }
        self.variables().map(|_| ())
    }

    pub fn variables(&self) -> Result<BTreeMap<String, String>, String> {
        parse_env(&self.env).map_err(|e| format!("launch.env: {e}"))
    }

    /// `game` as `wrapper` runs it, or `game` itself without one.
    pub fn wrap(&self, game: Command) -> Command {
        let words = split_args(&self.wrapper);
        let Some((program, args)) = words.split_first() else {
            return game;
        };
        // `./wrap.sh` is in the game's folder, which is absolute; a bare name is looked up on the PATH.
        let mut command = match game.get_current_dir() {
            Some(folder) if program.contains(['/', '\\']) => Command::new(folder.join(program)),
            _ => Command::new(program),
        };
        command
            .args(args)
            .arg(game.get_program())
            .args(game.get_args());
        if let Some(folder) = game.get_current_dir() {
            command.current_dir(folder);
        }
        for (name, value) in game.get_envs() {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        supervised(&mut command);
        command
    }
}

/// How the supervisor starts the game: its console and log piped, away from the terminal's Ctrl-C,
/// which reaches the supervisor alone; that then stops the game cleanly.
pub(crate) fn supervised(command: &mut Command) {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        command,
        windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP
            | windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
    );
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `KEY=value KEY2="two words"` (one line, or one per line) as variables. An error names the entry by
/// its place: its text can be part of a password, and the control API passes errors on.
pub fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for (at, word) in (1..).zip(split_args(text)) {
        let (key, value) = word
            .split_once('=')
            .ok_or_else(|| format!("entry {at}: write it as NAME=value"))?;
        if !valid_key(key) {
            return Err(format!(
                "entry {at}: a variable's name is letters, digits and _, not starting with a digit"
            ));
        }
        env.insert(key.to_string(), value.to_string());
    }
    Ok(env)
}

/// Splits the player's extra game arguments (Settings' one line) into words, the way a shell
/// would: spaces separate them, single or double quotes group a word with spaces in it, and a
/// backslash escapes the next character (outside quotes, or inside double quotes).
pub fn split_args(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' && chars.peek() == Some(&'"') {
                    // Inside double quotes only `\"` escapes a quote so Windows and UNC paths stay intact.
                    chars.next();
                    word.push('"');
                } else {
                    word.push(c);
                }
            }
            None => match c {
                '\'' | '"' if !started || matches!(word.chars().last(), Some('=' | ':')) => {
                    quote = Some(c);
                    started = true;
                }
                c if c.is_whitespace() => {
                    if started {
                        words.push(std::mem::take(&mut word));
                        started = false;
                    }
                }
                _ => {
                    word.push(c);
                    started = true;
                }
            },
        }
    }
    if started {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_wrapper_runs_the_game_with_its_own_words_folder_and_variables() {
        let dir = Path::new("srv");
        let mut game = Command::new("horizon-engine");
        game.args(["--resources", "two words"])
            .current_dir(dir)
            .env("KEPT", "1")
            .env_remove("DROPPED");
        let launch = Launch {
            wrapper: "nice -n 5".into(),
            ..Launch::default()
        };
        let command = launch.wrap(game);
        assert_eq!(command.get_program(), "nice");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["-n", "5", "horizon-engine", "--resources", "two words"]
        );
        assert_eq!(command.get_current_dir(), Some(dir));
        let env: BTreeMap<_, _> = command.get_envs().collect();
        assert_eq!(env[std::ffi::OsStr::new("KEPT")], Some("1".as_ref()));
        assert_eq!(env[std::ffi::OsStr::new("DROPPED")], None);
    }

    #[test]
    fn a_wrapper_with_a_path_is_in_the_games_folder() {
        let dir = std::env::temp_dir();
        let mut game = Command::new("horizon-engine");
        game.current_dir(&dir);
        let launch = Launch {
            wrapper: "./wrap.sh".into(),
            ..Launch::default()
        };
        assert_eq!(launch.wrap(game).get_program(), dir.join("./wrap.sh"));
    }

    #[test]
    fn an_error_does_not_repeat_the_entry() {
        for text in ["A=1 hunter2", "A=1 hunter-2=x"] {
            let error = parse_env(text).unwrap_err();
            assert!(
                error.starts_with("entry 2:") && !error.contains("hunter"),
                "{error}"
            );
        }
    }
}
