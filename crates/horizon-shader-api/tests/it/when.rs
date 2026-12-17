//! `option = "<option>"`: conditional `[[post]]`, `[[before_world]]` and `[[resource]]` entries.
use horizon_shader_api::{MANIFEST, Manifest, Pack, check};

const HEAD: &str = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
const LAST: &str = "[[post]]\nfile = \"last.wgsl\"\n";
const POST: &str = "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n";
const COMPUTE: &str = "fn compute(input: ComputeInput) {}\n";
const OPTIONAL: &str =
    "[[options]]\nid = \"optional\"\nname = \"Optional\"\ntype = \"bool\"\ndefault = false\n";

#[test]
fn option_is_read_on_post_before_world_and_resource() {
    let manifest = format!(
        "{HEAD}[[resource]]\nname = \"hist\"\nformat = \"rgba16float\"\nscale = 1\nkeep = \"view\"\n\
         option = \"optional\"\n\
         [[before_world]]\nfile = \"prep.wgsl\"\ndispatch = \"pixels\"\nworkgroup = [8, 8, 1]\n\
         writes = [\"hist\"]\noption = \"optional\"\n\
         [[post]]\nfile = \"bloom.wgsl\"\noutput = \"bloom\"\nscale = 0.5\noption = \"optional\"\n\
         {LAST}{OPTIONAL}"
    );
    let m = Manifest::parse(&manifest).unwrap();
    assert_eq!(m.kept.resources[0].option.as_deref(), Some("optional"));
    assert_eq!(m.kept.before_world[0].option.as_deref(), Some("optional"));
    assert_eq!(m.post[0].option.as_deref(), Some("optional"));
    assert_eq!(m.post[1].option, None);
}

#[test]
fn option_must_name_a_declared_option() {
    let cases = [
        (
            "[[post]]\nfile = \"a.wgsl\"\noption = \"nope\"\n",
            "a.wgsl: option: `nope` is no option",
        ),
        (
            "[[before_world]]\nfile = \"w.wgsl\"\ndispatch = \"pixels\"\nworkgroup = [1, 1, 1]\n\
             option = \"nope\"\n",
            "w.wgsl: option: `nope` is no option",
        ),
        (
            "[[resource]]\nname = \"r\"\nformat = \"r32float\"\nsize = [4, 4]\nkeep = \"view\"\n\
             option = \"nope\"\n",
            "resource \"r\": option: `nope` is no option",
        ),
    ];
    for (body, needle) in cases {
        let e = Manifest::parse(&format!("{HEAD}{body}{LAST}")).unwrap_err();
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}

#[test]
fn option_is_refused_on_other_stages() {
    let e = Manifest::parse(&format!(
        "{HEAD}[material]\nfile = \"m.wgsl\"\noption = \"optional\"\n{OPTIONAL}"
    ))
    .unwrap_err();
    assert!(
        e.contains("`option` is a key of [[post]], [[before_world]] and [[resource]] only"),
        "{e:?}"
    );
}

#[test]
fn the_last_post_entry_cannot_be_conditional() {
    let e = Manifest::parse(&format!(
        "{HEAD}[[post]]\nfile = \"last.wgsl\"\noption = \"optional\"\n{OPTIONAL}"
    ))
    .unwrap_err();
    assert!(
        e.contains("the last [[post]] pass draws the picture: no `option`"),
        "{e:?}"
    );
}

#[test]
fn an_option_only_named_by_option_needs_no_override() {
    let manifest = format!(
        "{HEAD}\
         [[resource]]\nname = \"hist\"\nformat = \"rgba16float\"\nscale = 1\nkeep = \"view\"\n\
         option = \"optional\"\n\
         [[before_world]]\nfile = \"prep.wgsl\"\ndispatch = \"pixels\"\nworkgroup = [8, 8, 1]\n\
         reads = [\"hist_previous\"]\nwrites = [\"hist\"]\noption = \"optional\"\n\
         [[post]]\nfile = \"extra.wgsl\"\noption = \"optional\"\n\
         [[post]]\nfile = \"last.wgsl\"\n\
         {OPTIONAL}"
    );
    let files = [
        (MANIFEST, manifest),
        ("prep.wgsl", COMPUTE.to_owned()),
        ("extra.wgsl", POST.to_owned()),
        ("last.wgsl", POST.to_owned()),
    ]
    .into_iter()
    .map(|(n, t)| (n.to_owned(), t.into_bytes()))
    .collect();
    let pack = Pack::from_files(files).unwrap();
    check(&pack).unwrap();
}

#[test]
fn gated_resource_requires_the_same_pass_option() {
    let first = "[[resource]]\nname = \"hist\"\nformat = \"rgba16float\"\nsize = [4, 4]\nkeep = \"view\"\noption = \"optional\"\n";
    for access in [
        "reads = [\"hist\"]",
        "reads = [\"hist_previous\"]",
        "output = \"hist\"",
    ] {
        let pass = format!("[[post]]\nfile = \"first.wgsl\"\n{access}\n");
        for option in ["", "option = \"other\"\n"] {
            let other =
                "[[options]]\nid = \"other\"\nname = \"Other\"\ntype = \"bool\"\ndefault = true\n";
            let error = Manifest::parse(&format!(
                "{HEAD}{first}{pass}{option}{LAST}{OPTIONAL}{other}"
            ))
            .unwrap_err();
            assert!(
                error.contains("resource \"hist\" requires the pass to use option \"optional\""),
                "{error}"
            );
        }
    }
}
