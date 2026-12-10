//! Each launcher's layout, rebuilt with small fake files (never Mojang's).
use super::*;
use std::cell::RefCell;
use std::sync::Mutex;

const CLIENT: &[u8] = b"fake 26.3 client jar";
const MANIFEST: &[u8] = br#"{"id": "26.3", "fake": true}"#;

fn pins() -> Pins {
    Pins::read(&serde_json::json!({ "minecraft": {
        "version": "26.3",
        "client_sha1": sha1_hex(CLIENT),
        "manifest_sha1": sha1_hex(MANIFEST),
        "accepted_manifest_sha1": [sha1_hex(b"an earlier one")],
    }}))
    .unwrap()
}

/// A scratch folder, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("horizon-sources-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn write(&self, path: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    /// A launcher folder: the client jar at `jar`, a library and a sound under `base`.
    fn launcher(&self, root: &str, base: &str, jar: &str) -> PathBuf {
        let base = if base.is_empty() {
            root.to_string()
        } else {
            format!("{root}/{base}")
        };
        self.write(&format!("{base}/{jar}"), CLIENT);
        self.write(&format!("{base}/libraries/org/lib/1/lib-1.jar"), b"lib");
        self.write(&format!("{base}/assets/indexes/30.json"), b"{}");
        self.0.join(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Mojang's piston-meta, serving `body` and counting the requests.
struct Mojang {
    body: Vec<u8>,
    urls: Mutex<Vec<String>>,
}

impl Mojang {
    fn new(body: &[u8]) -> Mojang {
        Mojang {
            body: body.to_vec(),
            urls: Mutex::new(Vec::new()),
        }
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        self.urls.lock().unwrap().push(url.to_string());
        Ok(self.body.clone())
    }
}

fn resolve_with(
    chosen: &Path,
    known: &[(&'static str, PathBuf)],
    linked: &Path,
    mojang: &Mojang,
) -> Result<PathBuf, String> {
    match resolve(
        chosen,
        &pins(),
        known,
        linked,
        Some(&linked.join("imported")),
        &|url| mojang.fetch(url),
        &|_| {},
    )? {
        Resolved::Folder(dir) => Ok(dir),
        Resolved::NotFound(checked, _) => Err(not_found("26.3", &checked, chosen)),
    }
}

/// Whether `a` and `b` are one file, as a symlink (Unix) or a hard link (Windows) makes them:
/// a byte written through `a` shows in `b`. Both are left as they were.
fn same_file(a: &Path, b: &Path) -> bool {
    use std::io::Write;
    let (before_a, before_b) = (fs::read(a).unwrap(), fs::read(b).unwrap());
    let mut file = fs::OpenOptions::new().write(true).open(a).unwrap();
    file.write_all(&[!before_a[0]]).unwrap();
    drop(file);
    let same = fs::read(b).unwrap() != before_b;
    fs::write(a, &before_a).unwrap();
    same
}

/// The linked folder is the official layout, pointing at the launcher's files.
fn assert_linked(linked: &Path, base: &Path, jar: &str) {
    let v = linked.join("versions/26.3");
    assert_eq!(fs::read(v.join("26.3.jar")).unwrap(), CLIENT);
    assert_eq!(fs::read(v.join("26.3.json")).unwrap(), MANIFEST);
    assert!(same_file(&v.join("26.3.jar"), &base.join(jar)));
    assert_eq!(
        fs::read(linked.join("libraries/org/lib/1/lib-1.jar")).unwrap(),
        b"lib"
    );
    assert!(linked.join("assets/indexes/30.json").is_file());
}

/// Folders whose names cmd would read as its own syntax unquoted are still linked (Windows makes
/// a junction through `mklink /J`; a name without spaces isn't quoted by itself).
#[test]
fn folders_with_ampersands_are_linked() {
    let s = Scratch::new("a&b(c)");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("Prism&Co", "", jar);
    let linked = s.0.join("linked&here");
    let got = resolve_with(&dir, &[], &linked, &Mojang::new(MANIFEST)).unwrap();
    assert_eq!(got, linked);
    assert_linked(&linked, &dir, jar);
}

/// cmd expands `%NAME%` inside quotes as well, so a launcher folder named with one used to be
/// linked to the expanded path, or to nothing at all, and cmd still succeeded (#18411): such a
/// folder is refused with a reason, and no link is left behind.
#[cfg(windows)]
#[test]
fn a_folder_name_cmd_would_expand_is_refused() {
    let s = Scratch::new("percent");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("Game %TEMP%", "", jar);
    let linked = s.0.join("linked");
    let error = resolve_with(&dir, &[], &linked, &Mojang::new(MANIFEST)).unwrap_err();
    assert!(error.contains("can't be linked"), "{error}");
    assert!(fs::symlink_metadata(linked.join("libraries")).is_err());
}

#[test]
fn maven_names_become_repository_paths() {
    assert_eq!(
        maven_path("com.mojang:minecraft:26.3:client").as_deref(),
        Some("com/mojang/minecraft/26.3/minecraft-26.3-client.jar")
    );
    assert_eq!(
        maven_path("org.lwjgl:lwjgl:3.3.3").as_deref(),
        Some("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar")
    );
    assert_eq!(
        maven_path("net.example:thing:1.0@zip").as_deref(),
        Some("net/example/thing/1.0/thing-1.0.zip")
    );
    for bad in ["minecraft", "a:b", "a:b:c:d:e", "a:..:1", "a:b/c:1", "a::1"] {
        assert_eq!(maven_path(bad), None, "{bad}");
    }
}

#[test]
fn the_official_layout_is_used_as_it_is() {
    let s = Scratch::new("official");
    let dir = s.launcher(".minecraft", "", "versions/26.3/26.3.jar");
    s.write(".minecraft/versions/26.3/26.3.json", MANIFEST);
    let mojang = Mojang::new(b"");
    let got = resolve_with(&dir, &[], &s.0.join("linked"), &mojang).unwrap();
    assert_eq!(got, dir);
    assert!(mojang.urls.lock().unwrap().is_empty());
    assert!(!s.0.join("linked").exists());
}

#[test]
fn an_official_folder_with_an_unknown_version_file_gets_the_pinned_one() {
    let s = Scratch::new("republished");
    let dir = s.launcher(".minecraft", "", "versions/26.3/26.3.jar");
    s.write(".minecraft/versions/26.3/26.3.json", b"{\"id\": \"26.3\"}");
    let linked = s.0.join("linked");
    let mojang = Mojang::new(MANIFEST);
    assert_eq!(resolve_with(&dir, &[], &linked, &mojang).unwrap(), linked);
    assert_linked(&linked, &dir, "versions/26.3/26.3.jar");
}

#[test]
fn prism_launcher_and_multimc_are_read_through_their_metadata() {
    let s = Scratch::new("prism");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("PrismLauncher", "", jar);
    // Prism's own version format: no `downloads.server`, the client a Maven name.
    s.write(
        "PrismLauncher/meta/net.minecraft/26.3.json",
        br#"{"formatVersion": 1, "uid": "net.minecraft", "version": "26.3",
            "mainJar": {"name": "com.mojang:minecraft:26.3:client",
                        "downloads": {"artifact": {"sha1": "x", "size": 20}}}}"#,
    );
    let linked = s.0.join("linked");
    let mojang = Mojang::new(MANIFEST);
    assert_eq!(resolve_with(&dir, &[], &linked, &mojang).unwrap(), linked);
    assert_linked(&linked, &dir, jar);
    assert_eq!(
        *mojang.urls.lock().unwrap(),
        [format!(
            "https://piston-meta.mojang.com/v1/packages/{}/26.3.json",
            sha1_hex(MANIFEST)
        )]
    );
    // A second preparation keeps the version file it has.
    resolve_with(&dir, &[], &linked, &mojang).unwrap();
    assert_eq!(mojang.urls.lock().unwrap().len(), 1);
}

/// famescare's Prism Launcher 26.3 install on Windows (#849): Prism keeps a native jar under
/// the name its metadata gives it, not at the version JSON's path, and preparing found it.
#[test]
fn prism_native_jars_are_found_through_the_linked_folder() {
    let s = Scratch::new("prism-natives");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("PrismLauncher", "", jar);
    s.write(
        "PrismLauncher/meta/net.minecraft/26.3.json",
        br#"{"mainJar": {"name": "com.mojang:minecraft:26.3:client"}}"#,
    );
    let prism =
        "libraries/com/mojang/jtracy-natives-windows/1.14.38/jtracy-natives-windows-1.14.38.jar";
    s.write(&format!("PrismLauncher/{prism}"), b"jtracy natives");
    let linked = s.0.join("linked");
    assert_eq!(
        resolve_with(&dir, &[], &linked, &Mojang::new(MANIFEST)).unwrap(),
        linked
    );
    let official = Path::new("com/mojang/jtracy/1.14.38/jtracy-1.14.38-natives-windows.jar");
    assert!(!linked.join("libraries").join(official).exists());
    let found = horizon_platform::prepare::artifacts::launcher_library(
        &linked,
        "com.mojang:jtracy:1.14.38:natives-windows",
        official,
    );
    assert!(same_file(&found, &dir.join(prism)));
}

#[test]
fn a_main_jar_elsewhere_is_found_from_the_metadata() {
    let s = Scratch::new("meta-jar");
    let dir = s.launcher(
        "multimc",
        "",
        "libraries/com/mojang/minecraft/26.3/minecraft-26.3-x.jar",
    );
    s.write(
        "multimc/meta/net.minecraft/26.3.json",
        br#"{"mainJar": {"name": "com.mojang:minecraft:26.3:x"}}"#,
    );
    let found = find(&dir, &pins()).unwrap();
    assert_eq!(
        found.client,
        dir.join("libraries/com/mojang/minecraft/26.3/minecraft-26.3-x.jar")
    );
}

#[test]
fn the_modrinth_app_atlauncher_and_gdlauncher_are_found() {
    for (root, base, jar) in [
        ("ModrinthApp", "meta", "versions/26.3/26.3.jar"),
        (
            "atlauncher",
            "",
            "libraries/net/minecraft/client/26.3/client-26.3.jar",
        ),
        (
            "gdlauncher_carbon",
            "data",
            "libraries/net/minecraft/client/26.3/client-26.3.jar",
        ),
        (
            "gdlauncher_next",
            "datastore",
            "libraries/net/minecraft/client/26.3/client-26.3.jar",
        ),
    ] {
        let s = Scratch::new(root);
        let dir = s.launcher(root, base, jar);
        // The Modrinth App rewrites the version file: not the pinned one, so Mojang's is used.
        s.write(
            &format!("{root}/meta/versions/26.3/26.3.json"),
            b"{\"id\":\"26.3\"}",
        );
        let linked = s.0.join("linked");
        let mojang = Mojang::new(MANIFEST);
        assert_eq!(
            resolve_with(&dir, &[], &linked, &mojang).unwrap(),
            linked,
            "{root}"
        );
        assert_linked(&linked, &dir.join(base), jar);
    }
}

#[test]
fn dawn_client_is_found_in_cache() {
    let s = Scratch::new("dawn");
    let dir = s.launcher(".dawn", "cache/minecraft", "versions/26.3/26.3.jar");
    s.write(".dawn/cache/minecraft/versions/26.3/26.3.json", MANIFEST);
    let linked = s.0.join("linked");
    let mojang = Mojang::new(b"");
    let got = resolve_with(&dir, &[], &linked, &mojang).unwrap();
    assert_eq!(got, dir.join("cache/minecraft"));
    assert!(mojang.urls.lock().unwrap().is_empty());
}

#[test]
fn a_dawn_sync_folder_finds_the_launcher_root() {
    let s = Scratch::new("dawn-tree");
    let dir = s.launcher(".dawn", "cache/minecraft", "versions/26.3/26.3.jar");
    s.write(".dawn/cache/minecraft/versions/26.3/26.3.json", MANIFEST);
    let chosen = dir.join("auto-sync/groups/default");
    fs::create_dir_all(&chosen).unwrap();
    let linked = s.0.join("linked");
    let got = resolve_with(&chosen, &[], &linked, &Mojang::new(b"")).unwrap();
    assert_eq!(got, dir.join("cache/minecraft"));
}

/// A Modrinth App that only ever played a Fabric profile of 26.3 keeps the vanilla client jar
/// under the loader's name (#1783); a profile of another version beside it is not taken.
#[test]
fn a_modrinth_loader_profile_has_the_client_jar() {
    let s = Scratch::new("modrinth-fabric");
    s.write(
        "ModrinthApp/meta/versions/26.3.1-0.18.1/26.3.1-0.18.1.jar",
        b"other",
    );
    let jar = "versions/26.3-0.18.1/26.3-0.18.1.jar";
    let dir = s.launcher("ModrinthApp", "meta", jar);
    s.write(
        "ModrinthApp/meta/versions/26.3-0.18.1/26.3-0.18.1.json",
        br#"{"id":"26.3-0.18.1","inheritsFrom":"26.3"}"#,
    );
    let profile = dir.join("profiles/Fabric 26.3");
    fs::create_dir_all(&profile).unwrap();
    let linked = s.0.join("linked");
    let got = resolve_with(&profile, &[], &linked, &Mojang::new(MANIFEST)).unwrap();
    assert_eq!(got, linked);
    assert_linked(&linked, &dir.join("meta"), jar);
}

#[test]
fn an_instance_folder_may_be_chosen() {
    let s = Scratch::new("instance");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("PrismLauncher", "", jar);
    let instance = dir.join("instances/26.3/minecraft");
    fs::create_dir_all(&instance).unwrap();
    let linked = s.0.join("linked");
    let got = resolve_with(&instance, &[], &linked, &Mojang::new(MANIFEST)).unwrap();
    assert_eq!(got, linked);
    assert_linked(&linked, &dir, jar);
}

/// Every folder a Prism or MultiMC player naturally picks: the instance list, one instance, an
/// instance's game folder and a folder below it. The shared `libraries` are in the launcher
/// root, which the chosen folder's ancestors do not always reach (#693).
#[test]
fn a_prism_instances_folder_finds_the_launcher_root() {
    for (name, chosen) in [
        ("list", "instances"),
        ("instance", "instances/26.3"),
        ("game", "instances/26.3/minecraft"),
        // Deeper than the four folders above it: only the `instances` root helps here.
        ("deeper", "instances/26.3/minecraft/saves"),
    ] {
        let s = Scratch::new(&format!("prism-tree-{name}"));
        let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
        let dir = s.launcher("PrismLauncher", "", jar);
        s.write(
            "PrismLauncher/meta/net.minecraft/26.3.json",
            br#"{"mainJar": {"name": "com.mojang:minecraft:26.3:client"}}"#,
        );
        fs::create_dir_all(dir.join(chosen)).unwrap();
        let linked = s.0.join("linked");
        let got = resolve_with(&dir.join(chosen), &[], &linked, &Mojang::new(MANIFEST)).unwrap();
        assert_eq!(got, linked, "{chosen}");
        assert_linked(&linked, &dir, jar);
    }
}

#[test]
fn a_multimc_instances_folder_finds_the_launcher_root() {
    let s = Scratch::new("multimc-tree");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("multimc", "", jar);
    s.write(
        "multimc/meta/net.minecraft/26.3.json",
        br#"{"mainJar": {"name": "com.mojang:minecraft:26.3:client"}}"#,
    );
    let chosen = dir.join("instances/26.3/.minecraft");
    fs::create_dir_all(&chosen).unwrap();
    let linked = s.0.join("linked");
    let got = resolve_with(&chosen, &[], &linked, &Mojang::new(MANIFEST)).unwrap();
    assert_eq!(got, linked);
    assert_linked(&linked, &dir, jar);
}

/// When the chosen folder is inside a launcher tree, the error names it and says to launch the
/// instance once, instead of listing every launcher (#693).
#[test]
fn the_not_found_message_names_the_launcher_that_was_chosen() {
    let s = Scratch::new("prism-hint");
    let dir = s.0.join("PrismLauncher");
    let chosen = dir.join("instances/26.3/minecraft");
    fs::create_dir_all(&chosen).unwrap();
    let error =
        resolve_with(&chosen, &[], &s.0.join("linked"), &Mojang::new(MANIFEST)).unwrap_err();
    assert!(
        error.contains("Launch the 26.3 instance once in Prism Launcher"),
        "{error}"
    );
    assert!(!error.contains("or in Prism Launcher, MultiMC"), "{error}");
    // An unknown folder keeps the advice that names every launcher.
    let other = s.0.join("elsewhere");
    fs::create_dir_all(&other).unwrap();
    let error = resolve_with(&other, &[], &s.0.join("linked"), &Mojang::new(MANIFEST)).unwrap_err();
    assert!(
        error.contains(
            "Prism Launcher, MultiMC, the Modrinth App, ATLauncher, GDLauncher or Dawn Client"
        ),
        "{error}"
    );
}

#[test]
fn the_known_folders_are_searched_after_the_chosen_one() {
    let s = Scratch::new("known");
    let empty = s.0.join(".minecraft");
    fs::create_dir_all(empty.join("versions")).unwrap();
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let prism = s.launcher("PrismLauncher", "", jar);
    let known = [
        (OFFICIAL, empty.clone()),
        ("Modrinth App", s.0.join("ModrinthApp")),
        ("Prism Launcher", prism.clone()),
    ];
    let linked = s.0.join("linked");
    let logged = RefCell::new(Vec::new());
    let mojang = Mojang::new(MANIFEST);
    let got = resolve(
        &empty,
        &pins(),
        &known,
        &linked,
        Some(&linked.join("imported")),
        &|url| mojang.fetch(url),
        &|line| logged.borrow_mut().push(line),
    );
    assert_eq!(got.unwrap(), Resolved::Folder(linked.clone()));
    assert_linked(&linked, &prism, jar);
    assert_eq!(
        logged.borrow()[0],
        format!(
            "Using Minecraft 26.3 from Prism Launcher ({})",
            prism.display()
        )
    );
}

#[test]
fn relinking_follows_the_launcher_the_files_now_come_from() {
    let s = Scratch::new("relink");
    let prism_jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let prism = s.launcher("PrismLauncher", "", prism_jar);
    let linked = s.0.join("linked");
    let mojang = Mojang::new(MANIFEST);
    resolve_with(&prism, &[], &linked, &mojang).unwrap();
    let modrinth = s.0.join("ModrinthApp");
    s.write("ModrinthApp/meta/versions/26.3/26.3.jar", CLIENT);
    resolve_with(&modrinth, &[], &linked, &mojang).unwrap();
    let jar = linked.join("versions/26.3/26.3.jar");
    assert!(same_file(
        &jar,
        &modrinth.join("meta/versions/26.3/26.3.jar")
    ));
    assert!(!same_file(&jar, &prism.join(prism_jar)));
    // The Modrinth App folder has no libraries or assets: the old links are gone, and the
    // folders they pointed at are untouched.
    assert!(fs::symlink_metadata(linked.join("libraries")).is_err());
    assert!(prism.join("libraries/org/lib/1/lib-1.jar").is_file());
}

#[test]
fn nothing_found_lists_every_folder_and_what_it_lacks() {
    let s = Scratch::new("nothing");
    let chosen = s.0.join("chosen");
    let wrong = s.0.join("PrismLauncher");
    s.write(
        "PrismLauncher/libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar",
        b"another release",
    );
    let empty = s.0.join("ModrinthApp");
    fs::create_dir_all(&empty).unwrap();
    let known = [
        ("Prism Launcher", wrong.clone()),
        ("Modrinth App", empty.clone()),
        ("ATLauncher", s.0.join("atlauncher")),
    ];
    let mojang = Mojang::new(MANIFEST);
    let error = resolve_with(&chosen, &known, &s.0.join("linked"), &mojang).unwrap_err();
    let expected = format!(
        "Minecraft 26.3 was not found. Horizon looked in:\n  \
         {} (the folder doesn't exist)\n  \
         {} (Prism Launcher: libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar is \
         not the 26.3 release Horizon was made for)\n  \
         {} (Modrinth App: no Minecraft 26.3 client jar)\nTo fix it:\n",
        chosen.display(),
        wrong.display(),
        empty.display()
    );
    assert!(error.starts_with(&expected), "{error}");
    assert!(error.contains(
        "Prism Launcher, MultiMC, the Modrinth App, ATLauncher, GDLauncher or Dawn Client"
    ));
    // A launcher that isn't installed isn't listed.
    assert!(!error.contains("atlauncher"));
    assert!(mojang.urls.lock().unwrap().is_empty());
}

#[test]
fn a_version_file_without_its_game_says_to_play_it_once() {
    // What the official launcher leaves for a version picked but never played (#14286).
    let s = Scratch::new("listed");
    let chosen = s.0.join(".minecraft");
    s.write(".minecraft/versions/26.3/26.3.json", MANIFEST);
    let modrinth = s.0.join("ModrinthApp");
    s.write("ModrinthApp/meta/versions/26.3/26.3.json", MANIFEST);
    let known = [("Modrinth App", modrinth.clone())];
    let mojang = Mojang::new(MANIFEST);
    let error = resolve_with(&chosen, &known, &s.0.join("linked"), &mojang).unwrap_err();
    let expected = format!(
        "Minecraft 26.3 was not found. Horizon looked in:\n  \
         {} (versions/26.3/26.3.json is here but not the game itself: play 26.3 once in that \
         launcher to download it)\n  \
         {} (Modrinth App: meta/versions/26.3/26.3.json is here but not the game itself: play \
         26.3 once in that launcher to download it)\nTo fix it:\n",
        chosen.display(),
        modrinth.display()
    );
    assert!(error.starts_with(&expected), "{error}");
    assert!(mojang.urls.lock().unwrap().is_empty());
}

#[test]
fn a_version_file_that_is_not_the_pinned_one_is_refused() {
    let s = Scratch::new("bad-download");
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("PrismLauncher", "", jar);
    let linked = s.0.join("linked");
    let error = resolve_with(&dir, &[], &linked, &Mojang::new(b"{}")).unwrap_err();
    assert!(error.contains("not the one Horizon pins"), "{error}");
    assert!(!linked.join("versions/26.3/26.3.json").exists());
}

#[test]
fn each_system_has_its_launcher_folders() {
    let linux = Folders {
        home: "/home/r".into(),
        data: "/home/r/.local/share".into(),
        config: "/home/r/.config".into(),
    };
    let folders = |os, f: &Folders| -> Vec<String> {
        known_folders(os, f)
            .into_iter()
            .map(|(name, dir)| format!("{name}: {}", dir.display()).replace('\\', "/"))
            .collect()
    };
    let got = folders(Os::Linux, &linux);
    for expected in [
        "the official launcher: /home/r/.minecraft",
        "Prism Launcher: /home/r/.local/share/PrismLauncher",
        "Prism Launcher: /home/r/.var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher",
        "MultiMC: /home/r/.local/share/multimc",
        "Modrinth App: /home/r/.local/share/ModrinthApp",
        "Modrinth App: /home/r/.var/app/com.modrinth.ModrinthApp/data/ModrinthApp",
        "ATLauncher: /home/r/.local/share/atlauncher",
        "GDLauncher: /home/r/.local/share/gdlauncher_carbon",
        "GDLauncher: /home/r/.config/gdlauncher_next",
        "Dawn Client: /home/r/.dawn",
        "the CurseForge app: /home/r/Documents/curseforge/minecraft/Install",
    ] {
        assert!(got.iter().any(|g| g == expected), "{expected} in {got:#?}");
    }
    assert!(got[0].starts_with("the official launcher"));
    let mac = Folders {
        home: "/Users/r".into(),
        data: "/Users/r/Library/Application Support".into(),
        config: "/Users/r/Library/Application Support".into(),
    };
    let got = folders(Os::MacOs, &mac);
    assert_eq!(
        got[0],
        "the official launcher: /Users/r/Library/Application Support/minecraft"
    );
    assert!(
        got.contains(&"Prism Launcher: /Users/r/Library/Application Support/PrismLauncher".into())
    );
    assert!(got.contains(&"Dawn Client: /Users/r/Library/Application Support/.dawn".into()));
    assert!(
        got.contains(&"the CurseForge app: /Users/r/Documents/curseforge/minecraft/Install".into())
    );
    let windows = Folders {
        home: "C:/Users/r".into(),
        data: "C:/Users/r/AppData/Roaming".into(),
        config: "C:/Users/r/AppData/Roaming".into(),
    };
    let got = folders(Os::Windows, &windows);
    assert_eq!(
        got[0],
        "the official launcher: C:/Users/r/AppData/Roaming/.minecraft"
    );
    assert!(got.contains(&"ATLauncher: C:/Users/r/AppData/Roaming/ATLauncher".into()));
    assert!(got.contains(&"Dawn Client: C:/Users/r/AppData/Roaming/.dawn".into()));
    assert!(got.contains(&"the CurseForge app: C:/Users/r/curseforge/minecraft/Install".into()));
}

/// An official launcher download that stopped after the client jar (a player's 26.3 lacked
/// azure-json): the folder isn't chosen while another one has every library, and with none, the
/// library is named for the Mojang download to stand in.
#[test]
fn a_folder_missing_a_library_is_passed_over() {
    // A made-up version file listing one library, the fixtures' `org/lib/1/lib-1.jar`.
    let manifest = format!(
        r#"{{"id": "26.3", "libraries": [{{"name": "org.lib:lib:1",
        "downloads": {{"artifact": {{"path": "org/lib/1/lib-1.jar", "sha1": "{}", "size": 3}}}}}}]}}"#,
        sha1_hex(b"lib")
    );
    let manifest = manifest.as_bytes();
    let pins = Pins::read(&serde_json::json!({ "minecraft": {
        "version": "26.3",
        "client_sha1": sha1_hex(CLIENT),
        "manifest_sha1": sha1_hex(manifest),
    }}))
    .unwrap();
    let s = Scratch::new("incomplete");
    let partial = s.0.join(".minecraft");
    s.write(".minecraft/versions/26.3/26.3.jar", CLIENT);
    s.write(".minecraft/versions/26.3/26.3.json", manifest);
    let whole = s.launcher("minecraft", "", "versions/26.3/26.3.jar");
    s.write("minecraft/versions/26.3/26.3.json", manifest);
    let mojang = Mojang::new(b"");
    let imported = s.0.join("version/.local/minecraft/26.3");
    let pick = |known: &[(&'static str, PathBuf)], whole: bool| {
        let linked = s.0.join("linked");
        resolve(
            &partial,
            &pins,
            known,
            &linked,
            whole.then_some(imported.as_path()),
            &|u| mojang.fetch(u),
            &|_| {},
        )
        .unwrap()
    };

    let known = [("Horizon's own download", whole.clone())];
    assert_eq!(pick(&known, true), Resolved::Folder(whole));
    match pick(&[], true) {
        Resolved::NotFound(checked, missing) => {
            assert_eq!(missing.as_deref(), Some("lib-1.jar"));
            assert_eq!(checked[0].0, partial);
            assert!(checked[0].1.contains("lib-1.jar is missing"), "{checked:?}");
            assert_eq!(
                incomplete("26.3", "lib-1.jar"),
                "Your Minecraft 26.3 files are incomplete (lib-1.jar is missing)."
            );
        }
        other => panic!("{other:?}"),
    }
    // Reused game files need only the assets: the folder is still used for them.
    assert_eq!(pick(&[], false), Resolved::Folder(partial.clone()));

    // A copy the version's import already holds is no reason to pass the folder over, but only
    // a checksum-valid one: Prepare keeps that copy and prepares offline.
    let kept = "version/.local/minecraft/26.3/libraries/client/org/lib/1/lib-1.jar";
    s.write(kept, b"not the library");
    assert!(matches!(pick(&[], true), Resolved::NotFound(..)));
    s.write(kept, b"lib");
    assert_eq!(pick(&[], true), Resolved::Folder(partial.clone()));
    assert!(mojang.urls.lock().unwrap().is_empty());
}

