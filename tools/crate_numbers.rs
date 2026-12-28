// Stands in for rustc while cargo walks through a release build (tools/recording_fit.py), so that nothing is compiled.
// For each crate of the programs it asks rustc for the crate's number and notes it in CRATE_NUMBERS. Where cargo expects
// results it leaves empty files, and for a build script a copy of itself, which does nothing: cargo makes the numbers before
// it runs any of them.
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, exit};
use std::{env, fs};

fn main() {
    let arguments: Vec<String> = env::args().skip(1).collect();
    // As a build script.
    let Some(rustc) = arguments.first() else {
        return;
    };
    let after = |flag: &'static str| {
        arguments
            .windows(2)
            .filter(move |pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    };
    let codegen = |key: &'static str| after("-C").find_map(|value| value.strip_prefix(key));
    let (Some(name), Some(metadata), Some(folder)) = (
        after("--crate-name").next(),
        codegen("metadata="),
        after("--out-dir").next(),
    ) else {
        // Cargo asks what the compiler can do.
        exit(
            Command::new(rustc)
                .args(&arguments[1..])
                .status()
                .expect("rustc starts")
                .code()
                .unwrap_or(1),
        );
    };
    let has = |kind: &str| after("--crate-type").any(|given| given == kind);
    let (program, extra, folder) = (
        has("bin"),
        codegen("extra-filename=").unwrap_or(""),
        PathBuf::from(folder),
    );
    // Without a target it only runs during the build, and none of it is in the programs.
    if let Some(target) = after("--target").next() {
        note(
            rustc,
            name,
            metadata,
            target,
            if program { "bin" } else { "lib" },
            extra,
        );
    }
    let dependencies = folder.join(format!("{name}{extra}.d"));
    let mut written = fs::File::create(&dependencies).expect("the file is written");
    writeln!(written, "{}:", dependencies.display()).expect("the file is written");
    if program {
        let own = env::current_exe().expect("this program has a path");
        fs::copy(
            own,
            folder.join(format!("{name}{extra}{}", env::consts::EXE_SUFFIX)),
        )
        .expect("the program is copied");
    } else if has("proc-macro") {
        let library = format!(
            "{}{name}{extra}{}",
            env::consts::DLL_PREFIX,
            env::consts::DLL_SUFFIX
        );
        fs::write(folder.join(library), "").expect("the file is written");
    } else {
        for end in ["rlib", "rmeta"] {
            fs::write(folder.join(format!("lib{name}{extra}.{end}")), "")
                .expect("the file is written");
        }
    }
}

/// rustc makes the number from the crate's name, cargo's metadata, whether it is a program, and its own version. A crate with
/// one function shows it: its unit is called `name.number-cgu.0`.
fn note(rustc: &str, name: &str, metadata: &str, target: &str, kind: &str, extra: &str) {
    let source = PathBuf::from(env::var_os("CRATE_NUMBERS").expect("CRATE_NUMBERS is set"))
        .join(format!("{name}{extra}.rs"));
    fs::write(
        &source,
        if kind == "bin" {
            "fn main() {}"
        } else {
            "pub fn it() {}"
        },
    )
    .expect("the crate is written");
    let ir = source.with_extension("ll");
    let asked = Command::new(rustc)
        .args([
            "--crate-name",
            name,
            "--crate-type",
            kind,
            "--target",
            target,
            "-C",
            &format!("metadata={metadata}"),
        ])
        .args(["-Ccodegen-units=1", "--emit=llvm-ir", "-o"])
        .args([&ir, &source])
        .status()
        .expect("rustc starts");
    if !asked.success() {
        exit(1);
    }
    let text = fs::read_to_string(&ir).expect("rustc wrote the crate");
    let start = text
        .find(&format!("'{name}."))
        .expect("the unit has a name")
        + name.len()
        + 2;
    let number = text[start..].split('-').next().unwrap_or_default();
    fs::write(
        source.with_extension("number"),
        format!("{name} {number} {kind}\n"),
    )
    .expect("the number is written");
}
