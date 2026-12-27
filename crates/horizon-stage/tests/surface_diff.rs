//! `horizon-stage surface-diff` end to end: exit codes, notes and the gate, on two small
//! surfaces written here.
use mod_surface::boundary::{Boundary, Call, SCHEMA as BOUNDARY_SCHEMA};
use mod_surface::{
    Behaviour, BehaviourContract, Field, FieldContract, Function, FunctionContract, Method,
    MethodContract, Role, Side, Surface, Trait, TraitContract, Type, TypeContract, TypeKind,
};
use std::path::Path;
use std::process::Output;

fn function(path: &str) -> Function {
    Function::new(
        format!("fn:{path}"),
        "",
        FunctionContract {
            signature: format!("fn {path}()"),
            impl_generics: String::new(),
            wasm: true,
            refs: vec![],
        },
    )
}

fn surface(functions: &[&str]) -> Surface {
    let functions = functions.iter().map(|f| function(f)).collect();
    Surface::new(
        vec![],
        vec![],
        vec![],
        functions,
        vec![],
        vec![],
        vec![],
        vec![],
    )
}

fn hook_methods_surface(signature: &str) -> Surface {
    let methods = ["living_breathe", "server_list_ping"]
        .into_iter()
        .map(|name| {
            Method::new(
                format!("method:Hooks::{name}"),
                "",
                MethodContract {
                    signature: format!("fn {name}({signature})"),
                    required: false,
                    wasm: true,
                    refs: vec![],
                },
            )
        })
        .collect();
    Surface::new(
        vec![],
        vec![Trait::new(
            "trait:Hooks",
            "",
            TraitContract {
                role: Role::Call,
                side: Side::Server,
                generics: String::new(),
                bounds: vec![],
                required: vec![],
                refs: vec![],
            },
            methods,
            vec![],
        )],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    )
}

fn hook_methods_boundary(signature: &str) -> Boundary {
    Boundary {
        schema: BOUNDARY_SCHEMA,
        core: "core".into(),
        core_owned: vec![],
        calls: ["living_breathe", "server_list_ping"]
            .into_iter()
            .map(|name| Call {
                key: format!("Hooks::{name}"),
                signature: format!("{name}-{signature}"),
                narrower: vec![],
                codecs: None,
                export: false,
                owned: vec![],
            })
            .collect(),
        wrappers: Default::default(),
        loads: None,
        revision: None,
    }
}

/// A folder with `old.json` (fn:spawn, fn:keep) and `new.json` (fn:keep, fn:summon): one
/// breaking removal and one addition.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("old.json"),
        surface(&["spawn", "keep"]).to_json(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("new.json"),
        surface(&["keep", "summon"]).to_json(),
    )
    .unwrap();
    dir
}

fn note(dir: &Path, folder: &str, name: &str, text: &str) {
    let notes = dir.join(folder);
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join(name), text).unwrap();
}

fn run(dir: &Path, extra: &[&str]) -> (i32, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = std::process::Command::new(env!("CARGO_BIN_EXE_horizon-stage"))
        .current_dir(dir)
        .args(["surface-diff", "old.json", "new.json"])
        .args(extra)
        .output()
        .unwrap();
    (
        status.code().expect("exited, not killed"),
        String::from_utf8(stdout).unwrap(),
        String::from_utf8(stderr).unwrap(),
    )
}

#[test]
#[ignore = "daily"]
fn without_the_gate_a_break_reports_and_passes() {
    let dir = folder();
    let (code, out, _) = run(dir.path(), &["--notes", "changes", "--base-notes", "base"]);
    assert_eq!(code, 0);
    assert!(out.starts_with(
        "Surface: breaking (1 breaking, 0 conditional, 1 additive; 1 breaking without a note)"
    ));
    assert!(out.find("- fn:spawn (removed)") < out.find("- fn:summon (added)"));
}

