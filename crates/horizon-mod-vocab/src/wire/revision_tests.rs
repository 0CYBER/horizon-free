//! A type that grew after it was published, as a mod built before knows it. `v0` and `v2` are that
//! type as its SDK had it, written out by hand: the marked type's bytes and layout must be theirs.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, horizon_mod_api_macros::Wire)]
#[wire(crate = crate::wire)]
enum Case {
    #[wire(since = 1)]
    Newer,
    Old,
}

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

fn assert_trimmed<T: Wire>(borrowed: &T, owned: T, expected: &[u8]) {
    let mut out = Writer::for_revision(0);
    out.put(borrowed);
    assert_eq!(out.error(), None);
    assert_eq!(out.take_left_out(), Some("Case::Newer"));
    assert_eq!(out.bytes(), expected);
    let mut owned_out = Writer::for_revision(0);
    owned_out.put_owned(owned);
    assert_eq!(owned_out.error(), None);
    assert_eq!(owned_out.take_left_out(), Some("Case::Newer"));
    assert_eq!(owned_out.bytes(), expected);
}

fn assert_current<T: Wire + Clone>(value: &T, expected: &[u8]) {
    let mut out = Writer::for_revision(REVISION);
    out.put(value);
    assert_eq!(out.error(), None);
    assert_eq!(out.bytes(), expected);
    let mut owned = Writer::for_revision(REVISION);
    owned.put_owned(value.clone());
    assert_eq!(owned.error(), None);
    assert_eq!(owned.bytes(), expected);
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

#[test]
fn each_container_trims_a_newer_entry_at_an_older_revision() {
    let list = [Case::Newer, Case::Old];
    let kept_list: [u8; 8] = [1, 0, 0, 0, 0, 0, 0, 0];
    let kept_map: [u8; 12] = [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0];

    let arc: Arc<[Case]> = Arc::from(list.to_vec());
    assert_trimmed(&arc, arc.clone(), &kept_list);
    assert_eq!(read::<Vec<Case>>(&kept_list, 0).unwrap(), vec![Case::Old]);

    let boxed: Box<[Case]> = list.to_vec().into_boxed_slice();
    assert_trimmed(&boxed, boxed.clone(), &kept_list);
    assert_eq!(read::<Vec<Case>>(&kept_list, 0).unwrap(), vec![Case::Old]);

    let deque: VecDeque<Case> = list.into_iter().collect();
    assert_trimmed(&deque, deque.clone(), &kept_list);
    assert_eq!(read::<Vec<Case>>(&kept_list, 0).unwrap(), vec![Case::Old]);

    let tree: BTreeSet<Case> = list.into_iter().collect();
    assert_trimmed(&tree, tree.clone(), &kept_list);
    assert_eq!(
        read::<BTreeSet<Case>>(&kept_list, 0).unwrap(),
        [Case::Old].into_iter().collect::<BTreeSet<_>>()
    );

    let hash: HashSet<Case> = list.into_iter().collect();
    assert_trimmed(&hash, hash.clone(), &kept_list);
    assert_eq!(
        read::<HashSet<Case>>(&kept_list, 0).unwrap(),
        [Case::Old].into_iter().collect::<HashSet<_>>()
    );

    let tree_map: BTreeMap<Case, u32> = [(Case::Newer, 1), (Case::Old, 2)].into_iter().collect();
    assert_trimmed(&tree_map, tree_map.clone(), &kept_map);
    assert_eq!(
        read::<BTreeMap<Case, u32>>(&kept_map, 0).unwrap(),
        [(Case::Old, 2)].into_iter().collect::<BTreeMap<_, _>>()
    );

    let hash_map: HashMap<Case, u32> = [(Case::Newer, 1), (Case::Old, 2)].into_iter().collect();
    assert_trimmed(&hash_map, hash_map.clone(), &kept_map);
    assert_eq!(
        read::<HashMap<Case, u32>>(&kept_map, 0).unwrap(),
        [(Case::Old, 2)].into_iter().collect::<HashMap<_, _>>()
    );
}

#[test]
fn maps_drop_whole_entries_with_a_newer_key_or_value() {
    let key_bytes: [u8; 12] = [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0];
    let tree_key: BTreeMap<Case, u32> = [(Case::Newer, 1), (Case::Old, 2)].into_iter().collect();
    assert_trimmed(&tree_key, tree_key.clone(), &key_bytes);
    assert_eq!(
        read::<BTreeMap<Case, u32>>(&key_bytes, 0).unwrap(),
        [(Case::Old, 2)].into_iter().collect::<BTreeMap<_, _>>()
    );

    let hash_key: HashMap<Case, u32> = [(Case::Newer, 1), (Case::Old, 2)].into_iter().collect();
    assert_trimmed(&hash_key, hash_key.clone(), &key_bytes);
    assert_eq!(
        read::<HashMap<Case, u32>>(&key_bytes, 0).unwrap(),
        [(Case::Old, 2)].into_iter().collect::<HashMap<_, _>>()
    );

    let value_bytes: [u8; 12] = [1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0];
    let tree_value: BTreeMap<u32, Case> = [(1, Case::Newer), (2, Case::Old)].into_iter().collect();
    assert_trimmed(&tree_value, tree_value.clone(), &value_bytes);
    assert_eq!(
        read::<BTreeMap<u32, Case>>(&value_bytes, 0).unwrap(),
        [(2, Case::Old)].into_iter().collect::<BTreeMap<_, _>>()
    );

    let hash_value: HashMap<u32, Case> = [(1, Case::Newer), (2, Case::Old)].into_iter().collect();
    assert_trimmed(&hash_value, hash_value.clone(), &value_bytes);
    assert_eq!(
        read::<HashMap<u32, Case>>(&value_bytes, 0).unwrap(),
        [(2, Case::Old)].into_iter().collect::<HashMap<_, _>>()
    );
}

#[test]
fn each_container_keeps_its_current_bytes() {
    let two: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
    let one: [u8; 8] = [1, 0, 0, 0, 0, 0, 0, 0];
    let map_two: [u8; 20] = [
        2, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 1, 0, 0, 0, 20, 0, 0, 0,
    ];
    let map_one: [u8; 12] = [1, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0];

    let list = [Case::Newer, Case::Old];
    let arc: Arc<[Case]> = Arc::from(list.to_vec());
    assert_current(&arc, &two);
    let boxed: Box<[Case]> = list.to_vec().into_boxed_slice();
    assert_current(&boxed, &two);
    let deque: VecDeque<Case> = list.into_iter().collect();
    assert_current(&deque, &two);
    let tree: BTreeSet<Case> = list.into_iter().collect();
    assert_current(&tree, &two);
    let hash: HashSet<Case> = [Case::Newer].into_iter().collect();
    assert_current(&hash, &one);

    let tree_map: BTreeMap<Case, u32> = [(Case::Newer, 10), (Case::Old, 20)].into_iter().collect();
    assert_current(&tree_map, &map_two);
    let hash_map: HashMap<Case, u32> = [(Case::Newer, 10)].into_iter().collect();
    assert_current(&hash_map, &map_one);
}

#[test]
fn a_newer_recipe_rule_is_left_out_of_a_shared_slice() {
    let plain = crate::Recipe::new(
        "example:plain",
        "minecraft:crafting_shaped",
        Arc::new(serde_json::json!({})),
    );
    let mut brew = crate::Recipe::new(
        "example:brew",
        "minecraft:brewing",
        Arc::new(serde_json::json!({})),
    );
    brew.rule = Some(crate::RecipeRule::Brewing {
        input: crate::PotionIngredient::new(
            crate::Ingredient::of(vec!["minecraft:potion".into()]),
            None,
        ),
        reagent: crate::PotionIngredient::new(
            crate::Ingredient::of(vec!["minecraft:blaze_powder".into()]),
            None,
        ),
        result: crate::ItemStack::of(crate::ItemKey(0)),
    });
    let recipes: Arc<[crate::Recipe]> = Arc::from(vec![plain, brew]);
    let mut out = Writer::for_revision(2);
    out.put(&recipes);
    assert_eq!(out.error(), None);
    assert_eq!(out.take_left_out(), Some("RecipeRule::Brewing"));
    let decoded: Vec<crate::Recipe> = read(out.bytes(), 2).unwrap();
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].id, "example:plain");
}