const FREETYPE: &[u8] = b"lwjgl-freetype 3.4.3";
const FREETYPE_PATH: &str = "org/lwjgl/lwjgl-freetype/3.4.3/lwjgl-freetype-3.4.3.jar";

/// A made-up 26.3 version file listing the fixtures' `org/lib/1/lib-1.jar` and lwjgl-freetype,
/// each with its URL, and the pins for it.
fn freetype_manifest() -> (Vec<u8>, Pins) {
    let manifest = format!(
        r#"{{"id": "26.3", "libraries": [
        {{"name": "org.lib:lib:1", "downloads": {{"artifact": {{"path": "org/lib/1/lib-1.jar",
            "sha1": "{}", "size": 3, "url": "https://libraries.minecraft.net/org/lib/1/lib-1.jar"}}}}}},
        {{"name": "org.lwjgl:lwjgl-freetype:3.4.3", "downloads": {{"artifact": {{"path": "{FREETYPE_PATH}",
            "sha1": "{}", "size": {}, "url": "{}"}}}}}}]}}"#,
        sha1_hex(b"lib"),
        sha1_hex(FREETYPE),
        FREETYPE.len(),
        freetype_url()
    );
    let pins = Pins::read(&serde_json::json!({ "minecraft": {
        "version": "26.3",
        "client_sha1": sha1_hex(CLIENT),
        "manifest_sha1": sha1_hex(manifest.as_bytes()),
    }}))
    .unwrap();
    (manifest.into_bytes(), pins)
}