#[test]
#[ignore = "daily"]
fn the_gate_fails_an_undeclared_break_and_passes_a_declared_one() {
    let dir = folder();
    let (code, _, err) = run(dir.path(), &["--gate"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("breaking change without a change note: fn:spawn"),
        "{err}"
    );
    note(
        dir.path(),
        "changes",
        "rename.toml",
        "ids = [\"fn:spawn\", \"fn:summon\"]\nwhy = \"Spawn reads as eggs.\"\nmigrate = \"Call `summon`.\"\n",
    );
    let (code, out, err) = run(
        dir.path(),
        &["--gate", "--notes", "changes", "--base-notes", "base"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("    why (rename.toml): Spawn reads as eggs.\n    migrate: Call `summon`.\n")
    );
}

#[test]
#[ignore = "daily"]
fn a_removed_behaviour_fails_the_gate_without_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let behaviour = Behaviour::new(
        "behaviour:pool_merging",
        "",
        vec!["a.rs::t".into()],
        BehaviourContract { version: 1 },
    );
    std::fs::write(
        dir.path().join("old.json"),
        surface(&[]).with_behaviours(vec![behaviour]).to_json(),
    )
    .unwrap();
    std::fs::write(dir.path().join("new.json"), surface(&[]).to_json()).unwrap();
    let (code, _, err) = run(dir.path(), &["--gate"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("breaking change without a change note: behaviour:pool_merging"),
        "{err}"
    );
    note(
        dir.path(),
        "changes",
        "pool-merging.toml",
        "ids = [\"behaviour:pool_merging\"]\nwhy = \"Additions are no longer merged.\"\n",
    );
    let (code, _, err) = run(
        dir.path(),
        &["--gate", "--notes", "changes", "--base-notes", "base"],
    );
    assert_eq!(code, 0, "{err}");
}

#[test]
#[ignore = "daily"]
fn a_new_note_naming_an_unchanged_id_fails_and_an_old_or_edited_one_is_ignored() {
    let dir = folder();
    let stale = "ids = [\"fn:keep\"]\nwhy = \"Nothing.\"\n";
    note(dir.path(), "changes", "stale.toml", stale);
    let (code, _, err) = run(dir.path(), &["--notes", "changes", "--base-notes", "base"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("change note stale.toml names fn:keep, which did not change"),
        "{err}"
    );
    // Compared with the previous SDK, a change taken back since then leaves its note with nothing
    // to name: said, and no failure. The gate still wants a note for a real break.
    let since_sdk = ["--notes", "changes", "--base-notes", "base", "--since-sdk"];
    let (code, _, err) = run(dir.path(), &since_sdk);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("change note stale.toml names fn:keep, which did not change"));
    let (code, _, err) = run(dir.path(), &[&since_sdk[..], &["--gate"]].concat());
    assert_eq!(code, 1);
    assert!(
        err.contains("breaking change without a change note: fn:spawn"),
        "{err}"
    );
    // The same file in the base tree: an earlier change's note, neither checked nor attached.
    note(dir.path(), "base", "stale.toml", stale);
    let (code, out, err) = run(dir.path(), &["--notes", "changes", "--base-notes", "base"]);
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("Nothing."));
    // Edited since the base: still an earlier change's note, so editing it never fails.
    note(
        dir.path(),
        "changes",
        "stale.toml",
        "ids = [\"fn:keep\"]\nwhy = \"Edited.\"\n",
    );
    let (code, ..) = run(dir.path(), &["--notes", "changes", "--base-notes", "base"]);
    assert_eq!(code, 0);
    // Notes without the base's notes cannot tell new from old.
    let (code, _, err) = run(dir.path(), &["--notes", "changes"]);
    assert_eq!(code, 2);
    assert!(err.contains("--notes needs --base-notes"), "{err}");
}

/// A struct mods can write as a literal, with `fields`.
fn literal(fields: &[&str]) -> Surface {
    let field = |name: &&str| {
        let contract = FieldContract {
            ty: "u32".into(),
            refs: vec![],
        };
        Field::new(format!("type:Screen.{name}"), "", contract)
    };
    let contract = TypeContract {
        kind: TypeKind::Struct,
        generics: String::new(),
        wire: false,
        wire_form: None,
        constructible: true,
        non_exhaustive: false,
        target: None,
        members: vec![],
        refs: vec![],
    };
    let fields = fields.iter().map(field).collect();
    let ty = Type::new("type:Screen", "", None, contract, fields, vec![]);
    Surface::new(
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![ty],
        vec![],
        vec![],
    )
}

fn actuallyadditions_transition_surface(
    use_animation_host: &str,
    slots_type: &str,
    container_facing: bool,
    has_screen_slot: bool,
) -> Surface {
    let field = |type_name: &str, name: &str, ty: &str| {
        Field::new(
            format!("type:{type_name}.{name}"),
            "",
            FieldContract {
                ty: ty.into(),
                refs: vec![],
            },
        )
    };
    let type_contract = || TypeContract {
        kind: TypeKind::Struct,
        generics: String::new(),
        wire: false,
        wire_form: None,
        constructible: true,
        non_exhaustive: false,
        target: None,
        members: vec![],
        refs: vec![],
    };
    let record = |name: &str, fields: Vec<Field>| {
        Type::new(
            format!("type:{name}"),
            "",
            None,
            type_contract(),
            fields,
            vec![],
        )
    };
    let mut types = vec![
        record(
            "ModContainer",
            if container_facing {
                vec![field("ModContainer", "facing", "Option<String>")]
            } else {
                vec![]
            },
        ),
        record(
            "ModEnergyBuffer",
            if container_facing {
                vec![field("ModEnergyBuffer", "facing", "Option<String>")]
            } else {
                vec![]
            },
        ),
        record("Screen", vec![field("Screen", "slots", slots_type)]),
    ];
    if has_screen_slot {
        types.push(record(
            "ScreenSlot",
            vec![field("ScreenSlot", "position", "[f32; 2]")],
        ));
    }
    let item_part = Trait::new(
        "trait:ItemPart",
        "",
        TraitContract {
            role: Role::Implement,
            side: Side::Both,
            generics: String::new(),
            bounds: vec![],
            required: vec![],
            refs: vec![],
        },
        vec![Method::new(
            "method:ItemPart::use_animation",
            "",
            MethodContract {
                signature: format!(
                    "fn use_animation(&self, _: &dyn {use_animation_host}, _: &mut UseAnimationEvent<'_>)"
                ),
                required: false,
                wasm: true,
                refs: vec![],
            },
        )],
        vec![],
    );
    Surface::new(
        vec![],
        vec![item_part],
        vec![],
        vec![],
        vec![],
        types,
        vec![],
        vec![],
    )
}

#[test]
#[ignore = "daily"]
fn published_sdk_breaks_are_caught_for_actuallyadditions_transitions() {
    let dir = tempfile::tempdir().unwrap();
    let published =
        actuallyadditions_transition_surface("Host", "Vec<Option<ScreenSlot>>", true, true);
    let current =
        actuallyadditions_transition_surface("ClientHost", "Vec<Option<[f32; 2]>>", false, false);
    for (file, surface) in [
        ("published.json", &published),
        ("old.json", &published),
        ("new.json", &current),
    ] {
        std::fs::write(dir.path().join(file), surface.to_json()).unwrap();
    }
    note(
        dir.path(),
        "changes",
        "actuallyadditions.toml",
        "ids = [\"method:ItemPart::use_animation\", \"type:ModContainer.facing\", \"type:ModEnergyBuffer.facing\", \"type:Screen.slots\", \"type:ScreenSlot\"]\nwhy = \"The compatibility transition restores the older source forms.\"\nmigrate = \"Use the restored source forms or the new compatibility names.\"\n",
    );
    let without_published = ["--gate", "--notes", "changes", "--base-notes", "base"];
    let (code, out, err) = run(dir.path(), &without_published);
    assert_eq!(code, 0, "{out}\n{err}");

    let with_published = [
        &without_published[..],
        &["--published", "sdk-c666", "published.json"][..],
    ]
    .concat();
    let (code, _, err) = run(dir.path(), &with_published);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("Published mods use the items above"), "{err}");
    for id in [
        "method:ItemPart::use_animation",
        "type:ModContainer.facing",
        "type:ModEnergyBuffer.facing",
        "type:Screen.slots",
        "type:ScreenSlot",
    ] {
        assert!(err.contains(id), "{id} missing from {err}");
    }
}

