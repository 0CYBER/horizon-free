use super::*;
/// SnbtGrammar: a compound, list or typed array may end with one comma; a
/// comma alone or two in a row are errors.
#[test]
fn snbt_takes_one_trailing_comma() {
    let parse = |s: &str| parse_snbt(s).map(|(t, _)| t);
    assert_eq!(parse("{a:1b,}"), parse("{a:1b}"));
    assert_eq!(parse("[1, 2 ,]"), parse("[1,2]"));
    assert_eq!(parse("[I;1,2,]"), parse("[I;1,2]"));
    assert_eq!(parse("{a:[{},],}"), parse("{a:[{}]}"));
    for bad in ["{,}", "[,]", "[I;,]", "{a:1b,,}", "[1,,2]", "[1,,]"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}
/// `NbtIo.write` (`StringFallbackDataOutput`) writes a string too long for
/// modified UTF-8 empty and goes on (#5064); the network writer refuses
/// it. Vanilla 26.3's bytes for `{s: 32768 x U+0000}` (65536 encoded).
#[test]
fn the_disk_writer_empties_a_string_too_long_for_modified_utf8() {
    let long = Tag::String(JavaString(vec![0; 32768]));
    let root = NamedTag {
        name: "".into(),
        tag: Tag::compound([("s", long.clone())]),
    };
    assert_eq!(
        write_named(&root, Limits::saved()).unwrap(),
        [0x0a, 0, 0, 0x08, 0, 1, b's', 0, 0, 0]
    );
    assert!(write_network(&root.tag, Limits::saved()).is_err());
    // The rest of the tree is kept.
    let root = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("before", Tag::String("kept".into())),
            ("long", long),
            ("after", Tag::Int(7)),
        ]),
    };
    let bytes = write_named(&root, Limits::saved()).unwrap();
    let back = read_named(&bytes, Limits::saved()).unwrap().0.tag;
    assert_eq!(back.get("before"), Some(&Tag::String("kept".into())));
    assert_eq!(back.get("long"), Some(&Tag::String("".into())));
    assert_eq!(back.get("after"), Some(&Tag::Int(7)));
}
/// `NbtIo.readUnnamedTag` skips the root's name unread
/// (`StringTag.skipString`), so a name that isn't modified UTF-8 still
/// loads (#5064). Vanilla 26.3 reads these bytes the same way.
#[test]
fn a_root_name_that_is_not_modified_utf8_is_skipped() {
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let (root, used) = read_named(&hex("0a0002ffff00"), Limits::saved()).unwrap();
    assert_eq!((root.tag, used), (Tag::Compound(Compound::new()), 6));
    let (root, _) = read_named(&hex("0a0002ffff030001780000000700"), Limits::saved()).unwrap();
    assert_eq!(root.tag, Tag::compound([("x", Tag::Int(7))]));
    assert_eq!(
        read_named(&hex("0a00047465737400"), Limits::saved())
            .unwrap()
            .0
            .name,
        "test".into()
    );
    // A name cut short, or a key inside that isn't modified UTF-8, still fails.
    assert!(read_named(&hex("0a0009ff"), Limits::saved()).is_err());
    assert!(read_named(&hex("0a000003000278ff0000000700"), Limits::saved()).is_err());
}
#[test]
fn streamed_lists_reach_the_visitor_and_stay_empty_in_the_tree() {
    let list = |n: i32| Tag::List((0..n).map(Tag::Int).collect());
    let root = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("states", list(3)),
            ("inner", Tag::compound([("states", list(2))])),
            (
                "deep",
                Tag::compound([("inner", Tag::compound([("states", list(1))]))]),
            ),
            ("other", list(4)),
        ]),
    };
    let bytes = write_named(&root, Limits::default()).unwrap();
    let mut seen = Vec::new();
    let (read, used) = read_named_streaming(&bytes, Limits::default(), "states", &mut |l| {
        let mut values = vec![l.len() as i32];
        // Elements left unread are skipped.
        if let Some(Tag::Int(v)) = l.next_element()? {
            values.push(v);
        }
        seen.push(values);
        Ok(())
    })
    .unwrap();
    assert_eq!(used, bytes.len());
    // Compounds are written in key order: `inner` before `states`.
    assert_eq!(seen, [vec![2, 0], vec![3, 0]]);
    assert_eq!(read.tag.get("states"), Some(&Tag::List(Vec::new())));
    assert_eq!(
        read.tag.get("inner").unwrap().get("states"),
        Some(&Tag::List(Vec::new()))
    );
    // Only the root and its direct children stream.
    assert_eq!(read.tag.get("deep"), root.tag.get("deep"));
    assert_eq!(read.tag.get("other"), root.tag.get("other"));
    // A visitor's error stops the read.
    let failed = read_named_streaming(&bytes, Limits::default(), "states", &mut |l| {
        Err(l.error("refused"))
    });
    assert_eq!(failed.unwrap_err().reason, "refused");
}
#[test]
fn wire_node_budget_includes_mixed_list_wrappers() {
    let tag = Tag::List(vec![Tag::Int(1), Tag::Byte(2)]);
    let limits = Limits {
        max_nodes: 5,
        ..Limits::default()
    };
    let bytes = write_network(&tag, limits).unwrap();
    assert_eq!(read_network(&bytes, limits).unwrap().0, tag);
    let limits = Limits {
        max_nodes: 4,
        ..limits
    };
    assert!(write_network(&tag, limits).is_err());
    assert!(read_network(&bytes, limits).is_err());
}
#[test]
fn templates_read_past_the_default_node_cap() {
    // A big mod template (YUNG's monument start) holds more tags than the
    // default cap; vanilla reads templates with an unlimited accounter.
    let root = NamedTag {
        name: JavaString::default(),
        tag: Tag::compound([("blocks", Tag::List(vec![Tag::Byte(1); 1_000_001]))]),
    };
    let bytes = write_named(&root, Limits::templates()).unwrap();
    assert!(read_named(&bytes, Limits::default()).is_err());
    assert_eq!(read_named(&bytes, Limits::templates()).unwrap().0, root);
}
#[test]
fn a_saved_list_of_more_tags_than_the_cap_is_refused() {
    // `{a: [{}, {}, ...]}`: each empty compound is one byte of the file.
    let bytes = |count: usize| {
        let mut bytes = vec![10, 0, 0, 9, 0, 1, b'a', 10];
        bytes.extend_from_slice(&(count as u32).to_be_bytes());
        bytes.resize(bytes.len() + count + 1, 0);
        bytes
    };
    let error = read_named(&bytes(MAX_SAVED_NODES), Limits::saved()).unwrap_err();
    assert_eq!(error.reason, "node limit exceeded");
    let error = read_named(&bytes(MAX_TEMPLATE_NODES), Limits::templates()).unwrap_err();
    assert_eq!(error.reason, "node limit exceeded");
    // Chunks past the default node cap still load, on both saved caps.
    assert!(read_named(&bytes(1_000_001), Limits::saved()).is_ok());
    assert!(read_named(&bytes(MAX_SAVED_NODES + 1), Limits::templates()).is_ok());
    // A saved payload past the byte cap is refused even with few nodes.
    let big = Tag::ByteArray(vec![0; Limits::saved().max_bytes + 1]);
    let root = NamedTag {
        name: JavaString::default(),
        tag: Tag::compound([("data", big)]),
    };
    let error = write_named(&root, Limits::saved()).unwrap_err();
    assert_eq!(error.reason, "byte limit exceeded");
}
#[test]
fn depth_boundary_and_every_truncated_prefix() {
    let mut tag = Tag::Int(1);
    for _ in 0..512 {
        tag = Tag::List(vec![tag]);
    }
    let bytes = write_network(&tag, Limits::default()).unwrap();
    assert_eq!(read_network(&bytes, Limits::default()).unwrap().0, tag);
    tag = Tag::List(vec![tag]);
    assert!(write_network(&tag, Limits::default()).is_err());
    let deeper = write_network(
        &tag,
        Limits {
            max_depth: 513,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(read_network(&deeper, Limits::default()).is_err());
    let short = Tag::compound([(
        "list",
        Tag::List(vec![Tag::Long(42), Tag::ByteArray(vec![1, 2, 3])]),
    )]);
    let bytes = write_network(&short, Limits::default()).unwrap();
    for end in 0..bytes.len() {
        assert!(read_network(&bytes[..end], Limits::default()).is_err());
    }
}
#[test]
fn modified_utf_and_mixed_lists_preserve_java_values() {
    let tag = Tag::List(vec![
        Tag::Int(3),
        Tag::String(JavaString(vec![0, 0xd800, 0xdc00, 0xdfff])),
        Tag::compound([("", Tag::Int(9))]),
        Tag::compound([("x", Tag::Byte(1))]),
    ]);
    let data = write_network(&tag, Limits::default()).unwrap();
    assert_eq!(data[1], 10);
    assert_eq!(
        read_network(&data, Limits::default()).unwrap(),
        (tag, data.len())
    );
}
/// Modified UTF-8 one unit at a time, as `DataOutputStream.writeUTF` does.
fn utf_units(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    for &c in units {
        match c {
            1..=127 => out.push(c as u8),
            0..=2047 => out.extend([0xc0 | (c >> 6) as u8, 0x80 | (c & 63) as u8]),
            _ => out.extend([
                0xe0 | (c >> 12) as u8,
                0x80 | ((c >> 6) & 63) as u8,
                0x80 | (c & 63) as u8,
            ]),
        }
    }
    out
}
/// The one-byte strings read and written whole come out as the others:
/// ASCII, a zero unit (two bytes), units past ASCII, alone and mixed; and
/// a string one byte over the byte limit fails where it always failed.
#[test]
fn ascii_strings_read_and_write_as_every_other_string() {
    let strings: Vec<Vec<u16>> = vec![
        vec![],
        "minecraft:stone".encode_utf16().collect(),
        vec![0],
        vec![b'a'.into(), 0, b'b'.into()],
        vec![127, 128, 0x7ff, 0x800, 0xffff],
        "caf\u{e9}".encode_utf16().collect(),
        vec![0xd800, b'x'.into()],
        (0..3000).map(|i| 1 + (i % 127) as u16).collect(),
    ];
    for units in strings {
        let string = JavaString(units.clone());
        let encoded = utf_units(&units);
        assert_eq!(modified_utf8(&encoded), Some(string.clone()));
        let mut expected = vec![8, 0, 0];
        expected.extend((encoded.len() as u16).to_be_bytes());
        expected.extend(&encoded);
        let root = NamedTag {
            name: JavaString::default(),
            tag: Tag::String(string),
        };
        assert_eq!(write_named(&root, Limits::default()).unwrap(), expected);
        assert_eq!(read_named(&expected, Limits::default()).unwrap().0, root);
        // One byte short: the error is at the last write, a unit (or the
        // length of an empty string) that no longer fits.
        let last = units.last().map_or(2, |&c| utf_units(&[c]).len());
        let limits = Limits {
            max_bytes: expected.len() - 1,
            ..Limits::default()
        };
        let e = write_named(&root, limits).unwrap_err();
        assert_eq!(e.offset, expected.len() - last, "{units:?}");
    }
}
#[test]
fn writer_depth_counts_the_synthetic_layer_a_mixed_list_adds() {
    // A mixed-type list writes every element that is not a compound inside a
    // synthetic compound layer, one writer level deeper than `within_depth` counts.
    let mixed = |levels: usize| {
        let mut tag = Tag::List(vec![Tag::Int(1), Tag::Int(2)]);
        for _ in 0..levels {
            tag = Tag::List(vec![tag, Tag::Int(0)]);
        }
        tag
    };
    assert!(within_depth(&mixed(1), 2));
    assert!(!within_writer_depth(&mixed(1), 2));
    for levels in 0..8 {
        let tag = mixed(levels);
        for max_depth in 1..12 {
            let written = write_named(
                &NamedTag {
                    name: JavaString::default(),
                    tag: tag.clone(),
                },
                Limits {
                    max_depth,
                    ..Limits::default()
                },
            )
            .is_ok();
            assert_eq!(
                within_writer_depth(&tag, max_depth),
                written,
                "levels {levels}, max_depth {max_depth}"
            );
        }
    }
}
/// A list past the node limit is refused at its length, read or skipped, not after walking up to
/// the limit.
#[test]
fn a_skipped_list_past_the_node_limit_is_refused_at_its_length() {
    // {a: [{}, {}, {}, {}, {}]}
    let mut bytes = vec![10, 0, 0, 9, 0, 1, b'a', 10, 0, 0, 0, 5];
    let header = bytes.len();
    bytes.extend([0; 6]);
    let limits = |max_nodes| Limits {
        max_nodes,
        ..Limits::default()
    };
    let skipped = |limits| {
        let mut file = Cursor::file(&bytes, limits)?.expect("a compound root");
        let (_, id) = file.next_key()?.expect("one entry");
        file.skip(id, 1)
    };
    let refused = skipped(limits(4)).unwrap_err();
    assert_eq!(
        (refused.offset, refused.reason),
        (header, "node limit exceeded")
    );
    assert_eq!(read_named(&bytes, limits(4)).unwrap_err(), refused);
    assert_eq!(skipped(limits(64)), Ok(()));
}
#[test]
fn malformed_lengths_truncation_limits_and_utf_are_rejected() {
    for data in [
        &[7, 0xff, 0xff, 0xff, 0xff][..],
        &[9, 0, 0, 0, 0, 1],
        &[8, 0, 1, 0xc0],
        &[13],
        &[4, 0],
    ] {
        assert!(read_network(data, Limits::default()).is_err());
    }
    let tag = Tag::List(vec![Tag::List(vec![Tag::Int(1)])]);
    let bytes = write_network(&tag, Limits::default()).unwrap();
    assert!(
        read_network(
            &bytes,
            Limits {
                max_depth: 1,
                ..Limits::default()
            }
        )
        .is_err()
    );
    assert!(
        read_network(
            &bytes,
            Limits {
                max_nodes: 2,
                ..Limits::default()
            }
        )
        .is_err()
    );
    assert!(
        read_network(
            &bytes,
            Limits {
                max_bytes: bytes.len() - 1,
                ..Limits::default()
            }
        )
        .is_err()
    );
    assert!(write_network(&Tag::String(JavaString(vec![0; 32768])), Limits::default()).is_err());
}
#[test]
fn duplicate_keys_last_wins_and_nan_output_is_canonical_on_disk() {
    let bytes = [10, 1, 0, 1, b'x', 1, 1, 0, 1, b'x', 2, 0];
    assert_eq!(
        read_network(&bytes, Limits::default()).unwrap().0.get("x"),
        Some(&Tag::Byte(2))
    );
    // Vanilla 26.3 (#5064): `FriendlyByteBuf.writeNbt` keeps a NaN's bits,
    // `NbtIo.write` writes the canonical NaN.
    let nan = |bits: u32| NamedTag {
        name: "".into(),
        tag: Tag::compound([("v", Tag::Float(bits))]),
    };
    assert_eq!(
        write_network(&Tag::Float(0xff80_0001), Limits::default()).unwrap(),
        [5, 0xff, 0x80, 0, 1]
    );
    assert_eq!(
        write_network(&Tag::Double(0x7ff0_0000_0000_0001), Limits::default()).unwrap(),
        [6, 0x7f, 0xf0, 0, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        write_named(&nan(0x7f80_0001), Limits::default()).unwrap(),
        [10, 0, 0, 5, 0, 1, b'v', 0x7f, 0xc0, 0, 0, 0]
    );
    assert_eq!(
        write_network(&Tag::Double((-0.0_f64).to_bits()), Limits::default()).unwrap()[1],
        0x80
    );
}

fn assert_append_encodings(root: &NamedTag, network: &[u8], named: &[u8]) {
    let limits = Limits::default();
    let prefix = [0xe5, 0x12, 0x36];
    let mut out = prefix.to_vec();
    write_network_into(&root.tag, limits, &mut out).unwrap();
    assert_eq!(out, [prefix.as_slice(), network].concat());
    write_named_into(root, limits, &mut out).unwrap();
    assert_eq!(out, [prefix.as_slice(), network, named].concat());
    assert_eq!(write_network(&root.tag, limits).unwrap(), network);
    assert_eq!(write_named(root, limits).unwrap(), named);
}

#[test]
fn append_writers_keep_network_nan_bits_and_canonicalize_named_nans() {
    let root = NamedTag {
        name: "r".into(),
        tag: Tag::compound([
            ("d", Tag::Double(0x7ff0_0000_0000_0001)),
            ("f", Tag::Float(0xff80_0001)),
        ]),
    };
    assert_append_encodings(
        &root,
        &[
            10, 6, 0, 1, b'd', 0x7f, 0xf0, 0, 0, 0, 0, 0, 1, 5, 0, 1, b'f', 0xff, 0x80, 0, 1, 0,
        ],
        &[
            10, 0, 1, b'r', 6, 0, 1, b'd', 0x7f, 0xf8, 0, 0, 0, 0, 0, 0, 5, 0, 1, b'f', 0x7f, 0xc0,
            0, 0, 0,
        ],
    );
}

#[test]
fn append_writers_keep_the_modified_utf8_boundary() {
    // A NUL costs two bytes and a lone surrogate costs three.
    let mut units = vec![0; 32_766];
    units.push(0xd800);
    let mut network = vec![8, 0xff, 0xff];
    network.extend([0xc0, 0x80].repeat(32_766));
    network.extend([0xed, 0xa0, 0x80]);
    let mut named = vec![8, 0, 1, b's'];
    named.extend_from_slice(&network[1..]);
    assert_append_encodings(
        &NamedTag {
            name: "s".into(),
            tag: Tag::String(JavaString(units.clone())),
        },
        &network,
        &named,
    );

    units.push(u16::from(b'x'));
    let root = NamedTag {
        name: "r".into(),
        tag: Tag::compound([("a", Tag::String(JavaString(units))), ("z", Tag::Byte(7))]),
    };
    let limits = Limits::default();
    let mut out = vec![0xe5];
    let error = Error {
        offset: 5,
        reason: "modified UTF-8 exceeds 65535 bytes",
    };
    assert_eq!(
        write_network_into(&root.tag, limits, &mut out),
        Err(error.clone())
    );
    assert_eq!(out, [0xe5]);
    assert_eq!(write_network(&root.tag, limits), Err(error));

    let named = [10, 0, 1, b'r', 8, 0, 1, b'a', 0, 0, 1, 0, 1, b'z', 7, 0];
    write_named_into(&root, limits, &mut out).unwrap();
    assert_eq!(out, [&[0xe5][..], &named].concat());
    assert_eq!(write_named(&root, limits).unwrap(), named);
}

#[test]
fn append_writers_enforce_fresh_limits_and_roll_back_partial_writes() {
    let root = NamedTag {
        name: "r".into(),
        tag: Tag::List(vec![Tag::compound([("k", Tag::String("hi".into()))])]),
    };
    let check = |write: fn(&NamedTag, Limits, &mut Vec<u8>) -> Result<(), Error>,
                 expected: &[u8],
                 list_header_len| {
        let limits = Limits {
            max_bytes: expected.len(),
            max_nodes: 3,
            max_depth: 2,
        };
        let prefix = [0xe5; 32];
        let mut out = prefix.to_vec();
        for (limited, offset, reason) in [
            (
                Limits {
                    max_bytes: expected.len() - 2,
                    ..limits
                },
                expected.len() - 2,
                "byte limit exceeded",
            ),
            (
                Limits {
                    max_nodes: 1,
                    ..limits
                },
                list_header_len,
                "node limit exceeded",
            ),
            (
                Limits {
                    max_depth: 1,
                    ..limits
                },
                list_header_len,
                "depth limit exceeded",
            ),
        ] {
            assert_eq!(
                write(&root, limited, &mut out),
                Err(Error { offset, reason })
            );
            assert_eq!(out, prefix);
        }
        write(&root, limits, &mut out).unwrap();
        write(&root, limits, &mut out).unwrap();
        assert_eq!(out, [prefix.as_slice(), expected, expected].concat());
    };
    check(
        |root, limits, out| write_network_into(&root.tag, limits, out),
        &[9, 10, 0, 0, 0, 1, 8, 0, 1, b'k', 0, 2, b'h', b'i', 0],
        6,
    );
    check(
        write_named_into,
        &[
            9, 0, 1, b'r', 10, 0, 0, 0, 1, 8, 0, 1, b'k', 0, 2, b'h', b'i', 0,
        ],
        9,
    );
}

#[test]
fn ordered_writes_keep_mixed_list_wrappers_and_roll_back_at_limits() {
    struct Reverse;
    impl WriteOrder for Reverse {
        fn entries<'a>(&self, values: &'a Compound) -> Vec<(&'a JavaString, &'a Tag)> {
            values.iter().rev().collect()
        }
        fn field(&self, _: &JavaString) -> Option<&dyn WriteOrder> {
            None
        }
        fn element(&self, _: usize) -> Option<&dyn WriteOrder> {
            Some(self)
        }
    }

    let root = NamedTag {
        name: "".into(),
        tag: Tag::List(vec![
            Tag::Byte(1),
            Tag::compound([("a", Tag::Byte(1)), ("b", Tag::Byte(2))]),
        ]),
    };
    let expected = b"\x09\0\0\x0a\0\0\0\x02\x01\0\0\x01\0\x01\0\x01b\x02\x01\0\x01a\x01\0";
    let limits = Limits {
        max_bytes: expected.len(),
        max_nodes: 6,
        max_depth: 2,
    };
    let mut out = vec![42];
    for limited in [
        Limits {
            max_bytes: expected.len() - 1,
            ..limits
        },
        Limits {
            max_nodes: 5,
            ..limits
        },
        Limits {
            max_depth: 1,
            ..limits
        },
    ] {
        assert!(write_named_ordered_into(&root, limited, &mut out, &Reverse).is_err());
        assert_eq!(out, [42]);
    }
    write_named_ordered_into(&root, limits, &mut out, &Reverse).unwrap();
    assert_eq!(&out[1..], expected);
    assert_eq!(read_named(&out[1..], limits).unwrap().0, root);
}

#[test]
fn snbt_parses_typed_values() {
    let text = "{a:1b,b:[I;1,2],c:'x y',d:[{e:2.5f}],f:true,g:id}";
    let (tag, used) = parse_snbt(&format!("{text}rest")).unwrap();
    assert_eq!(used, text.len());
    assert_eq!(tag.get("a"), Some(&Tag::Byte(1)));
    assert_eq!(tag.get("b"), Some(&Tag::IntArray(vec![1, 2])));
    assert_eq!(tag.get("c"), Some(&Tag::String("x y".into())));
    assert_eq!(tag.get("f"), Some(&Tag::Byte(1)));
    assert_eq!(tag.get("g"), Some(&Tag::String("id".into())));
    let Some(Tag::List(d)) = tag.get("d") else {
        panic!()
    };
    assert_eq!(d[0].get("e"), Some(&Tag::Float(2.5f32.to_bits())));
}
#[test]
fn snbt_nesting_is_bounded() {
    let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    assert!(parse_snbt(&nest(512)).is_ok());
    assert!(parse_snbt(&nest(513)).is_err());
    // Far past any limit it errs instead of overflowing the stack.
    assert!(parse_snbt(&nest(100_000)).is_err());
}
#[test]
fn snbt_bare_words_stay_strings() {
    for word in ["nan", "NaN", "inf", "infd", "NaNf", "Infinityd", "nand"] {
        assert_eq!(
            parse_snbt(word).unwrap().0,
            Tag::String(JavaString::from(word)),
            "{word}"
        );
    }
    assert_eq!(
        parse_snbt("1e5").unwrap().0,
        Tag::Double(100000f64.to_bits())
    );
    assert_eq!(parse_snbt("1.5f").unwrap().0, Tag::Float(1.5f32.to_bits()));
    assert_eq!(parse_snbt("3b").unwrap().0, Tag::Byte(3));
    assert_eq!(parse_snbt("-2L").unwrap().0, Tag::Long(-2));
}

/// A bounded entry with a key twice or past its budget is left out unbuilt; the rest of
/// the file, the same key under another parent or a parent of the same name deeper down,
/// and the input read plainly are as before.
#[test]
fn a_bounded_entry_over_its_budget_or_with_a_repeated_key_is_left_out() {
    let budget = Bounded {
        parents: &[&["p"]],
        key: "b",
        max_bytes: 16,
        max_depth: 1,
    };
    let key = |out: &mut Vec<u8>, id: u8, name: &str| {
        out.push(id);
        out.extend((name.len() as u16).to_be_bytes());
        out.extend(name.as_bytes());
    };
    // {<parent>:{a:1b, b:<b>, c:3b}}
    let file = |parent: &str, b: &dyn Fn(&mut Vec<u8>)| {
        let mut out = vec![10, 0, 0];
        key(&mut out, 10, parent);
        key(&mut out, 1, "a");
        out.push(1);
        b(&mut out);
        key(&mut out, 1, "c");
        out.extend([3, 0, 0]);
        out
    };
    let twice = |out: &mut Vec<u8>| {
        key(out, 10, "b");
        out.extend([1, 0, 1, b'x', 1, 1, 0, 1, b'x', 2, 0]);
    };
    let big = |out: &mut Vec<u8>| {
        key(out, 7, "b");
        out.extend(20i32.to_be_bytes());
        out.extend([0; 20]);
    };
    // A list whose count the whole file could hold, but its budget cannot.
    let long_list = |out: &mut Vec<u8>| {
        key(out, 9, "b");
        out.push(1);
        out.extend(64i32.to_be_bytes());
        out.extend([0; 64]);
    };
    for b in [&twice as &dyn Fn(&mut Vec<u8>), &big, &long_list] {
        let raw = file("p", b);
        let (named, used, rejected) = read_named_bounded(&raw, Limits::default(), budget).unwrap();
        assert_eq!((used, rejected), (raw.len(), 1));
        let p = named.tag.get("p").unwrap();
        assert_eq!(p.get("b"), None);
        assert_eq!(
            (p.get("a"), p.get("c")),
            (Some(&Tag::Byte(1)), Some(&Tag::Byte(3)))
        );
        assert!(read_named_bounded(&raw[..raw.len() - 3], Limits::default(), budget).is_err());
    }
    let elsewhere = file("q", &twice);
    let (named, _, rejected) = read_named_bounded(&elsewhere, Limits::default(), budget).unwrap();
    let (plain, _) = read_named(&elsewhere, Limits::default()).unwrap();
    assert_eq!(
        (named, rejected),
        (plain.clone(), 0),
        "another parent's `b` reads as before"
    );
    let x = plain
        .tag
        .get("q")
        .and_then(|q| q.get("b"))
        .and_then(|b| b.get("x"));
    assert_eq!(x, Some(&Tag::Byte(2)), "Java keeps the last");
    // {q:{p:{b:{x:1b, x:2b}}}}: a `p` below the root is not the path's `p`.
    let mut nested = vec![10, 0, 0];
    key(&mut nested, 10, "q");
    nested.extend(&file("p", &twice)[3..]);
    nested.push(0);
    let (named, _, rejected) = read_named_bounded(&nested, Limits::default(), budget).unwrap();
    let (plain, _) = read_named(&nested, Limits::default()).unwrap();
    assert_eq!(
        (named, rejected),
        (plain, 0),
        "only the root's `p` is bounded"
    );
}

/// An entry that is encoded already counts towards the depth limit like the same entry as a tag.
#[test]
fn a_raw_entry_is_refused_at_the_depth_its_tag_is() {
    let root = |tag| NamedTag {
        name: "".into(),
        tag,
    };
    let empty = root(Tag::Compound(Default::default()));
    let whole = root(Tag::compound([("x", Tag::Compound(Default::default()))]));
    for (max_depth, fits) in [(1, false), (2, true)] {
        let limits = Limits {
            max_depth,
            ..Limits::saved()
        };
        let entry = RawEntry {
            name: "x",
            bytes: &[10, 0, 1, b'x', 0],
            nodes: 1,
            depth: 1,
        };
        let mut out = Vec::new();
        assert_eq!(
            write_named_around(&empty, entry, limits, &mut out).is_ok(),
            fits
        );
        let tag = write_named(&whole, limits);
        assert_eq!(tag.is_ok(), fits);
        assert_eq!(out, tag.unwrap_or_default());
    }
}