fn freetype_url() -> String {
    format!("https://libraries.minecraft.net/{FREETYPE_PATH}")
}

/// A Prism Launcher root with the client jar, the fixtures' library and the Mojang-patched
/// lwjgl-freetype (`3.4.3-mojang-2.15.0.3`) Prism keeps instead of 26.3's.
fn prism_with_patched_freetype(s: &Scratch) -> PathBuf {
    let jar = "libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar";
    let dir = s.launcher("PrismLauncher", "", jar);
    s.write(
        "PrismLauncher/meta/net.minecraft/26.3.json",
        br#"{"mainJar": {"name": "com.mojang:minecraft:26.3:client"}}"#,
    );
    s.write(
        "PrismLauncher/libraries/org/lwjgl/lwjgl-freetype/3.4.3-mojang-2.15.0.3/lwjgl-freetype-3.4.3-mojang-2.15.0.3.jar",
        b"patched",
    );
    dir
}

/// Prepare's own library import over the linked folder, as it runs after `resolve`.
fn import_libraries(
    linked: &Path,
    manifest: &[u8],
    imported: &Path,
) -> Result<Vec<PathBuf>, String> {
    use horizon_platform::prepare::{artifacts, pyjson};
    let manifest = pyjson::loads(std::str::from_utf8(manifest).unwrap())?;
    artifacts::import_client_libraries(&linked.join("libraries"), &manifest, imported, "", &|_| {})
}

