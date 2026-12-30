//! `horizon-shader`: make Horizon shader packs (docs/shaders.md).
//!
//! - `new <dir> [--template post|sky|material] [--name "Name"]`: a pack from a template.
//! - `check <pack>... [--json]`: the check the game, the launcher and the registry run.
//! - `pack <dir> [--out <file.hshader>]`: check, then write the reproducible `.hshader`.
use horizon_shader_api::check::check_with_warnings;
use horizon_shader_api::{EXTENSION, MANIFEST, Pack, Problem, check, package::sha256_hex};
use serde::Serialize;
use std::{path::Path, process::ExitCode};

const USAGE: &str = "usage: horizon-shader new <dir> [--template post|sky|material] [--name \"Name\"] | check <pack>... [--json] | pack <dir> [--out <file.hshader>]";

/// (template, its files as (name, text)).
const TEMPLATES: [(&str, [(&str, &str); 2]); 3] = [
    (
        "post",
        [
            (
                MANIFEST,
                include_str!("../../templates/post/horizon-shaders.toml"),
            ),
            ("post.wgsl", include_str!("../../templates/post/post.wgsl")),
        ],
    ),
    (
        "sky",
        [
            (
                MANIFEST,
                include_str!("../../templates/sky/horizon-shaders.toml"),
            ),
            ("sky.wgsl", include_str!("../../templates/sky/sky.wgsl")),
        ],
    ),
    (
        "material",
        [
            (
                MANIFEST,
                include_str!("../../templates/material/horizon-shaders.toml"),
            ),
            (
                "material.wgsl",
                include_str!("../../templates/material/material.wgsl"),
            ),
        ],
    ),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("new") => new(&args[1..]),
        Some("check") => check_command(&args[1..]),
        Some("pack") => pack(&args[1..]),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A command's words, each one read: a mistyped option is refused, not passed over.
#[derive(Debug, Default, PartialEq)]
struct Words<'a> {
    positional: Vec<&'a str>,
    values: Vec<(&'a str, &'a str)>,
    json: bool,
}

impl<'a> Words<'a> {
    /// Reads `args` for a command that takes `options`, each with a value, and `--json` if `json`.
    fn read(args: &'a [String], options: &[&str], json: bool) -> Result<Self, String> {
        let mut words = Self::default();
        let mut it = args.iter().map(String::as_str);
        while let Some(word) = it.next() {
            if options.contains(&word) {
                let value = it.next().ok_or_else(|| format!("{word} needs a value"))?;
                words.values.push((word, value));
            } else if json && word == "--json" {
                words.json = true;
            } else if word.starts_with("--") {
                return Err(format!("unknown option {word}\n{USAGE}"));
            } else {
                words.positional.push(word);
            }
        }
        Ok(words)
    }

    /// The only word that is not an option.
    fn one(&self) -> Result<&'a str, String> {
        match self.positional[..] {
            [word] => Ok(word),
            _ => Err(USAGE.into()),
        }
    }

    fn value(&self, option: &str) -> Option<&'a str> {
        let (_, value) = self.values.iter().find(|(name, _)| *name == option)?;
        Some(value)
    }
}

fn new(args: &[String]) -> Result<(), String> {
    let words = Words::read(args, &["--template", "--name"], false)?;
    let dir = Path::new(words.one()?);
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    let template = words.value("--template").unwrap_or("post");
    let (_, files) = TEMPLATES
        .iter()
        .find(|(name, _)| *name == template)
        .ok_or_else(|| format!("no template {template:?}: post, sky or material"))?;
    let base = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the path needs a folder name")?;
    let mut id: String = base
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' => c,
            'A'..='Z' => c.to_ascii_lowercase(),
            _ => '_',
        })
        .collect();
    id.truncate(64);
    let name = words
        .value("--name")
        .map_or_else(|| base.replace(['-', '_'], " "), str::to_owned);
    // Quoted and escaped as TOML: a `\` or a `"` in the name must not break the manifest.
    let name = toml::Value::String(name).to_string();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (file, text) in files {
        let text = text.replace("{{id}}", &id).replace("\"{{name}}\"", &name);
        let path = dir.join(file);
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!(
        "Made {} from the {template} template. Edit it, then: horizon-shader check {}",
        dir.display(),
        dir.display()
    );
    Ok(())
}

#[derive(Serialize)]
struct StageJson {
    stage: &'static str,
    file: String,
    label: String,
    expressions: usize,
    texture_reads: usize,
}

#[derive(Serialize)]
struct CheckJson {
    path: String,
    ok: bool,
    id: Option<String>,
    version: Option<String>,
    api: Option<String>,
    /// The file's own SHA-256 (a `.hshader`), else the reproducible package's.
    sha256: Option<String>,
    stages: Vec<StageJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    buffer_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed_texture_bytes: Option<u64>,
    problems: Vec<Problem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<Problem>,
}

