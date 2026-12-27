//! GLSL 4.60 section 4.1.8 permits precision qualifiers on structure members.
//! Synthetic, asset-free cases for the PrecisionQualifier diagnostic in #27774.

fn source(qualifier: &str) -> String {
    format!(
        "#version 450\nlayout(location = 0) out vec4 color;\n\
         struct Sample {{ {qualifier}float value; float plain; }};\n\
         void main() {{ Sample s = Sample(0.25, 0.5); color = vec4(s.value, s.plain, 0.0, 1.0); }}\n"
    )
}

fn parse(source: &str) -> Result<naga::Module, naga::front::glsl::ParseErrors> {
    naga::front::glsl::Frontend::default().parse(
        &naga::front::glsl::Options::from(naga::ShaderStage::Fragment),
        source,
    )
}

fn validates(qualifier: &str) {
    let source = source(qualifier);
    let module = parse(&source).unwrap_or_else(|e| panic!("{source}\n{e:?}"));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{source}\n{e:?}"));
    let sample = module
        .types
        .iter()
        .find_map(|(_, ty)| (ty.name.as_deref() == Some("Sample")).then_some(ty))
        .expect("the declared structure");
    let naga::TypeInner::Struct { members, span } = &sample.inner else {
        panic!("Sample must stay a structure");
    };
    assert_eq!(*span, 8, "{source}");
    assert_eq!(members.len(), 2, "{source}");
    for (member, (name, offset)) in members.iter().zip([("value", 0), ("plain", 4)]) {
        assert_eq!(member.name.as_deref(), Some(name), "{source}");
        assert_eq!(member.offset, offset, "{source}");
        assert_eq!(
            module.types[member.ty].inner,
            naga::TypeInner::Scalar(naga::Scalar {
                kind: naga::ScalarKind::Float,
                width: 4,
            }),
            "{source}"
        );
    }
}

#[test]
fn an_unqualified_structure_member_is_valid() {
    validates("");
}

#[test]
fn a_highp_structure_member_is_valid() {
    validates("highp ");
}

#[test]
fn a_mediump_structure_member_is_valid() {
    validates("mediump ");
}

#[test]
fn a_lowp_structure_member_is_valid() {
    validates("lowp ");
}

#[test]
fn duplicate_precision_and_other_structure_member_qualifiers_are_invalid() {
    for qualifier in [
        "highp mediump ",
        "highp highp ",
        "const ",
        "in ",
        "mediump const ",
    ] {
        let source = source(qualifier);
        assert!(parse(&source).is_err(), "{source}");
    }
}
