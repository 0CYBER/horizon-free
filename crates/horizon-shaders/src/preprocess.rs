//! The GLSL preprocessor a program's stage file goes through before translation (spec 1.4,
//! 1.5, 1.6): comments removed, `#include` expanded, conditionals evaluated, macros expanded.
//! Every output line remembers the pack file and line it came from, so errors found later point
//! at the pack's own code.
//!
//! `#include` is expanded where it stands in live code only: an include inside a false `#if`
//! is not read, so it can't fail (OQ-14). Ten levels deep at most, which also stops a file that
//! includes itself. `#version` and `#extension` are taken out of the code and kept apart: the
//! translation writes its own header.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use crate::Macros;
use crate::Pack;
use crate::condition::{Conditionals, split_directive};
use crate::macros::{Budget, MAX_LINE_TOKENS, MAX_NESTING};
use crate::pack::normalize;

const MAX_DEPTH: usize = 10;
/// How many lines one macro call may span.
const MAX_CALL_LINES: usize = 64;
/// Most output lines of one stage. A file that includes the next level eight times per level
/// emits 8^depth lines; real stages, includes and all, are in the low tens of thousands.
const MAX_LINES: usize = 1 << 18;
/// Most tokens all macro replacements of one stage may add, as many as ~16 times a large real
/// stage needs; one line gets [`MAX_LINE_TOKENS`] of it.
const MAX_TOKENS: usize = 1 << 24;

/// Where a line came from: an index into [`Preprocessed::files`] and a line number from 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Origin {
    pub file: u16,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub origin: Origin,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct Preprocessed {
    /// The code, one line per entry of `lines`.
    pub code: String,
    pub lines: Vec<Origin>,
    /// The pack paths of the files read, the stage file first.
    pub files: Vec<String>,
    /// The stage's `#version`, the first one read (an included file's too): the number and the
    /// profile word, if any.
    pub version: Option<(u32, Option<String>)>,
    /// `#extension` lines of live code, as written after `#extension`.
    pub extensions: Vec<String>,
    /// The text of every block comment in live code (`DRAWBUFFERS:`, buffer formats).
    pub comments: Vec<(Origin, String)>,
    pub diagnostics: Vec<Diagnostic>,
    /// Conditions that could not be evaluated and read as false: noted, the program still runs.
    pub warnings: Vec<Diagnostic>,
}

impl Preprocessed {
    /// Why the code/origin lines disagree, if they do: `code` lines and `lines` origins are
    /// parallel, one per line, and a stage whose counts drift would map its errors onto the
    /// wrong authored lines. An empty stage (no code and no origins, as for a file that could
    /// not be read) has no lines to disagree about.
    pub(crate) fn line_error(&self) -> Option<String> {
        let code_lines = if self.code.is_empty() && self.lines.is_empty() {
            0
        } else {
            self.code.split('\n').count()
        };
        (self.lines.len() != code_lines).then(|| {
            format!(
                "its code has {code_lines} lines but {} line origins",
                self.lines.len()
            )
        })
    }

    /// `file:line` of an output line (from 0), for messages.
    pub fn locate(&self, line: usize) -> String {
        let o = self.lines.get(line).copied().unwrap_or_default();
        let file = self.files.get(o.file as usize).map_or("?", String::as_str);
        format!("{file}:{}", o.line)
    }
}

/// Runs the preprocessor on the stage file `path` of `pack` with `macros` defined.
pub fn preprocess(pack: &Pack, path: &str, macros: &Macros) -> Preprocessed {
    let mut run = Run {
        pack,
        macros: macros.clone(),
        conditionals: Conditionals::default(),
        out: Preprocessed::default(),
        code: Vec::new(),
        texts: HashMap::new(),
        tokens_left: MAX_TOKENS,
        stopped: false,
    };
    run.file(path, 0, Origin::default());
    // Iris 1.11.7 draws a program whose `#if` stays open to its end: a warning, as there.
    if run.conditionals.open() {
        run.out.warnings.push(Diagnostic {
            origin: Origin::default(),
            message: "`#if` without `#endif`: read to the end of the file".into(),
        });
    }
    run.out.code = float_suffixes(&run.code.join("\n"));
    // `emit` pushes a code line and its origin together, so the counts agree by construction;
    // say so loudly if a future edit breaks that, rather than mapping errors to wrong lines.
    if let Some(message) = run.out.line_error() {
        run.out.diagnostics.push(Diagnostic {
            origin: Origin::default(),
            message: format!("internal error: the preprocessed stage {message}"),
        });
    }
    run.out
}

