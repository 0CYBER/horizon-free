use super::*;
use mod_api::{BlockMetadata, LevelHost, LevelRandomHost};

struct TableLevel {
    stone: mod_api::BlockKey,
    stone_state: mod_api::BlockState,
    fire_state: mod_api::BlockState,
}

impl mod_api::prelude::BlockStatesBackend for TableLevel {
    fn block_metadata_name(
        &self,
        block: mod_api::BlockKey,
    ) -> Result<&str, mod_api::BlockStateError> {
        if block == self.stone {
            Ok("minecraft:stone")
        } else {
            Err(mod_api::BlockStateError::UnknownBlock)
        }
    }
    fn block_state_destroy_speed(&self, state: mod_api::BlockState) -> Option<f32> {
        (state == self.stone_state).then_some(1.5)
    }
    fn block_state_is_fire(&self, state: mod_api::BlockState) -> Option<bool> {
        if state == self.fire_state {
            Some(true)
        } else if state == self.stone_state {
            Some(false)
        } else {
            None
        }
    }
    fn block_state_light_emission(&self, state: mod_api::BlockState) -> Option<u8> {
        if state == self.fire_state {
            Some(15)
        } else if state == self.stone_state {
            Some(0)
        } else {
            None
        }
    }
}

impl mod_api::Tags for TableLevel {
    fn key(&self, id: &mod_api::Identifier) -> Option<mod_api::TagKey> {
        mod_api::__private::tag_key(id)
    }
    fn name(&self, tag: mod_api::TagKey) -> Option<mod_api::Identifier> {
        mod_api::__private::with_tag_name(tag, |name| mod_api::Identifier::parse(name?).ok())
    }
    fn lookup_blocks(&self, tag: mod_api::TagKey) -> mod_api::BlockTagLookup {
        use mod_api::BlockTagLookup;
        mod_api::__private::with_tag_name(tag, |name| match name {
            Some("minecraft:mineable/pickaxe") => BlockTagLookup::Members(vec![self.stone]),
            Some("demo:empty") => BlockTagLookup::Members(vec![]),
            Some(_) => BlockTagLookup::Missing,
            None => BlockTagLookup::Unavailable,
        })
    }
    fn blocks(&self, tag: mod_api::TagKey) -> Option<Vec<mod_api::BlockKey>> {
        match self.lookup_blocks(tag) {
            mod_api::BlockTagLookup::Members(members) => Some(members),
            mod_api::BlockTagLookup::Missing => Some(vec![]),
            _ => None,
        }
    }
}

impl LevelHost for TableLevel {
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
    fn block_states(&self) -> mod_api::BlockStates<'_> {
        mod_api::BlockStates::of(self)
    }
}

impl LevelRandomHost for TableLevel {}
impl mod_api::LevelTicksHost for TableLevel {}
impl mod_api::LevelWriteHost for TableLevel {}

/// A level view with neither block tables nor tags: inherits both defaults.
struct EmptyLevel;
impl LevelHost for EmptyLevel {}
impl LevelRandomHost for EmptyLevel {}

fn with_frame(frame: boundary::Frame, run: impl FnOnce()) {
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: the lent view and its frame stay live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    run();
    guest::set_transport(None);
}