#[test]
#[ignore = "daily"]
fn a_field_added_to_a_published_literal_fails_the_gate_unless_allowed() {
    let dir = tempfile::tempdir().unwrap();
    for (file, fields) in [
        ("sdk.json", &["width"][..]),
        ("old.json", &["width"]),
        ("new.json", &["width", "tip"]),
    ] {
        std::fs::write(dir.path().join(file), literal(fields).to_json()).unwrap();
    }
    let gate = ["--gate", "--historical", "sdk.json"];
    let (code, _, err) = run(dir.path(), &gate);
    assert_eq!(code, 1);
    assert!(err.contains("type:Screen.tip is new"), "{err}");
    assert!(err.contains("docs/design/mod-api/struct-kinds.md"), "{err}");
    let allow = [&gate[..], &["--allow-shape", "type:Screen.tip"]].concat();
    let (code, _, err) = run(dir.path(), &allow);
    assert_eq!(code, 0, "{err}");
}

#[test]
#[ignore = "daily"]
fn what_a_published_sdk_has_stays_unless_a_note_says_why_not() {
    let dir = tempfile::tempdir().unwrap();
    // `spawn` left the API before this change, and `summon` is in no SDK yet.
    for (file, functions) in [
        ("first.json", &["give", "spawn"][..]),
        ("last.json", &["give", "heal"]),
        ("old.json", &["give", "heal", "summon"]),
        ("new.json", &["heal"]),
    ] {
        std::fs::write(dir.path().join(file), surface(functions).to_json()).unwrap();
    }
    let gate = [
        &["--gate", "--notes", "changes", "--base-notes", "base"][..],
        &["--published", "aaaa", "first.json"],
        &["--published", "bbbb", "last.json"],
    ]
    .concat();
    let text = "ids = [\"fn:give\", \"fn:summon\"]\nwhy = \"Gone.\"\n";
    note(dir.path(), "changes", "gone.toml", text);
    let (code, _, err) = run(dir.path(), &gate);
    assert_eq!(code, 1);
    let mut lines = err.lines();
    assert_eq!(
        lines.next(),
        Some("fn:give: is gone (published SDK aaaa, bbbb)")
    );
    assert!(lines.next().unwrap().contains("Keep the old form"), "{err}");
    assert_eq!(lines.next(), None);
    // The list for types mods write out doesn't excuse anything here.
    let allowed = [&gate[..], &["--allow-shape", "fn:give"]].concat();
    assert_eq!(run(dir.path(), &allowed).0, 1);
    let text = format!("{text}breaks_published = \"The game has no items now.\"\n");
    note(dir.path(), "changes", "gone.toml", &text);
    let (code, _, err) = run(dir.path(), &gate);
    assert_eq!(code, 0, "{err}");
}

