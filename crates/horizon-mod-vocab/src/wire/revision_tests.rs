//! A type that grew after it was published, as a mod built before knows it. `v0` and `v2` are that
//! type as its SDK had it, written out by hand: the marked type's bytes and layout must be theirs.
use super::*;

mod v0 {
    #[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
    #[wire(crate = crate::wire)]
    pub struct Record {
        pub first: u32,
        pub last: String,
    }
    #[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
    #[wire(crate = crate::wire)]
    pub enum Draw {
        Fill(u32),
        Pop,
        Refused(String),
    }
}

mod v2 {
    #[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
    #[wire(crate = crate::wire)]
    pub struct Record {
        pub first: u32,
        pub item: bool,
        pub last: String,
    }
    #[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
    #[wire(crate = crate::wire)]
    pub enum Draw {
        Texture { id: u32 },
        Fill(u32),
        Pop,
        Refused(String),
    }
}

#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = crate::wire)]
struct Record {
    first: u32,
    #[wire(since = 2, absent = true)]
    item: bool,
    last: String,
    #[wire(since = 3, absent = Vec::new())]
    names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = crate::wire)]
enum Draw {
    #[wire(since = 2)]
    Texture {
        id: u32,
    },
    Fill(u32),
    Pop,
    #[wire(since = 3, absent = Self::Refused(format!("{count} of {limit}")))]
    TooMany {
        count: u32,
        limit: u32,
    },
    #[wire(since = 3)]
    Face(u32),
    Refused(String),
}

pub(crate) fn bytes<T: Put + ?Sized>(value: &T, revision: u32) -> Result<Vec<u8>, WireError> {
    let mut out = Writer::for_revision(revision);
    out.put(value);
    match out.error() {
        Some(error) => Err(error),
        None => Ok(out.into_bytes()),
    }
}

pub(crate) fn read<T: Wire>(bytes: &[u8], revision: u32) -> Result<T, WireError> {
    let mut input = Reader::for_revision(bytes, revision);
    let value = input.take()?;
    assert!(input.rest().is_empty());
    Ok(value)
}

fn record() -> Record {
    Record {
        first: 7,
        item: false,
        last: "end".into(),
        names: vec!["a".into()],
    }
}

#[test]
fn an_older_mod_reads_and_writes_a_record_as_its_sdk_had_it() {
    let known = v0::Record {
        first: 7,
        last: "end".into(),
    };
    assert_eq!(bytes(&record(), 0), bytes(&known, REVISION));
    assert_eq!(bytes(&record(), 1), bytes(&known, REVISION));
    let between = v2::Record {
        first: 7,
        item: false,
        last: "end".into(),
    };
    assert_eq!(bytes(&record(), 2), bytes(&between, REVISION));
    assert_eq!(
        read::<Record>(&bytes(&known, REVISION).unwrap(), 0).unwrap(),
        Record {
            item: true,
            names: vec![],
            ..record()
        }
    );
    assert_eq!(
        read::<Record>(&bytes(&record(), REVISION).unwrap(), REVISION).unwrap(),
        record()
    );
}

#[test]
fn an_older_mod_counts_an_enums_cases_as_its_sdk_did() {
    for (draw, old, between) in [
        (Draw::Fill(9), v0::Draw::Fill(9), v2::Draw::Fill(9)),
        (Draw::Pop, v0::Draw::Pop, v2::Draw::Pop),
        (
            Draw::Refused("x".into()),
            v0::Draw::Refused("x".into()),
            v2::Draw::Refused("x".into()),
        ),
    ] {
        let (old, between) = (bytes(&old, REVISION), bytes(&between, REVISION));
        assert_eq!(bytes(&draw, 0), old);
        assert_eq!(bytes(&draw, 2), between);
        assert_eq!(read::<Draw>(&old.unwrap(), 0).unwrap(), draw);
        assert_eq!(read::<Draw>(&between.unwrap(), 2).unwrap(), draw);
        let now = bytes(&draw, REVISION).unwrap();
        assert_eq!(read::<Draw>(&now, REVISION).unwrap(), draw);
    }
    // One past the old cases is no case, not one that came later.
    assert_eq!(
        read::<Draw>(&3u32.to_le_bytes(), 0),
        Err(WireError::Tag(6)),
        "the old type had three cases"
    );
}

