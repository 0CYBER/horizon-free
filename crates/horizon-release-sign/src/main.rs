//! horizon-release-sign: checks a release's signed checksums, and makes new keys
//! (docs/release-flow.md, "Signed checksums"). The signing itself is tools/ci/sign_release.sh: the
//! job that holds the private key runs only the runner's sha256sum and OpenSSL, no code from the
//! repository.
//!
//!     horizon-release-sign verify --tag v2026.10.19 [--key <base64>] [--signature <file>] [--only <file>]... [--publishing] <folder>
//!     horizon-release-sign keygen --public-out key.pub | gh secret set RELEASE_SIGNING_KEY --env release
//!     horizon-release-sign make-list --role releases --epoch 1 --seq 7 --issued-at 2026-12-07T12:00:00Z body.json > releases.json
//!     horizon-release-sign sign-list --role releases --key-file <file> releases.json
//!     horizon-release-sign verify-list --root root-keys.txt <dist folder>
//!
//! `make-list` wraps a JSON body in an unsigned envelope (`horizon_release_sign::dist`);
//! `sign-list` adds one signature (root custodians sign a roles file in turn); `verify-list`
//! walks a folder's `roles-<n>.json` from the root, then checks its `releases.json` and
//! `registry.json` as a client would.
//!
//! `verify` checks SHA256SUMS.sig (or `--signature`, e.g. a Nightly's SHA256SUMS.v2.sig with
//! `--tag nightly-<date>-<commit>`) and every file SHA256SUMS lists with the keys built in from
//! release-keys.txt (or `--key`), as the launcher does; with `--only`, just the files named (each must
//! be listed), for a check that downloaded only those. With `--publishing` (release.yml) a release
//! may go out unsigned, or signed with a key nobody can check yet, only while release-keys.txt
//! lists no key; once it lists one, anything launchers would refuse fails the release.

use horizon_release_sign::dist::{self, Envelope, Kind, Roles, Root, WalkEnd};
use horizon_release_sign::dist_store;
use horizon_release_sign::{SIGNATURE, SUMS, Sha256, SigningKey, parse_keys, verify};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("verify") => check_folder(&args[1..]),
        Some("keygen") => keygen(&args[1..]),
        Some("make-list") => make_list(&args[1..]),
        Some("sign-list") => sign_list(&args[1..]),
        Some("verify-list") => verify_list(&args[1..]),
        _ => Err(
            "usage: horizon-release-sign verify --tag <tag> [--key <base64>]... [--repository <owner/name>] [--signature <file>] \
             [--only <file>]... [--publishing] <folder> | keygen --public-out <file> \
             | make-list --role <kind> --epoch <n> --seq <n> --issued-at <time> <body.json> \
             | sign-list --role <kind> --key-file <file> <envelope> | verify-list --root <file> <folder>"
                .into(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("horizon-release-sign: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The values of every `--name value` in `args`, and the other arguments.
fn options(args: &[String], name: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let mut values = Vec::new();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == name {
            values.push(it.next().ok_or(format!("{name} needs a value"))?.clone());
        } else {
            rest.push(arg.clone());
        }
    }
    Ok((values, rest))
}

fn tag_of(args: &[String]) -> Result<(String, Vec<String>), String> {
    let (tags, rest) = options(args, "--tag")?;
    let tag = tags.into_iter().next().ok_or("--tag <tag> is needed")?;
    Ok((tag, rest))
}

fn file_hash(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hash = Sha256::default();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            return Ok(hash.hex());
        }
        hash.update(&buffer[..n]);
    }
}