/// Prism Launcher keeps a Mojang-patched lwjgl-freetype (`3.4.3-mojang-2.15.0.3`), never the jar
/// 26.3's version file lists (#21403). Preparing from it fetches just that library from the
/// version file's URL, checked against its sha1, into the version's import, whether Prism lacks
/// it or has other bytes at its path, and leaves Prism's folder as it was; Prepare's import then
/// takes it. Offline, the folder is still linked and nothing is written: Prepare then names the
/// missing library.
#[test]
fn a_library_a_linked_folder_lacks_or_patched_is_downloaded() {
    let official = FREETYPE_PATH;
    let url = freetype_url();
    let (manifest, pins) = freetype_manifest();
    let manifest = manifest.as_slice();
    let version_file = format!(
        "https://piston-meta.mojang.com/v1/packages/{}/26.3.json",
        sha1_hex(manifest)
    );
    for (name, at_its_path, online) in [
        ("lacks", false, true),
        ("patched", true, true),
        ("offline", false, false),
    ] {
        let s = Scratch::new(&format!("linked-library-{name}"));
        let dir = prism_with_patched_freetype(&s);
        if at_its_path {
            s.write(&format!("PrismLauncher/libraries/{official}"), b"patched");
        }
        let linked = s.0.join("linked");
        let imported = s.0.join("version/.local/minecraft/26.3");
        let urls = Mutex::new(Vec::new());
        let fetch = |u: &str| -> Result<Vec<u8>, String> {
            urls.lock().unwrap().push(u.to_string());
            if u == version_file {
                Ok(manifest.to_vec())
            } else if u == url && online {
                Ok(FREETYPE.to_vec())
            } else {
                Err("offline".into())
            }
        };
        let resolved =
            resolve(&dir, &pins, &[], &linked, Some(&imported), &fetch, &|_| {}).unwrap();
        assert_eq!(resolved, Resolved::Folder(linked.clone()), "{name}");
        assert_eq!(
            *urls.lock().unwrap(),
            [version_file.clone(), url.clone()],
            "{name}"
        );
        let copy = imported.join("libraries/client").join(official);
        let missing = horizon_platform::prepare::artifacts::missing_library(
            &linked.join("libraries"),
            &linked.join("versions/26.3/26.3.json"),
            Some(&imported),
        );
        if online {
            assert_eq!(fs::read(&copy).unwrap(), FREETYPE, "{name}");
            assert_eq!(missing, None, "{name}");
        } else {
            assert!(!copy.exists(), "{name}");
            assert!(missing.is_some(), "{name}");
        }
        // Prism's own folder is the player's: nothing is written into it.
        let theirs = dir.join("libraries").join(official);
        if at_its_path {
            assert_eq!(fs::read(&theirs).unwrap(), b"patched", "{name}");
        } else {
            assert!(!theirs.exists(), "{name}");
        }
        assert!(
            !imported.join("libraries/client/org/lib").exists(),
            "{name}"
        );
        // Prepare's import takes the downloaded copy, even past Prism's corrupt jar at its path.
        let import = import_libraries(&linked, manifest, &imported);
        if online {
            assert!(import.unwrap().contains(&copy), "{name}");
            assert_eq!(fs::read(&copy).unwrap(), FREETYPE, "{name}");
        } else {
            assert!(import.unwrap_err().starts_with("Missing "), "{name}");
        }
    }
}

