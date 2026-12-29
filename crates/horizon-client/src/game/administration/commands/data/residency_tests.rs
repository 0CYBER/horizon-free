use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::join_seq::JoinSeq;
use horizon_mod_runtime::attachments::{AttachmentLifetime, Attachments, index::AttachmentIndex};

fn identity<'a>(
    game: &'a mut Game<'_>,
    target: Target,
) -> (&'a mut JoinSeq, &'a mut AttachmentLifetime) {
    macro_rules! fields {
        ($list:expr, $id:expr) => {{
            let entity = $list.iter_mut().find(|entity| entity.id == $id).unwrap();
            (&mut entity.join, &mut entity.attachment_lifetime)
        }};
    }
    match target {
        Target::Mob(id) => fields!(game.mobs, id),
        Target::Item(id) => fields!(game.dropped, id),
        Target::Stand(id) => fields!(game.armor_stands, id),
        Target::Frame(id) => fields!(game.item_frames, id),
        _ => unreachable!("fixture only admits the four decoder-replacement kinds"),
    }
}

fn reload_preserves_runtime_identity(kind: &str) {
    with_game(|game| {
        let position =
            |x: f64| Tag::List([x, 65.0, 8.5].map(|v| Tag::Double(v.to_bits())).to_vec());
        let raw = Tag::Compound(
            [
                ("id".into(), Tag::String(kind.into())),
                ("Pos".into(), position(8.5)),
                (
                    "Item".into(),
                    Tag::Compound(
                        [
                            ("id".into(), Tag::String("minecraft:stone".into())),
                            ("count".into(), Tag::Int(1)),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let target = game
            .spawn_entity_from_nbt(raw)
            .expect("fixture entity loads");
        match target {
            Target::Mob(id) => {
                let mob = game.mobs.iter_mut().find(|mob| mob.id == id).unwrap();
                mob.age = 17;
                mob.invulnerable = 9;
                mob.last_hurt = 2.0;
            }
            Target::Stand(id) => {
                game.armor_stands
                    .iter_mut()
                    .find(|stand| stand.id == id)
                    .unwrap()
                    .age = 49;
            }
            Target::Item(id) => {
                game.dropped
                    .iter_mut()
                    .find(|item| item.id == id)
                    .unwrap()
                    .bob_offset = 2.25
            }
            _ => {}
        }
        let mut map = Attachments::default();
        let index = std::sync::Arc::new(std::sync::Mutex::new(AttachmentIndex::default()));
        let (join, lifetime) = identity(game, target);
        let original_join = *join;
        assert!(original_join.is_joined());
        *lifetime = AttachmentLifetime::new(map.bind_index(&index, 1u32));
        let original_registration = lifetime.registration().unwrap();
        let mut tag = game.entity_nbt_in_level(target).unwrap();
        let Tag::List(mut coords) = tag.get("Pos").cloned().unwrap() else {
            panic!("saved position list")
        };
        let Tag::Double(x) = coords[0] else {
            panic!("saved position coordinate")
        };
        coords[0] = Tag::Double((f64::from_bits(x) + 1.0).to_bits());
        let moved = Tag::List(coords);
        set_key(&mut tag, "Pos", moved.clone());
        if matches!(target, Target::Frame(_)) {
            let Tag::IntArray(mut anchor) = tag.get("block_pos").cloned().unwrap() else {
                panic!("saved frame anchor")
            };
            anchor[0] += 1;
            set_key(&mut tag, "block_pos", Tag::IntArray(anchor));
        }
        game.apply_entity_nbt(target, tag).unwrap();
        assert_eq!(
            game.entity_nbt_in_level(target).unwrap().get("Pos"),
            Some(&moved)
        );
        match target {
            Target::Mob(id) => {
                let mob = game.mobs.iter().find(|mob| mob.id == id).unwrap();
                assert_eq!((mob.age, mob.invulnerable, mob.last_hurt), (17, 9, 2.0));
            }
            Target::Stand(id) => assert_eq!(
                game.armor_stands
                    .iter()
                    .find(|stand| stand.id == id)
                    .unwrap()
                    .age,
                49
            ),
            Target::Item(id) => assert_eq!(
                game.dropped
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap()
                    .bob_offset,
                2.25
            ),
            _ => {}
        }
        let (join, lifetime) = identity(game, target);
        assert_eq!(*join, original_join, "{kind} changed its join on data load");
        assert!(
            lifetime
                .registration()
                .is_some_and(|current| current.same_registration(&original_registration)),
            "{kind} lost its original owner registration"
        );
    });
}

#[test]
#[ignore = "daily"]
fn mob_nbt_follows_the_id_after_a_swap_and_removal() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon pig 8.5 65 8.5"));
        assert!(game.run_command("summon cow 9.5 65 8.5"));
        let pig = Target::Mob(game.mobs[0].id);
        game.mob_index.rebuild(&game.mobs);
        let saved = game.entity_nbt_in_level(pig).unwrap();
        assert_eq!(saved.get("id"), Some(&Tag::String("minecraft:pig".into())));

        // The cached slot now holds the cow, and the IDs are out of order.
        game.mobs.swap(0, 1);
        assert_eq!(game.entity_nbt_in_level(pig), Some(saved));
        game.mobs.remove(1);
        assert_eq!(game.entity_nbt_in_level(pig), None);
    });
}

#[test]
#[ignore = "daily"]
fn mob_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:pig");
}

#[test]
#[ignore = "daily"]
fn item_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:item");
}