/// Checks a folder holding a release's assets, as the launcher does.
fn check_folder(args: &[String]) -> Result<(), String> {
    let (tag, rest) = tag_of(args)?;
    let (keys, rest) = options(&rest, "--key")?;
    let (repositories, rest) = options(&rest, "--repository")?;
    let repository = repositories
        .first()
        .map(String::as_str)
        .unwrap_or("horizon-rust/horizon");
    let (only, rest) = options(&rest, "--only")?;
    let (signature_file, rest) = options(&rest, "--signature")?;
    let signature_file = signature_file
        .into_iter()
        .next()
        .unwrap_or_else(|| SIGNATURE.to_owned());
    if signature_file.contains(['/', '\\']) {
        return Err(format!(
            "--signature names a file of the folder, not {signature_file:?}"
        ));
    }
    let (flags, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|a| a == "--publishing");
    let publishing = !flags.is_empty();
    // A second name is refused: after `--only a.zip b.zip`, b.zip would go unchecked.
    let folder = path_arg(&rest, "release folder")?;
    let keys = if keys.is_empty() {
        horizon_release_sign::trusted_keys_for(repository)
    } else {
        parse_keys(&keys.join("\n"))?
    };
    let sums = std::fs::read(folder.join(SUMS)).map_err(|e| format!("{SUMS}: {e}"))?;
    let listed = match std::fs::read_to_string(folder.join(&signature_file)) {
        Ok(signature) if !keys.is_empty() => verify(&tag, &sums, &signature, &keys)?,
        Ok(_) if publishing && repository == "horizon-rust/horizon" => {
            println!(
                "::warning::{tag}: signed, but release-keys.txt lists no key yet, so launchers can't check it"
            );
            horizon_release_sign::parse_sums(&String::from_utf8_lossy(&sums))?
        }
        Err(_) if publishing && keys.is_empty() && repository == "horizon-rust/horizon" => {
            println!(
                "::warning::{tag}: published with {SUMS} but unsigned: release-keys.txt lists no key yet"
            );
            horizon_release_sign::parse_sums(&String::from_utf8_lossy(&sums))?
        }
        Ok(_) => return Err("no key to check the signature with".into()),
        Err(_) => {
            return Err(format!(
                "{tag} has no {signature_file}: launchers would refuse it (is the release environment's \
                 RELEASE_SIGNING_KEY set?)"
            ));
        }
    };
    if let Some(name) = only
        .iter()
        .find(|name| !listed.iter().any(|(n, _)| n == *name))
    {
        return Err(format!("{name} is not in {tag}'s {SUMS}"));
    }
    let checked: Vec<_> = listed
        .iter()
        .filter(|(name, _)| only.is_empty() || only.contains(name))
        .collect();
    for (name, hex) in &checked {
        horizon_release_sign::check(name, hex, &file_hash(&folder.join(name))?)?;
    }
    println!("{tag}: {} files match {SUMS}", checked.len());
    Ok(())
}

/// Prints a new private key to stdout, which must be a pipe (into `gh secret set`), never a
/// terminal, and writes its public key to `--public-out`.
fn keygen(args: &[String]) -> Result<(), String> {
    let (public_out, rest) = options(args, "--public-out")?;
    if let Some(word) = rest.first() {
        return Err(format!("keygen: unknown argument {word}"));
    }
    let public_out = public_out
        .into_iter()
        .next()
        .ok_or("keygen needs --public-out <file>")?;
    if std::io::stdout().is_terminal() {
        return Err(
            "keygen writes the private key to its output: pipe it into `gh secret set`".into(),
        );
    }
    let (key, secret) = SigningKey::generate()?;
    std::fs::write(&public_out, key.public_base64() + "\n").map_err(|e| e.to_string())?;
    let mut out = std::io::stdout().lock();
    out.write_all(secret.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())
}

/// The one value of `--name`, and the other arguments.
fn one(args: &[String], name: &str) -> Result<(String, Vec<String>), String> {
    let (values, rest) = options(args, name)?;
    match values.as_slice() {
        [value] => Ok((value.clone(), rest)),
        _ => Err(format!("{name} <value> is needed once")),
    }
}

fn kind_of(args: &[String]) -> Result<(Kind, Vec<String>), String> {
    let (role, rest) = one(args, "--role")?;
    let kind = Kind::parse(&role).ok_or(format!("--role {role:?}: roles, releases or registry"))?;
    Ok((kind, rest))
}

fn number(args: &[String], name: &str) -> Result<(u64, Vec<String>), String> {
    let (value, rest) = one(args, name)?;
    let n = value
        .parse()
        .map_err(|_| format!("{name} {value:?} is not a number"))?;
    Ok((n, rest))
}

