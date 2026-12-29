use mod_api::{SnbtError, Tag, parse_snbt, to_snbt};

#[test]
fn snbt_values_need_no_host_or_item() {
    let tag = parse_snbt("\u{2003}{z:[I;2,-3],a:true}\u{3000}").unwrap();
    assert_eq!(
        tag,
        Tag::compound([("a", Tag::Byte(1)), ("z", Tag::IntArray(vec![2, -3]))])
    );
    assert_eq!(to_snbt(&tag), "{a:1b,z:[I;2,-3]}");
    assert_eq!(parse_snbt("-7L"), Ok(Tag::Long(-7)));
}

#[test]
fn a_second_value_is_an_error_at_its_first_byte() {
    let error: SnbtError = parse_snbt("'é'\u{2003}{}").unwrap_err();
    assert_eq!(error.key(), "argument.nbt.trailing");
    assert_eq!(error.cursor(), 7);
}

#[test]
fn builtin_calls_and_containers_share_the_limit_on_a_small_stack() {
    // The default stack of a standalone Windows executable is 1 MiB.
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let nested = |n| format!("{}1{}", "bool(".repeat(n), ")".repeat(n));
            let text = format!("{{flag:[{}]}}", nested(510));
            assert_eq!(to_snbt(&parse_snbt(&text).unwrap()), "{flag:[1b]}");
            let error = parse_snbt(&format!("{{flag:[{}]}}", nested(511))).unwrap_err();
            assert_eq!(error.key(), "arguments.nbtpath.too_deep");

            for (open, close) in [("[", "]"), ("{x:", "}")] {
                let containers = |n| format!("{}1{}", open.repeat(n), close.repeat(n));
                let text = containers(512);
                assert_eq!(to_snbt(&parse_snbt(&text).unwrap()), text);
                let error = parse_snbt(&containers(513)).unwrap_err();
                assert_eq!(error.key(), "arguments.nbtpath.too_deep");
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