#[test]
#[ignore = "daily"]
fn stand_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:armor_stand");
}

#[test]
#[ignore = "daily"]
fn frame_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:item_frame");
}

/// Loading saved fields must not reopen LivingEntity's damage cooldown. The
/// separate Entity immunity field remains writable through its saved NBT key.
#[test]
#[ignore = "daily"]
fn data_edits_keep_hit_cooldown_separate_from_saved_immunity() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon cow 8.5 65 8.5"));
        let id = game
            .mobs
            .iter()
            .find(|m| m.species() == horizon_client::mobs::Species::Cow)
            .unwrap()
            .id;
        let health = |game: &Game<'_>| game.mobs.iter().find(|m| m.id == id).unwrap().health;
        assert!(game.run_command("damage @e[type=cow,limit=1] 4 minecraft:generic"));
        assert_eq!(health(game), 6.0);
        assert!(game.run_command("data merge entity @e[type=cow,limit=1] {Silent:1b}"));
        assert!(!game.run_command("damage @e[type=cow,limit=1] 2 minecraft:generic"));
        assert_eq!(
            health(game),
            6.0,
            "a weaker hit during cooldown does no damage"
        );
        assert!(game.run_command("damage @e[type=cow,limit=1] 6 minecraft:generic"));
        assert_eq!(
            health(game),
            4.0,
            "a stronger hit only deals the difference"
        );
        assert!(game.run_command("data merge entity @e[type=cow,limit=1] {invulnerable_time:7}"));
        let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert_eq!(mob.invulnerable, 20);
        assert_eq!(mob.invulnerable_time, 7);
    });
}

/// `Entity.load` into a live rabbit merges through `setVariant`: merging an
/// ordinary rabbit to evil keeps the killer's goals on the resident's AI
/// (the copy-back of runtime AI must not discard the goals the load just
/// kitted), with armor 8 and the transient attack bonus 3 + 5.
#[test]
#[ignore = "daily"]
fn merging_an_ordinary_rabbit_to_evil_keeps_the_killer_goals() {
    use horizon_client::mobs::finalize::{Attr, base_value, has_transient_modifier, value};
    with_game(|game| {
        let raw = Tag::Compound(
            [
                ("id".into(), Tag::String("minecraft:rabbit".into())),
                (
                    "Pos".into(),
                    Tag::List(
                        [8.5_f64, 65.0, 8.5]
                            .map(|v| Tag::Double(v.to_bits()))
                            .to_vec(),
                    ),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let target = game
            .spawn_entity_from_nbt(raw)
            .expect("fixture rabbit loads");
        let Target::Mob(id) = target else {
            panic!("a mob target, got {target:?}");
        };
        {
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert_ne!(mob.extra.variant, horizon_client::mobs::rabbit::EVIL);
            assert!(!mob.ai.goals.has("MeleeAttack"));
        }
        let mut tag = game.entity_nbt_in_level(target).unwrap();
        set_key(&mut tag, "RabbitType", Tag::Int(99));
        game.apply_entity_nbt(target, tag).unwrap();
        let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert_eq!(mob.extra.variant, horizon_client::mobs::rabbit::EVIL);
        assert!(mob.ai.goals.has("MeleeAttack"), "the bite goal survives");
        assert!(mob.ai.targets.has("HurtByTarget"));
        assert!(mob.ai.targets.has("NearestTarget"));
        assert_eq!(base_value(mob, Attr::Armor), 8.0);
        assert_eq!(
            value(mob, Attr::AttackDamage),
            8.0,
            "base 3 plus the transient 5"
        );
        assert!(has_transient_modifier(
            mob,
            Attr::AttackDamage,
            "minecraft:evil"
        ));
    });
}

/// `Entity.load` into a live happy ghast runs `ageBoundaryReached`: one that becomes a baby flies
/// like a ghastling, and one that grows up has the adult's goals.
#[test]
#[ignore = "daily"]
fn a_happy_ghast_whose_age_is_edited_moves_like_its_age() {
    use horizon_client::{
        chunk::Chunk,
        mobs::{Species, nav::NavKind},
    };
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        let chunk = std::sync::Arc::new(Chunk::empty(0, 0));
        game.world.chunks.insert((0, 0), chunk);
        let at = horizon_core::position::ChunkPos::new(0, 0);
        game.block_ticks.add_empty_chunk(at).unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("summon happy_ghast 8.5 80 8.5"));
        for (age, nav, floats) in [(-24000, NavKind::Flying, false), (0, NavKind::Ground, true)] {
            let edit = format!("data merge entity @e[type=happy_ghast,limit=1] {{Age:{age}}}");
            game.tick_mobs().unwrap();
            assert!(game.run_command(&edit));
            game.tick_mobs().unwrap();
            let mut mobs = game.mobs.iter();
            let ghast = mobs.find(|m| m.species() == Species::HappyGhast).unwrap();
            assert_eq!(ghast.ai.nav.kind, nav, "Age {age}");
            assert_eq!(ghast.ai.goals.has("HappyGhastFloatGoal"), floats);
        }
    });
}