static BOXED_HANDLER_OWNED: AtomicUsize = AtomicUsize::new(0);

struct BoxedHandler;

impl Wire for BoxedHandler {
    const LAYOUT_SEED: u64 = layout_name("test boxed handler");
    const MIN: usize = 1;
    fn put(&self, out: &mut Writer) {
        out.fail(WireError::Invalid("boxed handler needs owned encoding"));
    }
    fn put_owned(self, out: &mut Writer) {
        BOXED_HANDLER_OWNED.fetch_add(1, Ordering::SeqCst);
        out.put(&0xA5u8);
    }
    fn take(_: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self)
    }
}

#[test]
fn arc_and_boxed_slice_forward_owned_handlers() {
    let before = BOXED_HANDLER_OWNED.load(Ordering::SeqCst);
    let mut out = Writer::new();
    out.put_owned(Arc::new(BoxedHandler));
    assert_eq!(out.error(), None);
    assert_eq!(out.bytes(), &[0xA5]);
    assert_eq!(BOXED_HANDLER_OWNED.load(Ordering::SeqCst), before + 1);

    let shared = Arc::new(BoxedHandler);
    let held = Arc::clone(&shared);
    let mut out = Writer::new();
    out.put_owned(shared);
    assert_eq!(
        out.error(),
        Some(WireError::Invalid("boxed handler needs owned encoding"))
    );
    assert_eq!(BOXED_HANDLER_OWNED.load(Ordering::SeqCst), before + 1);
    drop(held);

    let handlers: Box<[BoxedHandler]> = vec![BoxedHandler, BoxedHandler].into_boxed_slice();
    let before = BOXED_HANDLER_OWNED.load(Ordering::SeqCst);
    let mut out = Writer::new();
    out.put_owned(handlers);
    assert_eq!(out.error(), None);
    assert_eq!(out.bytes(), &[2, 0, 0, 0, 0xA5, 0xA5]);
    assert_eq!(BOXED_HANDLER_OWNED.load(Ordering::SeqCst), before + 2);
}