#[test]
#[ignore = "daily"]
fn historical_notes_cover_changes_since_the_previous_sdk_but_real_orphans_fail() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("historical.json"),
        hook_methods_surface("old").to_json(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("old.json"),
        hook_methods_surface("new").to_json(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("new.json"),
        hook_methods_surface("new").to_json(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("historical-calls.json"),
        hook_methods_boundary("old").to_json(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("base-calls.json"),
        hook_methods_boundary("new").to_json(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("new-calls.json"),
        hook_methods_boundary("new").to_json(),
    )
    .unwrap();
    note(
        dir.path(),
        "changes",
        "living-breathe-air.toml",
        "ids = [\"method:Hooks::living_breathe\"]\nwhy = \"Air.\"\n",
    );
    note(
        dir.path(),
        "changes",
        "server-list-ping-address.toml",
        "ids = [\"method:Hooks::server_list_ping\"]\nwhy = \"Address.\"\n",
    );
    note(
        dir.path(),
        "changes",
        "orphan.toml",
        "ids = [\"method:Hooks::unrelated\"]\nwhy = \"Nothing.\"\n",
    );
    let args = [
        "--historical",
        "historical.json",
        "--historical-calls",
        "historical-calls.json",
        "--calls",
        "base-calls.json",
        "new-calls.json",
        "--notes",
        "changes",
        "--base-notes",
        "base",
    ];
    let (code, _, err) = run(dir.path(), &args);
    assert_eq!(code, 1);
    assert!(
        err.contains("change note orphan.toml names method:Hooks::unrelated"),
        "{err}"
    );
    assert!(!err.contains("living-breathe-air.toml"), "{err}");
    assert!(!err.contains("server-list-ping-address.toml"), "{err}");

    std::fs::remove_file(dir.path().join("changes/orphan.toml")).unwrap();
    let (code, _, err) = run(dir.path(), &args);
    assert_eq!(code, 0, "{err}");
}

#[test]
#[ignore = "daily"]
fn a_malformed_note_or_surface_is_refused_by_name() {
    let dir = folder();
    note(
        dir.path(),
        "changes",
        "bad.toml",
        "ids = [\"fn:spawn\"]\nwhy = \"x\"\nreason = \"y\"\n",
    );
    let (code, _, err) = run(dir.path(), &["--notes", "changes", "--base-notes", "base"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("change note bad.toml has the unknown key `reason`"),
        "{err}"
    );
    std::fs::write(dir.path().join("new.json"), "{\"schema\": 2, \"hooks\": [").unwrap();
    let (code, _, err) = run(dir.path(), &[]);
    assert_eq!(code, 2);
    assert!(
        err.contains("new.json: surface.json is not a valid surface"),
        "{err}"
    );
}

#[test]
#[ignore = "daily"]
fn the_json_report_is_written() {
    let dir = folder();
    let (code, ..) = run(dir.path(), &["--json", "diff.json"]);
    assert_eq!(code, 0);
    let diff: mod_surface::Diff =
        serde_json::from_slice(&std::fs::read(dir.path().join("diff.json")).unwrap()).unwrap();
    assert_eq!(diff.verdict, mod_surface::Verdict::Breaking);
    assert_eq!(diff.changes.len(), 2);
}