/// Reads and checks the pack at `path`.
fn check_one(path: &Path) -> CheckJson {
    let mut out = CheckJson {
        path: path.display().to_string(),
        ok: false,
        id: None,
        version: None,
        api: None,
        sha256: None,
        buffer_bytes: None,
        fixed_texture_bytes: None,
        stages: Vec::new(),
        problems: Vec::new(),
        warnings: Vec::new(),
    };
    let problem = |message: String| Problem {
        file: path.display().to_string(),
        line: 0,
        column: 0,
        message,
    };
    let pack = match Pack::read(path) {
        Ok(p) => p,
        Err(e) => {
            out.problems.push(problem(e));
            return out;
        }
    };
    out.id = Some(pack.manifest.id.clone());
    out.version = Some(pack.manifest.version.clone());
    out.api = Some(horizon_shader_api::API.to_owned());
    out.sha256 = if path.is_dir() {
        pack.sha256().ok()
    } else {
        std::fs::read(path).ok().map(|b| sha256_hex(&b))
    };
    match check_with_warnings(&pack) {
        Ok((report, warnings)) => {
            let (buffers, fixed) =
                match horizon_shader_api::kept::declared_bytes(&pack.manifest.kept.resources) {
                    Ok(costs) => costs,
                    Err(e) => {
                        out.problems.push(problem(e));
                        return out;
                    }
                };
            out.buffer_bytes = Some(buffers);
            out.fixed_texture_bytes = Some(fixed);
            out.warnings = warnings;
            out.ok = true;
            out.stages = report
                .stages
                .into_iter()
                .map(|s| StageJson {
                    stage: s.kind.name(),
                    file: s.file,
                    label: s.label,
                    expressions: s.expressions,
                    texture_reads: s.texture_reads,
                })
                .collect();
        }
        Err(problems) => out.problems = problems,
    }
    out
}

fn check_command(args: &[String]) -> Result<(), String> {
    let words = Words::read(args, &[], true)?;
    let paths = &words.positional;
    if paths.is_empty() {
        return Err(USAGE.into());
    }
    let results: Vec<CheckJson> = paths.iter().map(|p| check_one(Path::new(p))).collect();
    let failed = results.iter().filter(|r| !r.ok).count();
    if words.json {
        let json = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
        println!("{json}");
    } else {
        for r in &results {
            print_result(r);
        }
    }
    match failed {
        0 => Ok(()),
        n => Err(format!("{n} of {} packs failed the check", results.len())),
    }
}

fn print_result(r: &CheckJson) {
    let what = match (&r.id, &r.version, &r.api) {
        (Some(id), Some(v), Some(api)) => format!("{id} {v} (shader API {api})"),
        _ => r.path.clone(),
    };
    if !r.ok {
        println!("{what}: FAILED");
        for p in &r.problems {
            println!("  {p}");
        }
        return;
    }
    println!("{what}: ok");
    if let (Some(buffers), Some(fixed)) = (r.buffer_bytes, r.fixed_texture_bytes)
        && (buffers != 0 || fixed != 0)
    {
        println!("  declared: {buffers} buffer bytes, {fixed} fixed texture bytes (both versions)");
    }
    for s in &r.stages {
        println!(
            "  {:<9} {:<28} {:>6} expressions, {} texture reads",
            s.stage, s.label, s.expressions, s.texture_reads
        );
    }
    for warning in &r.warnings {
        println!("  warning: {warning}");
    }
    if let Some(sha) = &r.sha256 {
        println!("  sha256 {sha}");
    }
}

fn pack(args: &[String]) -> Result<(), String> {
    let words = Words::read(args, &["--out"], false)?;
    let dir = words.one()?;
    let dir = Path::new(dir)
        .canonicalize()
        .map_err(|e| format!("{dir}: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a pack folder", dir.display()));
    }
    let dir = dir.as_path();
    let pack = Pack::read(dir)?;
    if let Err(problems) = check(&pack) {
        for p in &problems {
            eprintln!("{p}");
        }
        return Err(format!("{} failed the check", dir.display()));
    }
    let bytes = pack.package()?;
    let out = words.value("--out").map_or_else(
        || {
            let m = &pack.manifest;
            dir.with_file_name(format!("{}-{}.{EXTENSION}", m.id, m.version))
        },
        Into::into,
    );
    std::fs::write(&out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("Wrote {} (sha256 {})", out.display(), sha256_hex(&bytes));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    /// `check my_pack --jsn` printed text and passed, `pack my_pack --out` wrote to the default file.
    #[test]
    fn a_mistyped_option_and_one_without_its_value_are_refused() {
        let error = check_command(&words(&["my_pack", "--jsn"])).unwrap_err();
        assert!(error.starts_with("unknown option --jsn\n"), "{error}");
        assert_eq!(
            pack(&words(&["my_pack", "--out"])).unwrap_err(),
            "--out needs a value"
        );
        let dir = std::env::temp_dir().join(format!("horizon-shader-words-{}", std::process::id()));
        let dir = dir.to_str().unwrap();
        for (option, expected) in [
            ("--template", "--template needs a value"),
            ("--name", "--name needs a value"),
            ("--tempalte", "unknown option --tempalte"),
        ] {
            let error = new(&words(&[dir, option])).unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }
        assert!(!Path::new(dir).exists(), "nothing was made");
    }

    #[test]
    fn options_are_read_before_and_after_the_folder() {
        let args = words(&["--name", "My Pack", "dir", "--template", "sky"]);
        let read = Words::read(&args, &["--template", "--name"], false).unwrap();
        assert_eq!(read.one(), Ok("dir"));
        assert_eq!(read.value("--name"), Some("My Pack"));
        assert_eq!(read.value("--template"), Some("sky"));
        let args = words(&["a", "--json", "b"]);
        let read = Words::read(&args, &[], true).unwrap();
        assert_eq!((read.positional, read.json), (vec!["a", "b"], true));
    }
}