#[test]
fn a_newer_case_becomes_its_stand_in_is_left_out_of_a_list_or_refused() {
    let too_many = Draw::TooMany { count: 5, limit: 4 };
    assert_eq!(
        read::<Draw>(&bytes(&too_many, 0).unwrap(), 0).unwrap(),
        Draw::Refused("5 of 4".into())
    );
    let newer = Err(WireError::Newer("Draw::Texture"));
    assert_eq!(bytes(&Draw::Texture { id: 1 }, 0), newer);
    assert_eq!(bytes(&Some(Draw::Texture { id: 1 }), 0), newer);

    let list = vec![Draw::Texture { id: 1 }, Draw::Pop, Draw::Face(2), too_many];
    for owned in [false, true] {
        let mut out = Writer::for_revision(0);
        match owned {
            true => out.put_owned(list.clone()),
            false => out.put(&list[..]),
        }
        assert_eq!(out.error(), None);
        assert_eq!(out.take_left_out(), Some("Draw::Face"));
        assert_eq!(
            read::<Vec<Draw>>(out.bytes(), 0).unwrap(),
            [Draw::Pop, Draw::Refused("5 of 4".into())]
        );
    }
    assert_eq!(
        read::<Vec<Draw>>(&bytes(&list, REVISION).unwrap(), REVISION).unwrap(),
        list
    );
}

/// The layout as an older SDK had it is that SDK's own hash of the type: the game takes a mod's
/// revision from these.
#[test]
fn an_earlier_layout_is_the_types_own_then() {
    let now = |revision| {
        layouts_of(revision, || {
            [
                Record::layout(&mut vec![]),
                <Vec<Draw>>::layout(&mut vec![]),
            ]
        })
    };
    let old = [
        v0::Record::layout(&mut vec![]),
        <Vec<v0::Draw>>::layout(&mut vec![]),
    ];
    let between = [
        v2::Record::layout(&mut vec![]),
        <Vec<v2::Draw>>::layout(&mut vec![]),
    ];
    assert_eq!([now(0), now(1), now(2)], [old, old, between]);
    assert_ne!(now(3), between);
    assert_eq!(
        now(3),
        [
            Record::layout(&mut vec![]),
            <Vec<Draw>>::layout(&mut vec![])
        ]
    );
}

/// A mod hands back what it was sent, changed or not. It can't hand back what it never saw.
#[test]
fn an_older_mods_answer_never_drops_what_it_did_not_know() {
    let back = |held: &Record, answer: &v0::Record| {
        let bytes = bytes(answer, REVISION).unwrap();
        Reader::for_revision(&bytes, 0).take_back(held).unwrap()
    };
    let changed = v0::Record {
        first: 8,
        last: "end".into(),
    };
    assert_eq!(back(&record(), &changed), record());
    let plain = Record {
        item: true,
        names: vec![],
        ..record()
    };
    assert_eq!(
        back(&plain, &changed),
        Record {
            first: 8,
            ..plain.clone()
        }
    );
    let optional = |held: Option<&Record>, answer: Option<v0::Record>| {
        let bytes = bytes(&answer, REVISION).unwrap();
        Reader::for_revision(&bytes, 0).take_back_opt::<Record>(held)
    };
    assert_eq!(
        optional(Some(&record()), Some(changed.clone())),
        Ok(Some(record()))
    );
    assert_eq!(
        optional(Some(&plain), Some(changed.clone())),
        Ok(Some(Record {
            first: 8,
            ..plain.clone()
        }))
    );
    assert_eq!(optional(None, None), Ok(None));
    assert!(optional(None, Some(changed)).is_err() && optional(Some(&plain), None).is_err());
}

/// What a mod was sent of a list: without the cases it lacks, and with the others as it knew them.
#[test]
fn an_older_mod_knows_part_of_a_list() {
    let list = [
        Draw::Pop,
        Draw::Face(3),
        Draw::TooMany { count: 5, limit: 4 },
    ];
    let known = |revision| Reader::for_revision(&[], revision).known_of(&list).unwrap();
    assert_eq!(
        known(0),
        Some(vec![Draw::Pop, Draw::Refused("5 of 4".into())])
    );
    assert_eq!(known(REVISION), None);
    assert_eq!(Reader::for_revision(&[], 0).known_of(&[1u32]), Ok(None));
}