/// A Prism Launcher root that keeps the pinned version file itself but lacks a library it lists
/// is no complete folder, so one that is wins; with none, it is still linked and the library
/// downloaded, never passed over for a download of the whole game (#21403).
#[test]
fn a_pinned_linked_folder_missing_a_library_is_the_fallback() {
    let (manifest, pins) = freetype_manifest();
    let s = Scratch::new("linked-fallback");
    let dir = prism_with_patched_freetype(&s);
    s.write("PrismLauncher/versions/26.3/26.3.json", &manifest);
    let complete = s.launcher("minecraft", "", "versions/26.3/26.3.jar");
    s.write("minecraft/versions/26.3/26.3.json", &manifest);
    s.write(&format!("minecraft/libraries/{FREETYPE_PATH}"), FREETYPE);
    let linked = s.0.join("linked");
    let imported = s.0.join("version/.local/minecraft/26.3");
    let urls = Mutex::new(Vec::new());
    let fetch = |u: &str| -> Result<Vec<u8>, String> {
        urls.lock().unwrap().push(u.to_string());
        if u == freetype_url() {
            Ok(FREETYPE.to_vec())
        } else {
            Err("offline".into())
        }
    };
    let resolve_with = |known: &[(&'static str, PathBuf)]| {
        resolve(
            &dir,
            &pins,
            known,
            &linked,
            Some(&imported),
            &fetch,
            &|_| {},
        )
        .unwrap()
    };
    let known = [("Horizon's own download", complete.clone())];
    assert_eq!(resolve_with(&known), Resolved::Folder(complete));
    assert!(urls.lock().unwrap().is_empty());
    assert_eq!(resolve_with(&[]), Resolved::Folder(linked.clone()));
    assert_eq!(*urls.lock().unwrap(), [freetype_url()]);
    let copy = imported.join("libraries/client").join(FREETYPE_PATH);
    assert!(import_libraries(&linked, &manifest, &imported)
        .unwrap()
        .contains(&copy));
}

/// The download plan comes only from a version file that is the pinned one: a file swapped in
/// the linked folder after it was checked names URLs and checksums Horizon never fetches.
#[test]
fn libraries_are_downloaded_only_for_the_pinned_version_file() {
    let (manifest, pins) = freetype_manifest();
    let swapped = String::from_utf8(manifest)
        .unwrap()
        .replace("\"id\": \"26.3\"", "\"id\": \"swapped\"");
    let s = Scratch::new("linked-swapped");
    let linked = s.0.join("linked");
    s.write("linked/versions/26.3/26.3.json", swapped.as_bytes());
    s.write("linked/libraries/org/lib/1/lib-1.jar", b"lib");
    let imported = s.0.join("imported");
    let urls = Mutex::new(Vec::new());
    let fetch = |u: &str| -> Result<Vec<u8>, String> {
        urls.lock().unwrap().push(u.to_string());
        Ok(FREETYPE.to_vec())
    };
    download_libraries(&linked, &pins, &imported, &fetch, &|_| {});
    assert!(urls.lock().unwrap().is_empty());
    assert!(!imported.exists());
}

/// Two preparations of one version can download the same file at once: neither truncates nor
/// renames the other's unfinished file.
#[test]
fn a_download_never_takes_over_another_ones_partial_file() {
    let s = Scratch::new("partial");
    let other = s.write("lib.jar.partial", b"another download");
    write_file(&s.0.join("lib.jar"), b"jar").unwrap();
    assert_eq!(fs::read(s.0.join("lib.jar")).unwrap(), b"jar");
    assert_eq!(fs::read(&other).unwrap(), b"another download");
    assert_eq!(fs::read_dir(&s.0).unwrap().count(), 2);
}

/// A partial file already at a write's own name (another preparation's, or one a killed write
/// left) is skipped, never truncated; a write whose rename fails leaves the target as it was and
/// no partial file behind.
#[test]
fn a_partial_name_in_use_is_skipped_and_a_failed_rename_cleans_up() {
    let s = Scratch::new("partial-names");
    let pid = std::process::id();
    let taken: Vec<PathBuf> = (0..2)
        .map(|n| s.write(&format!(".lib.jar.partial-{pid}-{n}"), b"in use"))
        .collect();
    let writes = std::sync::atomic::AtomicUsize::new(0);
    write_file_with(&s.0.join("lib.jar"), b"jar", &writes).unwrap();
    assert_eq!(fs::read(s.0.join("lib.jar")).unwrap(), b"jar");
    for file in &taken {
        assert_eq!(fs::read(file).unwrap(), b"in use");
    }
    assert_eq!(fs::read_dir(&s.0).unwrap().count(), 3);

    // A folder where the file goes: the rename fails.
    let target = s.0.join("dir.jar");
    s.write("dir.jar/kept", b"kept");
    assert!(write_file(&target, b"jar").is_err());
    assert_eq!(fs::read(target.join("kept")).unwrap(), b"kept");
    assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&s.0).unwrap().count(), 4);
}