/// Only the lexical work is shared. Each inclusion starts its own comment cursor and
/// processes directives and macro calls in the including file's current environment.
struct Source {
    file: u16,
    text: String,
    comments: Vec<(usize, String)>,
}

struct Run<'p> {
    pack: &'p Pack,
    macros: Macros,
    conditionals: Conditionals,
    out: Preprocessed,
    code: Vec<String>,
    /// Keep misses too; each inclusion still diagnoses its own source location.
    texts: HashMap<String, Option<Rc<Source>>>,
    /// What is left of [`MAX_TOKENS`].
    tokens_left: usize,
    /// A limit was passed and diagnosed: nothing more is read, so one is reported once.
    stopped: bool,
}

impl Run<'_> {
    fn file(&mut self, path: &str, depth: usize, from: Origin) {
        if self.stopped {
            return;
        }
        let cached = if let Some(source) = self.texts.get(path) {
            source
        } else {
            let source = if let Some(raw) = self.pack.read_text(path) {
                let Some(file) = file_slot(self.out.files.len()) else {
                    self.stopped = true;
                    return self.diagnose(
                        from,
                        &format!("more than {} files read", usize::from(u16::MAX) + 1),
                    );
                };
                self.out.files.push(path.to_owned());
                let (text, comments) = strip_comments(&raw);
                Some(Rc::new(Source {
                    file,
                    text,
                    comments,
                }))
            } else {
                None
            };
            self.texts.entry(path.to_owned()).or_insert(source)
        };
        let Some(source) = cached.clone() else {
            return self.diagnose(from, &format!("can't find `{path}`"));
        };
        let file = source.file;
        let mut lines = source
            .text
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .peekable();
        let mut comments = source.comments.iter().peekable();
        let mut n = 0;
        while !self.stopped
            && let Some(start) = lines.next()
        {
            let first = n;
            let mut line = Cow::Borrowed(start);
            n += 1;
            while line.ends_with('\\')
                && let Some(next) = lines.next()
            {
                line.to_mut().pop();
                line.to_mut().push_str(next);
                n += 1;
            }
            // A macro call's arguments may span lines: they join the line the call starts on.
            if !line.trim_start().starts_with('#') && self.conditionals.active() {
                let probe_origin = Origin {
                    file,
                    line: first as u32 + 1,
                };
                while n - first < MAX_CALL_LINES
                    && lines
                        .peek()
                        .is_some_and(|l| !l.trim_start().starts_with('#'))
                {
                    // The probe expands the line so far: it spends the stage budget too.
                    let allowed = self.tokens_left.min(MAX_LINE_TOKENS);
                    let budget = Budget::new(allowed);
                    let unfinished = self.macros.unfinished_call(&line, lines.clone(), &budget);
                    if self.charge(&budget, allowed, probe_origin) {
                        return;
                    }
                    if !unfinished {
                        break;
                    }
                    line.to_mut().push(' ');
                    line.to_mut().push_str(lines.next().unwrap());
                    n += 1;
                }
            }
            let origin = Origin {
                file,
                line: first as u32 + 1,
            };
            self.line(&line, origin, path, depth);
            for k in first + 1..n {
                self.emit(
                    String::new(),
                    Origin {
                        file,
                        line: k as u32 + 1,
                    },
                );
            }
            while let Some((_, comment)) = comments.next_if(|(at, _)| *at < n) {
                if self.conditionals.active() {
                    self.out.comments.push((origin, comment.clone()));
                }
            }
        }
    }

    fn line(&mut self, line: &str, origin: Origin, path: &str, depth: usize) {
        let Some(after) = line.trim_start().strip_prefix('#') else {
            let code = if self.conditionals.active() {
                self.macros.define("__LINE__", origin.line.to_string());
                let allowed = self.tokens_left.min(MAX_LINE_TOKENS);
                let budget = Budget::new(allowed);
                let code = self.macros.expand_within(line, &budget);
                if self.charge(&budget, allowed, origin) {
                    return;
                }
                code
            } else {
                String::new()
            };
            return self.emit(code, origin);
        };
        self.emit(String::new(), origin);
        if self.stopped {
            return;
        }
        let Some((word, rest)) = split_directive(after) else {
            return self.diagnose(origin, &format!("unknown directive `#{}`", after.trim()));
        };
        // A condition's expansion spends the stage's budget, as a source line's does.
        let allowed = self.tokens_left.min(MAX_LINE_TOKENS);
        let budget = Budget::new(allowed);
        let applied = self.conditionals.apply(word, rest, &self.macros, &budget);
        if self.charge(&budget, allowed, origin) {
            return;
        }
        match applied {
            // As Iris loads such a pack: the branch is skipped, the program kept.
            Err(e) if e.ends_with("read as false") => {
                return self.out.warnings.push(Diagnostic { origin, message: e });
            }
            // Iris 1.11.7 logs a stray `#endif` and draws the program: it is ignored.
            Err(e) if word == "endif" => {
                let message = format!("{e}: ignored");
                return self.out.warnings.push(Diagnostic { origin, message });
            }
            Err(e) => return self.diagnose(origin, &e),
            Ok(true) => return,
            Ok(false) if !self.conditionals.active() => return,
            Ok(false) => {}
        }
        match word {
            "define" => self.define(rest, origin),
            "undef" => self.macros.undef(rest),
            "include" => {
                let target = rest.trim_matches(|c| c == '"' || c == '<' || c == '>');
                match resolve(path, target) {
                    _ if depth + 1 >= MAX_DEPTH => self.diagnose(
                        origin,
                        &format!("`{target}`: includes nest more than {MAX_DEPTH} deep"),
                    ),
                    Some(file) => {
                        // The include line's own (empty) output line stays; the file follows.
                        self.file(&file, depth + 1, origin);
                    }
                    None => self.diagnose(origin, &format!("`{target}` is outside the pack")),
                }
            }
            // The first `#version`, also from an included file (a pack's common header).
            "version" if self.out.version.is_none() => {
                let mut words = rest.split_whitespace();
                let number = words.next().and_then(|v| v.parse().ok()).unwrap_or(110);
                self.out.version = Some((number, words.next().map(str::to_owned)));
                self.macros.define("__VERSION__", number.to_string());
            }
            "extension" => self.out.extensions.push(rest.to_owned()),
            "error" => self.diagnose(origin, &format!("#error {rest}")),
            "version" | "pragma" | "line" | "" => {}
            _ => self.diagnose(origin, &format!("unknown directive `#{word}`")),
        }
    }

    /// Takes what `budget` spent out of the stage's tokens; `true` (and stopped, diagnosed once)
    /// when it ran over.
    fn charge(&mut self, budget: &Budget, allowed: usize, origin: Origin) -> bool {
        self.tokens_left -= allowed - budget.left();
        if !budget.over() {
            return false;
        }
        self.stopped = true;
        let message = if allowed < MAX_LINE_TOKENS {
            format!("macro expansions add more than {MAX_TOKENS} tokens")
        } else {
            format!(
                "one line's macro expansion adds more than {MAX_LINE_TOKENS} tokens or nests more than {MAX_NESTING} calls"
            )
        };
        self.diagnose(origin, &message);
        true
    }

    fn define(&mut self, rest: &str, origin: Origin) {
        if let Err(e) = self.macros.define_line(rest) {
            self.diagnose(origin, &e);
        }
    }

    fn emit(&mut self, code: String, origin: Origin) {
        if self.code.len() >= MAX_LINES {
            if !self.stopped {
                self.stopped = true;
                self.diagnose(origin, &format!("the output passes {MAX_LINES} lines"));
            }
            return;
        }
        self.code.push(code);
        self.out.lines.push(origin);
    }

    fn diagnose(&mut self, origin: Origin, message: &str) {
        self.out.diagnostics.push(Diagnostic {
            origin,
            message: message.to_owned(),
        });
    }
}