fn path_arg(rest: &[String], what: &str) -> Result<PathBuf, String> {
    match rest {
        [path] => Ok(PathBuf::from(path)),
        _ => Err(format!("one {what} is needed, not {rest:?}")),
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// A local envelope, read no further than an envelope may be long; None when there is no file.
fn envelope_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match dist_store::read_envelope(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes an unsigned envelope of the body file to stdout.
fn make_list(args: &[String]) -> Result<(), String> {
    let (kind, rest) = kind_of(args)?;
    let (epoch, rest) = number(&rest, "--epoch")?;
    let (seq, rest) = number(&rest, "--seq")?;
    let (issued_at, rest) = one(&rest, "--issued-at")?;
    let body = read(&path_arg(&rest, "body file")?)?;
    let payload = dist::make_payload(kind, epoch, seq, &issued_at, &body)?;
    std::io::stdout()
        .write_all(&Envelope::new(&payload).to_bytes())
        .map_err(|e| e.to_string())
}

/// Adds a signature to an envelope file, in place. The key comes from a file (the PKCS#8 base64
/// `keygen` makes), never the command line.
fn sign_list(args: &[String]) -> Result<(), String> {
    let (kind, rest) = kind_of(args)?;
    let (key_file, rest) = one(&rest, "--key-file")?;
    let path = path_arg(&rest, "envelope file")?;
    let key = std::fs::read_to_string(&key_file).map_err(|e| format!("{key_file}: {e}"))?;
    let key = SigningKey::from_base64(&key)?;
    let bytes = envelope_file(&path)?.ok_or(format!("{}: no such file", path.display()))?;
    let mut envelope = Envelope::parse(&bytes)?;
    envelope.sign(kind, &key)?;
    std::fs::write(&path, envelope.to_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

/// Walks a folder's roles chain from the root keys file, then checks its lists.
fn verify_list(args: &[String]) -> Result<(), String> {
    let (root, rest) = one(args, "--root")?;
    let folder = path_arg(&rest, "dist folder")?;
    let root = std::fs::read_to_string(&root).map_err(|e| format!("{root}: {e}"))?;
    let mut roles = Roles::from_root(Root::parse(&root)?);
    loop {
        let mut failed = None;
        let walk = dist::walk(roles, |epoch| {
            match envelope_file(&folder.join(format!("roles-{epoch}.json"))) {
                Ok(bytes) => bytes.into_iter().collect(),
                Err(e) => {
                    failed = Some(e);
                    Vec::new()
                }
            }
        });
        if let Some(e) = failed {
            return Err(e);
        }
        roles = walk.roles;
        match walk.end {
            WalkEnd::Current => break,
            WalkEnd::Capped => {}
            WalkEnd::Refused(why) => return Err(why),
        }
    }
    if roles.epoch == 0 {
        return Err(format!("{} has no roles-1.json", folder.display()));
    }
    println!("roles: epoch {}", roles.epoch);
    let mut lists = 0;
    for kind in [Kind::Releases, Kind::Registry] {
        let path = folder.join(format!("{}.json", kind.name()));
        let Some(bytes) = envelope_file(&path)? else {
            continue;
        };
        let list = dist::check_list(kind, &bytes, &roles)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{}: epoch {} seq {}", kind.name(), list.epoch, list.seq);
        lists += 1;
    }
    if lists == 0 {
        return Err(format!("{} has no list", folder.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keygen_writes_no_key_when_it_is_asked_for_more() {
        let file = std::env::temp_dir().join(format!("horizon-keygen-{}", std::process::id()));
        for word in ["--typo", "extra"] {
            let args = ["--public-out", file.to_str().unwrap(), word].map(str::to_owned);
            let error = keygen(&args).unwrap_err();
            assert_eq!(error, format!("keygen: unknown argument {word}"));
            assert!(!file.exists());
        }
    }

    /// `verify --tag T --only a.zip b.zip DIR` checked a.zip alone, in the folder b.zip.
    #[test]
    fn verify_refuses_a_second_name_and_an_option_without_its_value() {
        for (args, expected) in [
            (
                &["--tag", "v1", "--only", "a.zip", "dir", "b.zip"][..],
                r#"one release folder is needed, not ["dir", "b.zip"]"#,
            ),
            (&["--tag", "v1", "dir", "--only"], "--only needs a value"),
            (&["dir", "--tag"], "--tag needs a value"),
            (
                &["--tag", "v1", "--publishing"],
                "one release folder is needed, not []",
            ),
        ] {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            assert_eq!(check_folder(&args).unwrap_err(), expected);
        }
    }
}