#[test]
fn level_views_serve_block_states_and_tags_on_native_and_wasm() {
    mod_api::__private::part_tests::install_parts_fixture(&[]).unwrap();
    mod_api::__private::resolve_block_keys(
        ["minecraft:air", "minecraft:stone", "minecraft:fire"],
        |_| {
            let empty = std::collections::BTreeMap::new();
            horizon_mod_runtime::block_definitions::BlockDefinition::new(&[&empty], 0)
                .map_err(|error| format!("{error:?}"))
        },
    )
    .unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let stone = mod_api::__private::block_key("minecraft:stone").unwrap();
    let fire = mod_api::__private::block_key("minecraft:fire").unwrap();
    let air = mod_api::__private::block_key("minecraft:air").unwrap();
    let stone_state: mod_api::BlockState = mod_api::BlockStateRecord::new(stone, 0).into();
    let fire_state: mod_api::BlockState = mod_api::BlockStateRecord::new(fire, 0).into();
    let air_state: mod_api::BlockState = mod_api::BlockStateRecord::new(air, 0).into();
    let pickaxe = mod_api::Identifier::parse("minecraft:mineable/pickaxe").unwrap();
    let other = mod_api::Identifier::parse("minecraft:logs").unwrap();

    let mut level = TableLevel {
        stone,
        stone_state,
        fire_state,
    };

    let check_matches_native = |native: &dyn LevelHost, guest_view: &dyn LevelHost| {
        let nb = native.block_states();
        let gb = guest_view.block_states();
        assert_eq!(gb.destroy_speed(stone_state), nb.destroy_speed(stone_state));
        assert_eq!(gb.destroy_speed(stone_state), Some(1.5));
        assert_eq!(gb.destroy_speed(air_state), nb.destroy_speed(air_state));
        assert_eq!(gb.destroy_speed(air_state), None);
        assert_eq!(gb.is_fire(fire_state), nb.is_fire(fire_state));
        assert_eq!(gb.is_fire(fire_state), Some(true));
        assert_eq!(gb.is_fire(stone_state), Some(false));
        assert_eq!(gb.light_emission(fire_state), Some(15));
        assert_eq!(gb.name(stone), nb.name(stone));
        assert_eq!(gb.name(stone), Ok("minecraft:stone"));
        assert_eq!(gb.name(air), Err(mod_api::BlockStateError::UnknownBlock));

        let nt = native.tags();
        let gt = guest_view.tags();
        let key = gt.key(&pickaxe).expect("tag key");
        assert_eq!(Some(key), nt.key(&pickaxe));
        assert_eq!(gt.name(key), nt.name(key));
        assert_eq!(gt.name(key), Some(pickaxe.clone()));
        assert_eq!(gt.blocks(key), nt.blocks(key));
        assert_eq!(gt.blocks(key), Some(vec![stone]));
        let other_key = gt.key(&other).expect("other tag key");
        assert_eq!(gt.blocks(other_key), Some(vec![]));
        let empty_key = gt
            .key(&mod_api::Identifier::parse("demo:empty").unwrap())
            .unwrap();
        assert_eq!(
            gt.lookup_blocks(key),
            mod_api::BlockTagLookup::Members(vec![stone])
        );
        assert_eq!(
            gt.lookup_blocks(other_key),
            mod_api::BlockTagLookup::Missing
        );
        assert_eq!(
            gt.lookup_blocks(empty_key),
            mod_api::BlockTagLookup::Members(vec![])
        );
    };

    // Lent as LevelHost.
    let mut frame = boundary::Frame::default();
    frame.set_level_host(&level);
    with_frame(frame, || {
        check_matches_native(&level, &guest::Guest);
    });

    // Lent as LevelRandomHost.
    let mut frame = boundary::Frame::default();
    frame.set_level_random_host(&level);
    with_frame(frame, || {
        let guest_random: &dyn LevelRandomHost = &guest::Guest;
        check_matches_native(&level, guest_random);
    });

    // Lent as LevelTicksHost without a full host.
    let mut frame = boundary::Frame::default();
    frame.set_level_ticks_host(&level);
    with_frame(frame, || {
        let guest_ticks: &dyn mod_api::LevelTicksHost = &guest::Guest;
        check_matches_native(&level, guest_ticks);
    });

    // Lent as LevelWriteHost (e.g. random_tick).
    let mut frame = boundary::Frame::default();
    frame.set_level_write_host_mut(&mut level);
    with_frame(frame, || {
        let guest_write: &dyn mod_api::LevelWriteHost = &guest::Guest;
        assert_eq!(
            guest_write.block_states().destroy_speed(stone_state),
            Some(1.5)
        );
        assert_eq!(guest_write.block_states().is_fire(fire_state), Some(true));
        let key = guest_write.tags().key(&pickaxe).expect("tag key");
        assert_eq!(guest_write.tags().blocks(key), Some(vec![stone]));
    });

    // Unavailable view (no tables, no tags): answers None / Unavailable without panicking.
    let empty = EmptyLevel;
    let check_unavailable = |view: &dyn LevelHost| {
        let bs = view.block_states();
        assert_eq!(bs.destroy_speed(stone_state), None);
        assert_eq!(bs.is_fire(fire_state), None);
        assert_eq!(bs.light_emission(fire_state), None);
        assert_eq!(bs.name(stone), Err(mod_api::BlockStateError::Unavailable));

        let tags = view.tags();
        let known_tag = mod_api::__private::tag_key(&pickaxe).unwrap();
        assert_eq!(tags.key(&pickaxe), None);
        assert_eq!(tags.name(known_tag), None);
        assert_eq!(tags.blocks(known_tag), None);
        assert_eq!(
            tags.lookup_items(known_tag),
            mod_api::ItemTagLookup::Unavailable
        );
        assert_eq!(
            tags.lookup_blocks(known_tag),
            mod_api::BlockTagLookup::Unavailable
        );
        assert_eq!(
            tags.lookup_fluids(known_tag),
            mod_api::FluidTagLookup::Unavailable
        );
        assert_eq!(tags.item_tag_names(), None);
        assert_eq!(tags.block_tag_names(), None);
        assert_eq!(tags.fluid_tag_names(), None);
    };
    check_unavailable(&empty);

    let mut frame = boundary::Frame::default();
    frame.set_level_host(&empty);
    with_frame(frame, || check_unavailable(&guest::Guest));

    let mut frame = boundary::Frame::default();
    frame.set_level_random_host(&empty);
    with_frame(frame, || {
        let guest_random: &dyn LevelRandomHost = &guest::Guest;
        check_unavailable(guest_random);
    });
}