/// The `Origin::file` of the file at `index` of `Preprocessed::files`; `None` past 65,535.
fn file_slot(index: usize) -> Option<u16> {
    u16::try_from(index).ok()
}

/// An `#include` path: from the `shaders` folder with a leading `/`, else from the including
/// file's folder (spec 1.4). `None` when it climbs out of the pack.
fn resolve(from_file: &str, target: &str) -> Option<String> {
    match target.strip_prefix('/') {
        Some(absolute) => normalize(absolute),
        None => {
            let dir = from_file.rsplit_once('/').map_or("", |(dir, _)| dir);
            normalize(&format!("{dir}/{target}"))
        }
    }
}

/// `text` with comments replaced by spaces (new lines kept, so line numbers hold), and the body of
/// each block comment with the index of the line it starts on.
fn strip_comments(text: &str) -> (String, Vec<(usize, String)>) {
    let mut out = String::with_capacity(text.len());
    let mut comments = Vec::new();
    let (mut rest, mut line) = (text, 0);
    while let Some(at) = rest.find('/') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        line += before.matches('\n').count();
        if let Some(body) = from.strip_prefix("//") {
            // A line comment ending in a backslash includes the next line (GLSL 4.60, 3.4; Iris
            // does so too): such a comment runs on. Its line breaks stay.
            let mut end = body.len();
            for (at, _) in body.match_indices('\n') {
                if !body[..at].trim_end_matches('\r').ends_with('\\') {
                    end = at;
                    break;
                }
            }
            let joined = body[..end].matches('\n').count();
            line += joined;
            out.extend(std::iter::repeat_n('\n', joined));
            rest = &body[end..];
        } else if let Some(body) = from.strip_prefix("/*") {
            let end = body.find("*/").unwrap_or(body.len());
            let comment = &body[..end];
            comments.push((line, comment.to_owned()));
            let newlines = comment.matches('\n').count();
            line += newlines;
            out.push(' ');
            out.extend(std::iter::repeat_n('\n', newlines));
            rest = body.get(end + 2..).unwrap_or("");
        } else {
            out.push('/');
            rest = &from[1..];
        }
    }
    out.push_str(rest);
    (out, comments)
}

