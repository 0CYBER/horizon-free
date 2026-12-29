use super::*;
use crate::nbt::{parse_saved_snbt, read_named, write_named};

fn encoded(tag: &SavedTag) -> Vec<u8> {
    let mut out = Vec::new();
    tag.write(Limits::saved(), &mut out).unwrap();
    out
}

#[test]
fn binary_and_snbt_keep_last_duplicate_in_first_position_and_distinct_surrogates() {
    // q and a share bucket 1. aa and a lone surrogate share bucket 0.
    let bytes = b"\x0a\0\0\x01\0\x01q\x01\x02\0\x01a\0\x02\x01\0\x02aa\x03\
        \x01\0\x03\xed\xa0\x80\x04\x02\0\x01q\0\x05\x01\0\x03\xef\xbf\xbd\x06\0";
    let expected = b"\x0a\0\0\x01\0\x02aa\x03\x01\0\x03\xed\xa0\x80\x04\
        \x02\0\x01q\0\x05\x02\0\x01a\0\x02\x01\0\x03\xef\xbf\xbd\x06\0";
    let (binary, used) = read_saved_tag(bytes, Limits::saved()).unwrap();
    assert_eq!(used, bytes.len());
    let (snbt, _) = parse_saved_snbt(r#"{q:1b,a:2s,aa:3b,"\uD800":4b,q:5s,"\uFFFD":6b}"#).unwrap();
    assert_eq!(binary, snbt);
    assert_eq!(encoded(&binary), expected);
    assert_eq!(encoded(&snbt), expected);
    let (ordinary, _) = read_named(bytes, Limits::saved()).unwrap();
    assert_eq!(binary.value(), &ordinary.tag);
    assert_ne!(write_named(&ordinary, Limits::saved()).unwrap(), expected);
}

#[test]
fn removal_keeps_a_grown_table_until_copy_or_reopen() {
    let mut value = parse_saved_snbt("{q:1,a:2,z:3,aa:4,x:5,p:6,v:7,m:8,n:9,c:10,e:11,f:12,j:13}")
        .unwrap()
        .0;
    for key in ["x", "p", "v", "m", "n", "c", "e", "f", "j"] {
        value.remove(&key.into());
    }
    value.put("b".into(), SavedTag::from_value(Tag::Short(2)));
    let keys = |tag: &SavedTag| {
        let Tag::Compound(fields) = tag.value() else {
            panic!()
        };
        tag.order()
            .entries(fields)
            .into_iter()
            .map(|(k, _)| k.to_string().unwrap())
            .collect::<Vec<_>>()
    };
    let copy = value.copied();
    assert_eq!(value, copy);
    assert_eq!(keys(&value.clone()), ["aa", "a", "b", "q", "z"]);
    assert_eq!(keys(&copy), ["aa", "a", "q", "b", "z"]);
    let reopened = read_saved_tag(&encoded(&value), Limits::saved()).unwrap().0;
    assert_eq!(keys(&reopened), ["aa", "a", "q", "b", "z"]);
    for key in ["aa", "a", "b", "q", "z"] {
        value.remove(&key.into());
    }
    value.put("q".into(), SavedTag::from_value(Tag::Int(1)));
    value.put("a".into(), SavedTag::from_value(Tag::Int(2)));
    assert_eq!(keys(&value), ["a", "q"]);
}

#[test]
fn ordered_reader_obeys_limits_and_unwraps_the_trace_with_a_mixed_list_element() {
    let bytes = b"\x0a\0\0\x09\0\x01l\x0a\0\0\0\x02\x01\0\0\x01\0\
        \x0a\0\0\x0a\0\0\x01\0\x01q\x01\x01\0\x01a\x02\0\0\0\0";
    let (tag, used) = read_saved_tag(bytes, Limits::saved()).unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(encoded(&tag), bytes);
    for limited in [
        Limits {
            max_depth: 3,
            ..Limits::saved()
        },
        Limits {
            max_bytes: bytes.len() - 1,
            ..Limits::saved()
        },
        Limits {
            max_nodes: 7,
            ..Limits::saved()
        },
    ] {
        assert!(read_saved_tag(bytes, limited).is_err());
    }
}

#[test]
fn nested_collision_chains_keep_their_order_at_the_depth_limit() {
    let mut bytes = vec![10, 0, 0];
    for _ in 1..512 {
        bytes.extend([10, 0, 1, b'q']);
    }
    bytes.extend([1, 0, 1, b'q', 7]);
    for _ in 0..512 {
        bytes.extend([1, 0, 1, b'a', 9, 0]);
    }
    let (tag, used) = read_saved_tag(&bytes, Limits::saved()).unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(encoded(&tag), bytes);
}

#[test]
fn selective_order_follows_mixed_wrappers_and_drops_replaced_subtrees() {
    // The second element needs an extra empty-key wrapper on disk.
    let bytes = b"\x0a\0\0\x0a\0\x01x\x0a\0\x04data\x01\0\x01q\x01\0\0\
        \x01\0\x01x\x02\x09\0\x01l\x0a\0\0\0\x02\x01\0\0\x01\0\
        \x0a\0\0\x0a\0\x04data\x01\0\x01q\x01\x01\0\x01a\x02\0\0\0\0";
    let key = JavaString::from("data");
    let (loaded, order, used) =
        read_named_with_field_order(bytes, Limits::saved(), &key.0).unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(loaded.tag.get("x"), Some(&Tag::Byte(2)));
    assert!(order.child(&"x".into()).is_empty());
    let Some(Tag::List(list)) = loaded.tag.get("l") else {
        panic!()
    };
    let selected = order
        .child(&"l".into())
        .item(1)
        .child(&key)
        .capture(list[1].get("data").unwrap());
    assert_eq!(
        encoded(&selected),
        b"\x0a\0\0\x01\0\x01q\x01\x01\0\x01a\x02\0"
    );
    let limits = Limits {
        max_bytes: bytes.len() - 1,
        ..Limits::saved()
    };
    assert!(read_named_with_field_order(bytes, limits, &key.0).is_err());
}

#[test]
fn list_order_edits_follow_survivors_and_ignore_removed_elements() {
    let saved = |text| parse_saved_snbt(text).unwrap().0;
    let original = saved("{n:[{q:1,a:2},{q:3,a:4}]}");
    let shifted = saved("{n:[{q:3,a:4}]}");
    for (incoming, expected) in [
        ("{n:[{a:2,q:1},{q:3,a:4}]}", "{n:[{q:3,a:4}]}"),
        ("{n:[{q:1,a:2},{a:4,q:3}]}", "{n:[{a:4,q:3}]}"),
    ] {
        let patch = saved(incoming).order_change(original.order()).unwrap();
        let mut current = shifted.clone();
        current.apply_order_change(&patch);
        assert_eq!(encoded(&current), encoded(&saved(expected)));
    }
    let twins = saved("{n:[{q:3,a:4},{q:3,a:4}]}");
    let patch = saved("{n:[{a:4,q:3},{q:3,a:4}]}")
        .order_change(twins.order())
        .unwrap();
    let mut current = shifted.clone();
    current.apply_order_change(&patch);
    assert_eq!(encoded(&current), encoded(&shifted));
}

#[test]
fn explicit_empty_compound_replacement_restarts_the_table() {
    let saved = |text| parse_saved_snbt(text).unwrap().0;
    let base = saved("{n:{q:1,a:2,z:3,aa:4,x:5,p:6,v:7,m:8,n:9,c:10,e:11,f:12,j:13}}");
    let empty = saved("{n:{}}");
    let patch = empty.order_change(base.order()).unwrap();
    let mut global = base.edited(empty.into_value());
    global.apply_order_change(&patch);
    let mut n = global.get(&"n".into()).unwrap();
    n.put("q".into(), SavedTag::from_value(Tag::Int(1)));
    n.put("a".into(), SavedTag::from_value(Tag::Int(2)));
    assert_eq!(encoded(&n), encoded(&saved("{q:1,a:2}")));
}