#[test]
fn container_edges_keep_refusals_and_nest_trims() {
    let empty: [u8; 4] = [0, 0, 0, 0];
    let newer: VecDeque<Case> = [Case::Newer].into_iter().collect();
    assert_trimmed(&newer, newer.clone(), &empty);
    assert_eq!(
        read::<VecDeque<Case>>(&empty, 0).unwrap(),
        VecDeque::<Case>::new()
    );
    let newer_map: BTreeMap<Case, u32> = [(Case::Newer, 1)].into_iter().collect();
    assert_trimmed(&newer_map, newer_map.clone(), &empty);
    assert_eq!(
        read::<BTreeMap<Case, u32>>(&empty, 0).unwrap(),
        BTreeMap::new()
    );

    let handlers: VecDeque<BoxedHandler> = [BoxedHandler, BoxedHandler].into_iter().collect();
    let mut out = Writer::for_revision(0);
    out.put(&handlers);
    assert_eq!(
        out.error(),
        Some(WireError::Invalid("boxed handler needs owned encoding"))
    );
    assert_eq!(out.take_left_out(), None);

    let nested = vec![
        [Case::Newer, Case::Old]
            .into_iter()
            .collect::<BTreeSet<_>>(),
        [Case::Old].into_iter().collect::<BTreeSet<_>>(),
    ];
    let nested_bytes: [u8; 20] = [
        2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_trimmed(&nested, nested.clone(), &nested_bytes);
    assert_eq!(
        read::<Vec<BTreeSet<Case>>>(&nested_bytes, 0).unwrap(),
        vec![
            [Case::Old].into_iter().collect::<BTreeSet<_>>(),
            [Case::Old].into_iter().collect::<BTreeSet<_>>(),
        ]
    );
}

#[test]
fn an_earlier_newer_field_is_not_cleared_by_a_trimmed_container() {
    let value = (Case::Newer, VecDeque::from([Case::Old]));
    let mut out = Writer::for_revision(0);
    out.put(&value);
    assert_eq!(out.error(), Some(WireError::Newer("Case::Newer")));
    assert_eq!(out.take_left_out(), None);

    let mut owned = Writer::for_revision(0);
    owned.put_owned(value);
    assert_eq!(owned.error(), Some(WireError::Newer("Case::Newer")));
    assert_eq!(owned.take_left_out(), None);
}