/// `code` with `.0` inserted before a float suffix on an integer literal (`1f`, `0F`). GL drivers
/// accept those as float literals, but naga's preprocessor lexer splits them into an integer and
/// `f`; inserting the point keeps the value and makes naga read the suffix. Tokens with a point or
/// exponent (`1.f`, `1.0f`, `1e2f`), hex digits (`0x1f`) and identifiers are already whole tokens
/// and are left as they are, so the line count and line origins are unchanged.
fn float_suffixes(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    for token in crate::macros::lex(code) {
        if token.len() > 1
            && token.as_bytes()[0].is_ascii_digit()
            && token.ends_with(['f', 'F'])
            && token[..token.len() - 1].bytes().all(|c| c.is_ascii_digit())
        {
            out.push_str(&token[..token.len() - 1]);
            out.push_str(".0");
            out.push_str(&token[token.len() - 1..]);
        } else {
            out.push_str(token);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::zip;

    fn run(files: &[(&str, &str)]) -> Preprocessed {
        let files: Vec<(String, &str)> = files
            .iter()
            .map(|(p, t)| (format!("shaders/{p}"), *t))
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        preprocess(&pack, "program/final.fsh", &Macros::standard())
    }

    fn code_lines(p: &Preprocessed) -> Vec<(&str, String)> {
        p.code
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
            .map(|(i, l)| (l.trim(), p.locate(i)))
            .collect()
    }

    #[test]
    fn includes_resolve_and_lines_map_back() {
        let p = run(&[
            (
                "program/final.fsh",
                "#version 330 compatibility\n#include \"/lib/a.glsl\"\nvoid main() {}\n",
            ),
            (
                "lib/a.glsl",
                "#ifndef A\n#define A\n#include \"b.glsl\"\nfloat a;\n#endif\n",
            ),
            ("lib/b.glsl", "// b\nfloat b;\n#include \"a.glsl\"\n"),
        ]);
        assert_eq!(p.version, Some((330, Some("compatibility".into()))));
        assert_eq!(
            code_lines(&p),
            [
                ("float b;", "lib/b.glsl:2".into()),
                ("float a;", "lib/a.glsl:4".into()),
                ("void main() {}", "program/final.fsh:3".into()),
            ]
        );
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    }

    #[test]
    fn repeated_header_uses_each_inclusions_macros_and_live_comments() {
        let p = run(&[
            (
                "program/final.fsh",
                "#define MODE 1\n#include \"/mode\"\n#undef MODE\n#define MODE 2\n#include \"/mode\"",
            ),
            (
                "mode",
                "#if MODE == 1\n/*first*/\n#else\n/*second*/\n#error second\n#endif\nint x = MODE;",
            ),
        ]);
        assert_eq!(
            code_lines(&p),
            [
                ("int x = 1;", "mode:7".into()),
                ("int x = 2;", "mode:7".into())
            ]
        );
        let at = |line| Origin { file: 1, line };
        assert_eq!(
            p.comments,
            [(at(2), "first".into()), (at(4), "second".into())]
        );
        assert_eq!(
            p.diagnostics,
            [Diagnostic {
                origin: at(5),
                message: "#error second".into()
            }]
        );
        assert!(p.warnings.is_empty());
    }

    /// 8 includes per level for 8 levels would be 8^8 = 16.8 million lines; it stops at the limit.
    #[test]
    fn an_include_fan_out_stops_at_the_line_limit() {
        let levels = 8;
        let mut files = vec![];
        for k in 0..levels {
            let body = format!("#include \"l{}.glsl\"\n", k + 1).repeat(8);
            files.push((format!("program/l{k}.glsl"), body));
        }
        files.push((format!("program/l{levels}.glsl"), "float x;\n".to_owned()));
        files.push(("program/final.fsh".into(), "#include \"l0.glsl\"\n".into()));
        let list: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let p = run(&list);
        assert_eq!(p.lines.len(), MAX_LINES);
        assert_eq!(p.code.split('\n').count(), MAX_LINES);
        assert_eq!(
            p.diagnostics.len(),
            1,
            "{} diagnostics, first {:?}",
            p.diagnostics.len(),
            p.diagnostics.first()
        );
        assert!(p.diagnostics[0].message.contains("lines"));
    }

    #[test]
    fn macro_expansion_that_doubles_per_level_stops_at_the_token_limit() {
        let levels = 30;
        let mut src = String::from("#define A0 x\n");
        for k in 1..=levels {
            src += &format!("#define A{k} A{} A{}\n", k - 1, k - 1);
        }
        // Two uses: the second must not get a fresh line budget out of nothing.
        src += &format!("A{levels}\nfloat after;\nA{levels}\n");
        let p = run(&[("program/final.fsh", &src)]);
        assert_eq!(p.diagnostics.len(), 1, "{:?}", p.diagnostics);
        assert!(p.diagnostics[0].message.contains("macro expansion"));
        assert!(p.code.len() < 1 << 20, "{} bytes", p.code.len());
    }

    #[test]
    fn expansion_within_the_limits_is_untouched() {
        let levels = 10;
        let mut src = String::from("#define A0 x\n");
        for k in 1..=levels {
            src += &format!("#define A{k} A{} A{}\n", k - 1, k - 1);
        }
        src += &format!("A{levels}\n");
        let p = run(&[("program/final.fsh", &src)]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(p.code.matches('x').count(), 1 << levels);
    }

    /// The index of a 65,537th file doesn't fit an `Origin`; it must not wrap onto file 0. (Reading
    /// that many files through a pack takes about a minute, so the conversion is tested alone.)
    #[test]
    fn a_file_index_past_u16_is_refused() {
        assert_eq!(file_slot(0), Some(0));
        assert_eq!(file_slot(usize::from(u16::MAX)), Some(u16::MAX));
        assert_eq!(file_slot(usize::from(u16::MAX) + 1), None);
    }

    /// Code and origins are parallel: drift either way is named, never silently absorbed.
    #[test]
    fn mismatched_code_and_origin_counts_are_named() {
        let stage = |code: &str, origins: usize| Preprocessed {
            code: code.to_owned(),
            lines: vec![Origin::default(); origins],
            ..Default::default()
        };
        assert_eq!(stage("float a;\nfloat b;", 2).line_error(), None);
        assert_eq!(stage("", 0).line_error(), None);
        for (code, origins, shown) in [
            ("float a;\nfloat b;", 1, "has 2 lines but 1 line origins"),
            ("float a;\nfloat b;", 3, "has 2 lines but 3 line origins"),
            ("float a;", 0, "has 1 lines but 0 line origins"),
        ] {
            let message = stage(code, origins).line_error().expect("drift named");
            assert!(message.contains(shown), "{message}");
        }
        // The preprocessor's own output always agrees.
        let p = run(&[("program/final.fsh", "float a;\nfloat b;\n")]);
        assert_eq!(p.line_error(), None, "{:?}", p.diagnostics);
    }

    #[test]
    fn missing_and_runaway_includes_are_diagnosed_where_they_stand() {
        let p = run(&[(
            "program/final.fsh",
            "#ifdef NOPE\n#include \"gone.glsl\"\n#endif\n#include \"gone.glsl\"\n#include \"final.fsh\"\n",
        )]);
        let messages: Vec<String> = p
            .diagnostics
            .iter()
            .map(|d| format!("{}: {}", d.origin.line, d.message))
            .collect();
        assert_eq!(messages[0], "4: can't find `program/gone.glsl`");
        assert!(
            messages
                .last()
                .unwrap()
                .ends_with("includes nest more than 10 deep")
        );
        assert!(
            run(&[("program/final.fsh", "#include \"../../x\"")]).diagnostics[0]
                .message
                .contains("outside")
        );
    }

    #[test]
    fn macros_expand_like_the_glsl_preprocessor() {
        let p = run(&[(
            "program/final.fsh",
            "#define SQ(x) ((x) * (x))\n#define CAT(a, b) a ## b\n#define N 4\n#define \\\n  LONG 1\n\
             float v = SQ(N + 1) + CAT(N, 2) + LONG;\nint l = __LINE__;\n#if MC_VERSION > 12100 && defined MC_RENDER_STAGE_SKY\nint ok;\n#else\nint bad;\n#endif\n",
        )]);
        let lines: Vec<&str> = code_lines(&p).into_iter().map(|(l, _)| l).collect();
        assert_eq!(
            lines,
            [
                "float v = ((4 + 1) * (4 + 1)) + N2 + 1;",
                "int l = 7;",
                "int ok;"
            ]
        );
        assert_eq!(p.lines.len(), p.code.split('\n').count());
    }

    #[test]
    fn a_paste_with_a_parenthesis_leaves_a_name_that_calls_a_macro() {
        // Alpha Piscium: `colors2_colorspaces_ ## a ## _to_ ## b ##(x)` makes the name of a
        // function-like macro and its `(`, which is then rescanned as a call.
        let p = run(&[(
            "program/final.fsh",
            "#define conv_6_to_8(x) aces_to_mc(x)\n\
             #define _convert(a, b, x) conv_ ## a ## _to_ ## b ##(x)\n\
             #define convert(a, b, x) _convert(a, b, x)\n\
             vec3 v = convert(6, 8, c);\n",
        )]);
        let lines: Vec<&str> = code_lines(&p).into_iter().map(|(l, _)| l).collect();
        assert_eq!(lines, ["vec3 v = aces_to_mc(c);"]);
    }

    #[test]
    fn macro_arguments_span_lines() {
        let p = run(&[(
            "program/final.fsh",
            "#define CLAMP01(x) clamp(x, 0.0, 1.0)\nfloat v = CLAMP01(\n    a * (b\n    + c)\n);\nfloat w;\n",
        )]);
        assert_eq!(
            code_lines(&p),
            [
                (
                    "float v = clamp(a * (b     + c), 0.0, 1.0);",
                    "program/final.fsh:2".into()
                ),
                ("float w;", "program/final.fsh:6".into())
            ]
        );
        assert_eq!(p.lines.len(), p.code.split('\n').count());
    }

    #[test]
    fn comments_extensions_and_errors() {
        let p = run(&[(
            "program/final.fsh",
            "#version 120\n#extension GL_ARB_shader_texture_lod : enable\n/* DRAWBUFFERS:04 */\n#if 0\n/* RENDERTARGETS: 1 */\n#error dead\n#endif\n\
             /* multi\nline */ float x; // gone\n#error live\n#bogus\n",
        )]);
        assert_eq!(p.extensions, ["GL_ARB_shader_texture_lod : enable"]);
        let comments: Vec<&str> = p.comments.iter().map(|(_, c)| c.trim()).collect();
        assert_eq!(comments, ["DRAWBUFFERS:04", "multi\nline"]);
        assert_eq!(code_lines(&p), [("float x;", "program/final.fsh:9".into())]);
        let messages: Vec<&str> = p.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(messages, ["#error live", "unknown directive `#bogus`"]);
    }

    /// A line comment ending in a backslash runs on to the next line, as in Iris: the line it
    /// takes is not code and not a directive, and later lines keep their numbers.
    #[test]
    fn a_line_comment_runs_on_after_a_backslash() {
        let p = run(&[(
            "program/final.fsh",
            "#version 330\n#if 1\nfloat a; // ends in a backslash \\\n#endif\n\
             // alone \\\r\n#define HIDDEN\n#ifdef HIDDEN\nfloat b;\n#endif\nfloat c;\n#endif\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(
            code_lines(&p),
            [
                ("float a;", "program/final.fsh:3".into()),
                ("float c;", "program/final.fsh:10".into()),
            ]
        );
    }

    /// A stray `#endif` and an `#if` left open are warnings, as in Iris 1.11.7 (which draws such
    /// a program): the `#endif` is ignored, the open `#if` reads on to the end of the file.
    #[test]
    fn unbalanced_conditionals_warn_and_the_code_goes_on() {
        let p = run(&[(
            "program/final.fsh",
            "#version 330\n#ifdef NEVER\nfloat a;\n#else\nfloat b;\n#endif\n#endif\n\
             #if 1\nfloat c;\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        let warnings: Vec<&str> = p.warnings.iter().map(|w| w.message.as_str()).collect();
        assert_eq!(
            warnings,
            [
                "`#endif` without `#if`: ignored",
                "`#if` without `#endif`: read to the end of the file"
            ]
        );
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float b;", "float c;"]);
    }

    /// A condition that can't be evaluated is a warning and reads as false; the code goes on.
    #[test]
    fn bad_conditions_warn_and_read_false() {
        let p = run(&[(
            "program/final.fsh",
            "#if (in(biome, BIOME_SOUL_SAND_VALLEY)\nfloat a;\n#else\nfloat b;\n#endif\nfloat c;\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(p.warnings.len(), 1);
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float b;", "float c;"]);
    }

    #[test]
    #[ignore = "daily"]
    fn conditions_spend_the_stage_budget() {
        // One condition expands to 30,001 tokens, under the line limit; 600 of them pass the stage's.
        let mut src = format!("#define SUM ({}1)\n", "1+".repeat(15_000));
        src += &"#if SUM\n#endif\n".repeat(600);
        let p = run(&[("program/final.fsh", &src)]);
        assert_eq!(p.diagnostics.len(), 1, "{:?}", p.diagnostics.first());
        assert!(
            p.diagnostics[0]
                .message
                .contains("macro expansions add more")
        );
    }

    #[test]
    fn a_directive_after_the_line_limit_is_not_handled() {
        let src = format!("{}#error boom\n", "\n".repeat(MAX_LINES));
        let p = run(&[("program/final.fsh", &src)]);
        assert_eq!(p.diagnostics.len(), 1, "{:?}", p.diagnostics);
        assert!(p.diagnostics[0].message.contains("lines"));
    }

    #[test]
    fn float_suffix_on_an_integer_becomes_a_pointed_literal() {
        let code = "float a = 1f; int b = 0x1f; vec3 c = vec3(0F, 2.f, 3e0f); float d = a1f;";
        assert_eq!(
            float_suffixes(code),
            "float a = 1.0f; int b = 0x1f; vec3 c = vec3(0.0F, 2.f, 3e0f); float d = a1f;"
        );
        assert_eq!(float_suffixes("1f\n2f"), "1.0f\n2.0f");
    }

    #[test]
    #[ignore = "daily"]
    fn a_continuation_probe_spends_the_stage_budget() {
        // Each call opens `F(` after a 30,001-token expansion and never closes it: the probe
        // expands the growing line up to 64 times, 1.9 million tokens a call.
        let mut src = format!("#define SUM ({}1)\n#define F(x) x\n", "1+".repeat(15_000));
        for _ in 0..12 {
            src += "SUM F(\n";
            src += &"\n".repeat(64);
        }
        let p = run(&[("program/final.fsh", &src)]);
        assert_eq!(p.diagnostics.len(), 1, "{:?}", p.diagnostics.first());
        assert!(p.diagnostics[0].message.contains("macro expansion"));
    }
}