#[test]
fn curseforge_root_and_instances_folder_are_resolved() {
    let s = Scratch::new("curseforge-tree");
    let jar = "versions/26.3/26.3.jar";
    let install = s.launcher("curseforge/minecraft", "Install", jar);
    let instance = install.join("Instances/All the Mods");
    fs::create_dir_all(&instance).unwrap();

    for chosen in [install.clone(), instance] {
        let linked = s.0.join("linked");
        let got = resolve_with(&chosen, &[], &linked, &Mojang::new(MANIFEST)).unwrap();
        assert_eq!(got, linked);
        assert_linked(&linked, &install.join("Install"), jar);
    }

    let s_missing = Scratch::new("curseforge-missing");
    let missing_root = s_missing.0.join("curseforge/minecraft/Instances/EmptyPack");
    fs::create_dir_all(&missing_root).unwrap();
    let error = resolve_with(
        &missing_root,
        &[],
        &s_missing.0.join("linked"),
        &Mojang::new(MANIFEST),
    )
    .unwrap_err();
    assert!(
        error.contains("Launch the 26.3 instance once in the CurseForge app"),
        "{error}"
    );
}

#[test]
fn atlauncher_local_version_json_is_accepted_without_network() {
    let s = Scratch::new("atlauncher-manifest");
    let jar = "libraries/net/minecraft/client/26.3/client-26.3.jar";
    let dir = s.launcher("ATLauncher", "", jar);
    s.write("ATLauncher/configs/json/minecraft/26.3.json", MANIFEST);
    let linked = s.0.join("linked");
    let mojang = Mojang::new(MANIFEST);
    let got = resolve_with(&dir, &[], &linked, &mojang).unwrap();
    assert_eq!(got, linked);
    assert!(mojang.urls.lock().unwrap().is_empty());
    assert_linked(&linked, &dir, jar);
}
