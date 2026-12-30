use super::with_unticked_save as with_game;
use super::*;
use crate::game::commands::Target;

#[test]
#[ignore = "daily"]
fn valid_nonmob_rider_is_live_and_merge_does_not_adopt_passengers() {
    with_game(|game| {
        assert!(game.run_command("summon minecraft:pig 4.5 200 4.5 {UUID:[I;161,26,3,100],NoAI:1b,NoGravity:1b,PersistenceRequired:1b,Passengers:[{id:\"minecraft:armor_stand\",UUID:[I;161,26,3,200],NoGravity:1b}]}"));
        let parents: Vec<_> = game
            .mobs
            .iter()
            .filter(|m| game.persist.uuid_of(m.id) == Some([161, 26, 3, 100]))
            .map(|m| m.id)
            .collect();
        assert_eq!(parents.len(), 1, "one actually loaded parent");
        let riders: Vec<_> = game
            .armor_stands
            .iter()
            .filter(|a| game.persist.uuid_of(a.id) == Some([161, 26, 3, 200]))
            .map(|a| a.id)
            .collect();
        assert_eq!(
            riders.len(),
            1,
            "Java admits one live armor stand, not only a saved raw body"
        );
        game.run_command("scoreboard objectives add h161base dummy");
        game.run_command("scoreboard players set #r h161base -99");
        game.run_command("scoreboard players set #s h161base -99");
        game.run_command("execute store result score #r h161base store success score #s h161base as @e[nbt={UUID:[I;161,26,3,200]},limit=1] on vehicle if entity @s[nbt={UUID:[I;161,26,3,100]}]");
        assert_eq!(game.score.board.score("#r", "h161base").unwrap().value, 1);
        assert_eq!(game.score.board.score("#s", "h161base").unwrap().value, 1);
        assert!(game.run_command("data merge entity @e[nbt={UUID:[I;161,26,3,100]},limit=1] {CustomName:\"changed\",Passengers:[{id:\"minecraft:pig\",UUID:[I;161,26,3,900]}]}"));
        assert!(
            !game.persist.uuids.values().any(|v| *v == [161, 26, 3, 900]),
            "merge does not create input children"
        );
        game.run_command("scoreboard objectives add h161base dummy");
        game.run_command("scoreboard players set #r h161base -99");
        game.run_command("scoreboard players set #s h161base -99");
        game.run_command("execute store result score #r h161base store success score #s h161base as @e[nbt={UUID:[I;161,26,3,200]},limit=1] on vehicle if entity @s[nbt={UUID:[I;161,26,3,100]}]");
        assert_eq!(game.score.board.score("#r", "h161base").unwrap().value, 1);
        assert_eq!(game.score.board.score("#s", "h161base").unwrap().value, 1);
        let saved = game
            .command_target_nbt(Target::Mob(parents[0]))
            .expect("real live parent saves");
        let Some(Tag::List(children)) = saved.get("Passengers") else {
            panic!("live rider must save")
        };
        assert_eq!(children.len(), 1);
        assert_eq!(entity_nbt::uuid(&children[0]), Some([161, 26, 3, 200]));
        assert_eq!(
            entity_nbt::kind(&children[0]).as_deref(),
            Some("minecraft:armor_stand")
        );
    });
}

fn id(game: &Game<'_>, n: i32) -> Option<u32> {
    game.persist
        .uuids
        .iter()
        .find_map(|(&id, &u)| (u == [161, 26, 3, n] && game.passenger_present(id)).then_some(id))
}
/// The passengers' UUIDs; a missing mod's record is kept as it came, here without one.
fn child_uuids(tag: &Tag) -> Vec<i32> {
    match tag.get("Passengers") {
        Some(Tag::List(v)) => v
            .iter()
            .filter(|t| entity_nbt::kind(t).as_deref() != Some("missing:entity"))
            .map(|t| entity_nbt::uuid(t).unwrap()[3])
            .collect(),
        _ => Vec::new(),
    }
}
#[test]
#[ignore = "daily"]
fn admitted_families_load_merge_save_and_reload() {
    with_game(|g| {
        let cases: &[(&str, i32, &[i32], &[i32])] = &[
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,100],Tags:["h161family0"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,200],Tags:["h161family0_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b}]}"#,
                100,
                &[200],
                &[200],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,101],Tags:["h161family1"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:item",UUID:[I;161,26,3,201],Tags:["h161family1_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,Item:{id:"minecraft:stone",count:2}}]}"#,
                101,
                &[201],
                &[201],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,102],Tags:["h161family2"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:marker",UUID:[I;161,26,3,202],Tags:["h161family2_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b}]}"#,
                102,
                &[202],
                &[202],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,103],Tags:["h161family3"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:text_display",UUID:[I;161,26,3,203],Tags:["h161family3_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,text:"rider"}]}"#,
                103,
                &[203],
                &[203],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,104],Tags:["h161family4"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:oak_boat",UUID:[I;161,26,3,204],Tags:["h161family4_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b}]}"#,
                104,
                &[204],
                &[204],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,105],Tags:["h161family5"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:minecart",UUID:[I;161,26,3,205],Tags:["h161family5_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b}]}"#,
                105,
                &[205],
                &[205],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,106],Tags:["h161family6"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:experience_orb",UUID:[I;161,26,3,206],Tags:["h161family6_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,Value:3}]}"#,
                106,
                &[206],
                &[206],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,107],Tags:["h161family7"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:arrow",UUID:[I;161,26,3,207],Tags:["h161family7_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b}]}"#,
                107,
                &[207],
                &[207],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,108],Tags:["h161family8"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:tnt",UUID:[I;161,26,3,208],Tags:["h161family8_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,fuse:200s}]}"#,
                108,
                &[208],
                &[208],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,109],Tags:["h161family9"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:falling_block",UUID:[I;161,26,3,209],Tags:["h161family9_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,BlockState:{Name:"minecraft:stone"},Time:1}]}"#,
                109,
                &[209],
                &[209],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,110],Tags:["h161family10"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:item_frame",UUID:[I;161,26,3,210],Tags:["h161family10_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,Facing:2b,Fixed:1b}]}"#,
                110,
                &[210],
                &[210],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,111],Tags:["h161family11"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:painting",UUID:[I;161,26,3,211],Tags:["h161family11_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b,Facing:2b,variant:"minecraft:kebab"}]}"#,
                111,
                &[211],
                &[211],
            ),
            (
                r#"summon minecraft:armor_stand 4.5 200 4.5 {id:"minecraft:armor_stand",UUID:[I;161,26,3,300],Tags:["h161root0"],NoGravity:1b,Invulnerable:1b,Silent:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,400],Tags:["h161root0_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b},{id:"minecraft:pig",UUID:[I;161,26,3,500],Tags:["h161root0_c1"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b}]}"#,
                300,
                &[400, 500],
                &[400, 500],
            ),
            (
                r#"summon minecraft:marker 4.5 200 4.5 {id:"minecraft:marker",UUID:[I;161,26,3,301],Tags:["h161root1"],NoGravity:1b,Invulnerable:1b,Silent:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,401],Tags:["h161root1_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b},{id:"minecraft:pig",UUID:[I;161,26,3,501],Tags:["h161root1_c1"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b}]}"#,
                301,
                &[],
                &[],
            ),
            (
                r#"summon minecraft:text_display 4.5 200 4.5 {id:"minecraft:text_display",UUID:[I;161,26,3,302],Tags:["h161root2"],NoGravity:1b,Invulnerable:1b,Silent:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,402],Tags:["h161root2_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b},{id:"minecraft:pig",UUID:[I;161,26,3,502],Tags:["h161root2_c1"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b}]}"#,
                302,
                &[402, 502],
                &[402, 502],
            ),
            (
                r#"summon minecraft:item 4.5 200 4.5 {id:"minecraft:item",UUID:[I;161,26,3,303],Tags:["h161root3"],NoGravity:1b,Invulnerable:1b,Silent:1b,Item:{id:"minecraft:stone",count:1},Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,403],Tags:["h161root3_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b},{id:"minecraft:pig",UUID:[I;161,26,3,503],Tags:["h161root3_c1"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b}]}"#,
                303,
                &[403, 503],
                &[403, 503],
            ),
            (
                r#"summon minecraft:pig 4.5 200 4.5 {id:"minecraft:pig",UUID:[I;161,26,3,600],Tags:["h161null"],NoGravity:1b,Invulnerable:1b,Silent:1b,NoAI:1b,PersistenceRequired:1b,Passengers:[{id:"minecraft:player",UUID:[I;161,26,3,601],Tags:["h161null_c0"],NoGravity:1b,Invulnerable:1b,Silent:1b},{id:"minecraft:fishing_bobber",UUID:[I;161,26,3,602],Tags:["h161null_c1"],NoGravity:1b,Invulnerable:1b,Silent:1b},{id:"minecraft:armor_stand",UUID:[I;161,26,3,603],Tags:["h161null_c2"],NoGravity:1b,Invulnerable:1b,Silent:1b}]}"#,
                600,
                &[602, 603],
                &[603],
            ),
        ];
        for &(command, parent, live, saved) in cases {
            assert!(g.run_command(command), "{command}");
            let root = id(g, parent).expect("actual root");
            let children = g.ordered_live_passengers(root);
            assert_eq!(
                children
                    .iter()
                    .map(|id| g.persist.uuid_of(*id).unwrap()[3])
                    .collect::<Vec<_>>(),
                live,
                "live {parent}"
            );
            for &child in &children {
                assert_eq!(g.passenger_vehicle(child), Some(root));
            }
            let mut tracking = horizon_client::lan::entity::Riding::default();
            g.lan_riding(&[], &mut tracking);
            assert_eq!(
                tracking
                    .passengers
                    .get(&(root as i32))
                    .cloned()
                    .unwrap_or_default(),
                children.iter().map(|id| *id as i32).collect::<Vec<_>>()
            );

            let body = g
                .command_target_nbt(g.level_entity(root as i32).unwrap())
                .unwrap();
            eprintln!("h161 loaded parent={parent} body={body:?}");
            assert_eq!(child_uuids(&body), saved, "save {parent}");
            assert!(g.run_command(&format!("data merge entity @e[nbt={{UUID:[I;161,26,3,{parent}]}},limit=1] {{CustomName:\"changed{parent}\",Passengers:[{{id:\"minecraft:pig\",UUID:[I;161,26,3,900]}}]}}")));
            assert!(id(g, 900).is_none());
            assert_eq!(g.ordered_live_passengers(root), children);
            let body = g
                .command_target_nbt(g.level_entity(root as i32).unwrap())
                .unwrap();
            assert_eq!(child_uuids(&body), saved);
        }
        let keys = HashSet::from([(0, 0)]);
        let chunks = g.entity_chunks(&keys, true);
        eprintln!("h161 actual chunk payload={chunks:?}");
        g.world.loaded_entities.extend(
            chunks
                .into_iter()
                .map(|(key, tags)| (key, tags.into_iter().map(Into::into).collect())),
        );
        g.spawn_loaded_entities();
        for &(_, parent, _, saved) in cases {
            let root = id(g, parent).expect("reloaded root");
            let body = g
                .command_target_nbt(g.level_entity(root as i32).unwrap())
                .unwrap();
            assert_eq!(child_uuids(&body), saved, "reload {parent}");
            for &child in saved {
                assert_eq!(g.passenger_vehicle(id(g, child).unwrap()), Some(root));
            }
        }
    });
}
#[test]
#[ignore = "daily"]
fn nested_nonmob_tree_dismount_remove_and_root_vehicle() {
    with_game(|g| {
        assert!(g.run_command(r#"summon pig 4.5 200 4.5 {UUID:[I;161,26,3,700],NoAI:1b,NoGravity:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,701],NoGravity:1b,Passengers:[{id:"minecraft:item",UUID:[I;161,26,3,702],Item:{id:"minecraft:stone",count:2}}]},{id:"missing:entity"},{id:"minecraft:pig",UUID:[I;161,26,3,703],NoAI:1b}]}"#));
        let mut root = id(g, 700).unwrap();
        let mut stand = id(g, 701).unwrap();
        let mut item = id(g, 702).unwrap();
        assert_eq!(g.passenger_vehicle(item), Some(stand));
        let body = g.vehicle_tree_nbt(root).unwrap();
        assert_eq!(child_uuids(&body), vec![701, 703]);
        let Some(Tag::List(children)) = body.get("Passengers") else {
            panic!("children")
        };
        assert_eq!(child_uuids(&children[0]), vec![702]);
        // The missing mod's rider keeps its place in the tree.
        assert_eq!(children.len(), 3);
        assert_eq!(
            entity_nbt::kind(&children[1]).as_deref(),
            Some("missing:entity")
        );
        let (wrapper, parent, attach) = g.parent_vehicle_tag(Some(stand), &[]).unwrap();
        assert_eq!(parent, root);
        assert_eq!(attach, [161, 26, 3, 701]);
        assert_eq!(wrapper.get("Entity"), Some(&body));
        // Pinned EntityType.PIG passenger attachment, Entity's default zero
        // rider attachment, and ArmorStand's 1.975F height. This exercises the
        // seating phase directly: riders are seated once their root has ticked.
        g.creatures.ticked.insert(root);
        g.sync_riders();
        let seat = 200.0 + f64::from(0.86875_f32);
        assert_eq!(
            g.target_position(Target::Stand(stand)).unwrap(),
            [4.5, seat, 4.5]
        );
        assert_eq!(
            g.target_position(Target::Item(item)).unwrap(),
            [4.5, seat + f64::from(1.975_f32), 4.5]
        );
        g.remove_vehicle_tree(root);
        assert!(id(g, 700).is_none() && id(g, 701).is_none() && id(g, 702).is_none());
        let saved_player = Tag::compound([("RootVehicle", wrapper)]);
        stand = match g.restore_saved_vehicle([161, 26, 3, 701], Some(&saved_player)) {
            crate::game::persist::SavedVehicle::Restored(id) => id,
            other => panic!("the saved vehicle restores onto its attach: {other:?}"),
        };
        root = id(g, 700).unwrap();
        item = id(g, 702).unwrap();
        assert_eq!(g.passenger_vehicle(stand), Some(root));
        assert_eq!(g.passenger_vehicle(item), Some(stand));
        assert!(g.run_command("ride @e[nbt={UUID:[I;161,26,3,702]},limit=1] dismount"));
        assert_eq!(g.passenger_vehicle(item), None);
        assert!(g.run_command("kill @e[nbt={UUID:[I;161,26,3,701]},limit=1]"));
        assert!(!g.passenger_present(stand));
        assert!(g.passenger_present(item));
        assert_eq!(child_uuids(&g.vehicle_tree_nbt(root).unwrap()), vec![703]);
        g.remove_vehicle_tree(root);
        assert!(!g.passenger_present(root));
        assert!(g.passenger_present(item));
    });
}

/// `ServerPlayer.loadAndSpawnParentVehicle`: the saved tree spawns, its
/// Attach UUID is in neither the root nor the tree, so the vehicle and
/// its indirect passengers are discarded instead of left in the world.
#[test]
#[ignore = "daily"]
fn a_saved_vehicle_without_its_attach_discards_the_spawned_tree() {
    with_game(|g| {
        assert!(g.run_command(r#"summon pig 4.5 200 4.5 {UUID:[I;161,26,3,700],NoAI:1b,NoGravity:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,701],NoGravity:1b,Passengers:[{id:"minecraft:item",UUID:[I;161,26,3,702],Item:{id:"minecraft:stone",count:2}}]},{id:"missing:entity"},{id:"minecraft:pig",UUID:[I;161,26,3,703],NoAI:1b}]}"#));
        let root = id(g, 700).unwrap();
        let body = g.vehicle_tree_nbt(root).unwrap();
        // Scores and a team on the root and an indirect passenger: unloading
        // the tree for the setup below retains them (logout semantics), and
        // the discard on restore must clear both, as vanilla's `discard()`
        // destruction does.
        let root_holder = uuid_text([161, 26, 3, 700]);
        let item_holder = uuid_text([161, 26, 3, 702]);
        assert!(g.run_command("scoreboard objectives add discard_tree dummy"));
        assert!(g.run_command(&format!(
            "scoreboard players set {root_holder} discard_tree 7"
        )));
        assert!(g.run_command(&format!(
            "scoreboard players set {item_holder} discard_tree 3"
        )));
        assert!(g.run_command("team add discard_tree"));
        assert!(g.run_command(&format!("team join discard_tree {root_holder}")));
        assert!(g.run_command(&format!("team join discard_tree {item_holder}")));
        g.remove_vehicle_tree(root);
        assert!(id(g, 700).is_none() && id(g, 701).is_none());
        assert_eq!(
            g.score
                .board
                .score(&root_holder, "discard_tree")
                .map(|score| score.value),
            Some(7),
            "unloading retains the root's score"
        );
        assert!(g.score.board.players_team(&root_holder).is_some());
        // Attach 699 is in neither the root (700) nor its passengers.
        let saved_player =
            Tag::compound([("RootVehicle", root_vehicle_tag([161, 26, 3, 699], body))]);
        match g.restore_saved_vehicle([161, 26, 3, 699], Some(&saved_player)) {
            crate::game::persist::SavedVehicle::Discarded => {}
            other => panic!("the attachless tree is discarded: {other:?}"),
        }
        for n in [700, 701, 702, 703] {
            assert!(
                id(g, n).is_none() && g.vehicle_by_uuid([161, 26, 3, n]).is_none(),
                "passenger {n} of the discarded tree is gone"
            );
        }
        for holder in [&root_holder, &item_holder] {
            assert!(
                g.score.board.score(holder, "discard_tree").is_none(),
                "the discard clears {holder}'s score"
            );
            assert!(
                g.score.board.players_team(holder).is_none(),
                "the discard clears {holder}'s team"
            );
        }
    });
}

/// The other half of `loadAndSpawnParentVehicle`'s attach search: a tree
/// that was already in the world (not spawned by this restore) cannot be
/// discarded — its Attach may still load with its passengers, so the
/// restore stays retryable and the tree is left untouched.
#[test]
#[ignore = "daily"]
fn a_saved_vehicle_already_in_the_world_without_its_attach_is_retried_not_discarded() {
    with_game(|g| {
        assert!(g.run_command(r#"summon pig 4.5 200 4.5 {UUID:[I;161,26,3,710],NoAI:1b,NoGravity:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,711],NoGravity:1b}]}"#));
        let root = id(g, 710).unwrap();
        let body = g.vehicle_tree_nbt(root).unwrap();
        // Attach 709 is in neither the root (710) nor its passenger, and
        // the tree stays in the world: this restore spawned nothing.
        let saved_player =
            Tag::compound([("RootVehicle", root_vehicle_tag([161, 26, 3, 709], body))]);
        match g.restore_saved_vehicle([161, 26, 3, 709], Some(&saved_player)) {
            crate::game::persist::SavedVehicle::Retry => {}
            other => panic!("the pre-existing attachless tree is retried: {other:?}"),
        }
        for n in [710, 711] {
            assert!(
                id(g, n).is_some() && g.vehicle_by_uuid([161, 26, 3, n]).is_some(),
                "passenger {n} of the pre-existing tree is left in the world"
            );
        }
    });
}

/// A non-mob, non-boat, non-cart root vehicle (such as an armor stand) and any
/// such passenger in a ridden vehicle tree keep their saved `horizon:attachments`
/// across `RootVehicle` save and restore.
#[test]
#[ignore = "daily"]
fn a_ridden_armor_stand_and_passenger_keep_their_attachments() {
    use horizon_mod_runtime::attachments::{
        ATTACHMENTS_KEY, AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
    };
    static MARK: AttachmentType<i32> = AttachmentType {
        namespace: "test",
        name: "mark",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("n".into(), Tag::Int(*n))].into()),
            decode: |c| match c.get(&"n".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    with_game(|g| {
        assert!(g.run_command(r#"summon armor_stand 4.5 200 4.5 {UUID:[I;161,26,3,720],NoGravity:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,721],NoGravity:1b}]}"#));
        let stand = id(g, 720).unwrap();
        let rider = id(g, 721).unwrap();
        let mut stand_data = Attachments::default();
        MARK.set(&mut stand_data, Holder::Level, 42).unwrap();
        g.entity_attachments.insert(stand, stand_data);
        let mut rider_data = Attachments::default();
        MARK.set(&mut rider_data, Holder::Level, 99).unwrap();
        g.entity_attachments.insert(rider, rider_data);

        let (wrapper, root, attach) = g.parent_vehicle_tag(Some(stand), &[]).unwrap();
        assert_eq!(root, stand);
        assert_eq!(attach, [161, 26, 3, 720]);
        let entity_tag = wrapper.get("Entity").unwrap();
        assert!(entity_tag.get(ATTACHMENTS_KEY).is_some());

        g.remove_vehicle_tree(root);
        assert!(id(g, 720).is_none() && id(g, 721).is_none());

        let saved_player = Tag::compound([("RootVehicle", wrapper)]);
        let restored_stand = match g.restore_saved_vehicle(attach, Some(&saved_player)) {
            crate::game::persist::SavedVehicle::Restored(id) => id,
            other => panic!("the saved armor stand vehicle restores: {other:?}"),
        };
        let restored_rider = id(g, 721).unwrap();
        let stand_map = g.entity_attachments.get_mut(&restored_stand).unwrap();
        assert_eq!(MARK.get(stand_map, Holder::Level), Ok(42));
        let rider_map = g.entity_attachments.get_mut(&restored_rider).unwrap();
        assert_eq!(MARK.get(rider_map, Holder::Level), Ok(99));
    });
}

#[test]
#[ignore = "daily"]
fn cold_registry_nonmob_uuid_collision_refuses_the_entire_tree() {
    with_game(|g| {
        let tag = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:armor_stand",UUID:[I;161,26,3,800],Pos:[4.5d,200d,4.5d]}"#,
        )
        .unwrap();
        assert!(!g.entity_types_loaded(), "cold registry precondition");
        g.load_listed(
            "minecraft:armor_stand",
            Some([161, 26, 3, 800]),
            None,
            tag.0,
        )
        .unwrap();
        let before = id(g, 800).unwrap();
        assert!(!g.run_command(r#"summon pig 4.5 200 4.5 {UUID:[I;161,26,3,801],Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,800]}]}"#));
        assert!(id(g, 801).is_none());
        assert_eq!(id(g, 800), Some(before));
    });
}

#[test]
#[ignore = "daily"]
fn registered_nosave_riders_are_live_but_not_serialized_or_vehicles() {
    with_game(|g| {
        for (i, kind) in ["leash_knot", "lightning_bolt"].iter().enumerate() {
            let n = 850 + i as i32 * 10;
            assert!(g.run_command(&format!("summon pig 4.5 200 4.5 {{UUID:[I;161,26,3,{n}],NoAI:1b,NoGravity:1b,Passengers:[{{id:\"minecraft:{kind}\",UUID:[I;161,26,3,{}]}}]}}",n+1)));
            let parent = id(g, n).unwrap();
            let child = id(g, n + 1).unwrap();
            assert_eq!(g.passenger_vehicle(child), Some(parent));
            assert!(child_uuids(&g.vehicle_tree_nbt(parent).unwrap()).is_empty());
            assert!(g.run_command(&format!("summon {kind} 7 200 7 {{UUID:[I;161,26,3,{}],Passengers:[{{id:\"minecraft:pig\",UUID:[I;161,26,3,{}]}}]}}",n+2,n+3)));
            if *kind == "lightning_bolt" {
                // `SummonCommand` with NBT spawns the transient bolt its
                // factory makes, not a loaded entity: live under its UUID
                // for its flashes, with no command target standing for it.
                assert!(g.bolts.iter().any(|b| b.uuid == Some([161, 26, 3, n + 2])));
            } else {
                assert!(id(g, n + 2).is_some());
            }
            assert!(id(g, n + 3).is_none());
        }
        let chunks = g.entity_chunks(&HashSet::from([(0, 0)]), true);
        g.world.loaded_entities.extend(
            chunks
                .into_iter()
                .map(|(key, tags)| (key, tags.into_iter().map(Into::into).collect())),
        );
        g.spawn_loaded_entities();
        for n in [850, 860] {
            assert!(id(g, n).is_some());
            for offset in [1, 2, 3] {
                assert!(id(g, n + offset).is_none());
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn nested_tree_transfer_keeps_uuid_order_and_clears_source_level() {
    with_game(|g| {
        assert!(g.run_command(r#"summon pig 4.5 200 4.5 {UUID:[I;161,26,3,910],NoAI:1b,NoGravity:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,911],NoGravity:1b,Passengers:[{id:"minecraft:item",UUID:[I;161,26,3,912],NoGravity:1b,Item:{id:"minecraft:stone",count:2}}]}]}"#));
        let root = id(g, 910).unwrap();
        assert!(
            g.teleport_vehicle_across(
                Target::Mob(root),
                crate::game::Dim::Nether,
                [8.5, 200.0, 8.5],
                None,
                false,
                crate::game::vehicle_teleport::TeleportMotion::Stop,
            )
            .unwrap()
        );
        g.enter_level(crate::game::Dim::Nether).unwrap();
        let (root, stand, item) = (
            id(g, 910).unwrap(),
            id(g, 911).unwrap(),
            id(g, 912).unwrap(),
        );
        assert_eq!(g.passenger_vehicle(stand), Some(root));
        assert_eq!(g.passenger_vehicle(item), Some(stand));
        assert_eq!(child_uuids(&g.vehicle_tree_nbt(root).unwrap()), vec![911]);
        for target in [Target::Mob(root), Target::Stand(stand), Target::Item(item)] {
            assert_eq!(g.target_position(target).unwrap(), [8.5, 200.0, 8.5]);
        }
        g.enter_level(crate::game::Dim::Overworld).unwrap();
        assert!(id(g, 910).is_none() && id(g, 911).is_none() && id(g, 912).is_none());
        g.enter_level(crate::game::Dim::Nether).unwrap();
        assert_eq!(g.passenger_vehicle(item), Some(stand));
        g.enter_level(crate::game::Dim::Overworld).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn nosave_riders_transfer_live_without_becoming_saved() {
    with_game(|g| {
        for (i, kind) in ["leash_knot", "lightning_bolt"].iter().enumerate() {
            let n = 940 + i as i32 * 10;
            assert!(g.run_command(&format!("summon pig 4.5 200 4.5 {{UUID:[I;161,26,3,{n}],NoAI:1b,NoGravity:1b,Passengers:[{{id:\"minecraft:{kind}\",UUID:[I;161,26,3,{}]}}]}}",n+1)));
            let root = id(g, n).unwrap();
            let child = id(g, n + 1).unwrap();
            assert_eq!(g.passenger_vehicle(child), Some(root));
            assert!(
                g.teleport_vehicle_across(
                    Target::Mob(root),
                    crate::game::Dim::Nether,
                    [8.5, 200.0, 8.5],
                    None,
                    false,
                    crate::game::vehicle_teleport::TeleportMotion::Stop,
                )
                .unwrap()
            );
            g.enter_level(crate::game::Dim::Nether).unwrap();
            let root = id(g, n).unwrap();
            let child = id(g, n + 1)
                .expect("Java transfers the live noSave rider; a disk-save tree is insufficient");
            assert_eq!(g.passenger_vehicle(child), Some(root));
            assert!(child_uuids(&g.vehicle_tree_nbt(root).unwrap()).is_empty());
            g.enter_level(crate::game::Dim::Overworld).unwrap();
            assert!(id(g, n).is_none() && id(g, n + 1).is_none());
            assert!(g.run_command(&format!(
                "summon {kind} 6.5 200 6.5 {{UUID:[I;161,26,3,{}]}}",
                n + 2
            )));
            if *kind == "lightning_bolt" {
                // A summoned bolt is the transient entity vanilla spawns:
                // no command target stands for it, so there is no tree to
                // transfer. It is live under its UUID until its flashes
                // expire it, and never saved (the save side is
                // `registered_nosave_riders_are_live_but_not_serialized_or_vehicles`).
                assert!(g.bolts.iter().any(|b| b.uuid == Some([161, 26, 3, n + 2])));
            } else {
                let root = id(g, n + 2).unwrap();
                let target = g.level_entity(root as i32).unwrap();
                assert!(
                    g.teleport_vehicle_across(
                        target,
                        crate::game::Dim::Nether,
                        [9.5, 200.0, 9.5],
                        None,
                        false,
                        crate::game::vehicle_teleport::TeleportMotion::Stop,
                    )
                    .unwrap()
                );
                g.enter_level(crate::game::Dim::Nether).unwrap();
                assert!(id(g, n + 2).is_some());
                g.enter_level(crate::game::Dim::Overworld).unwrap();
                assert!(id(g, n + 2).is_none());
            }
        }
    });
}

fn passenger_record(kind: &str, uuid: i32, passengers: Vec<Tag>) -> Tag {
    let mut tag = Tag::compound([
        (
            "id",
            Tag::String(format!("minecraft:{kind}").as_str().into()),
        ),
        ("UUID", Tag::IntArray(vec![161, 26, 3, uuid])),
        ("identity", Tag::Int(uuid)),
        ("NoAI", Tag::Byte(1)),
        ("NoGravity", Tag::Byte(1)),
        ("PersistenceRequired", Tag::Byte(1)),
        (
            "Pos",
            Tag::List(
                [4.5_f64, 200.0, 4.5]
                    .map(|value| Tag::Double(value.to_bits()))
                    .to_vec(),
            ),
        ),
    ]);
    add_passengers(&mut tag, passengers);
    tag
}

#[test]
#[ignore = "daily"]
fn mixed_riders_keep_load_order_and_offlevel_descendants_through_chunk_reload() {
    with_game(|game| {
        game.spawn_loaded_entity((0, 0), passenger_record("cow", 982, vec![]), None);
        let root = passenger_record(
            "pig",
            980,
            vec![
                passenger_record("armor_stand", 981, vec![]),
                passenger_record(
                    "cow",
                    982,
                    vec![passenger_record("armor_stand", 983, vec![])],
                ),
                passenger_record("oak_boat", 984, vec![passenger_record("cow", 985, vec![])]),
                passenger_record("minecart", 986, vec![]),
            ],
        );
        game.spawn_loaded_entity((0, 0), root, None);
        for round in 0..2 {
            let root = id(game, 980).unwrap();
            let body = game.vehicle_tree_nbt(root).unwrap();
            assert_eq!(child_uuids(&body), [981, 982, 984, 986]);
            let Some(Tag::List(children)) = body.get("Passengers") else {
                panic!("mixed riders must serialize")
            };
            assert_eq!(child_uuids(&children[1]), [983]);
            assert_eq!(child_uuids(&children[2]), [985]);
            let rejected = game.mob_passenger_ids(root)[0];
            assert!(game.persist.off_level.contains_key(&rejected));
            assert_eq!(game.mob_object(rejected).unwrap().extra.mount, Some(root));
            assert_eq!(
                game.passenger_vehicle(id(game, 983).unwrap()),
                Some(rejected)
            );
            assert_eq!(game.passenger_tree(root).len(), 7, "no duplicate riders");
            assert_eq!(
                game.ordered_live_passengers(root)
                    .into_iter()
                    .map(|id| game.persist.uuid_of(id).unwrap()[3])
                    .collect::<Vec<_>>(),
                [981, 984, 986],
            );
            if round == 0 {
                let chunks = game.entity_chunks(&HashSet::from([(0, 0)]), true);
                for (key, tags) in chunks {
                    game.world.queue_entity_nbt(key, tags);
                }
                game.spawn_loaded_entities();
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn mixed_transfer_pairs_runtime_state_with_exact_objects_not_uuid_or_mob_vec_order() {
    use horizon_mod_runtime::attachments::{AttachmentType, Attachments, Holder};

    with_game(|game| {
        let runtime = AttachmentType {
            namespace: "test",
            name: "passenger_identity",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        let mut first = passenger_record("cow", 993, vec![]);
        let mut second = first.clone();
        if let Tag::Compound(fields) = &mut first {
            fields.insert("identity".into(), Tag::Int(9930));
        }
        if let Tag::Compound(fields) = &mut second {
            fields.insert("identity".into(), Tag::Int(9931));
        }
        let root = passenger_record(
            "pig",
            990,
            vec![
                passenger_record(
                    "armor_stand",
                    991,
                    vec![passenger_record("cow", 992, vec![])],
                ),
                first,
                second,
                passenger_record("leash_knot", 994, vec![]),
                passenger_record(
                    "oak_boat",
                    995,
                    vec![passenger_record("armor_stand", 996, vec![])],
                ),
                passenger_record("minecart", 997, vec![]),
            ],
        );
        game.spawn_loaded_entity((0, 0), root, None);
        let root = id(game, 990).unwrap();
        let sources = game.passenger_tree(root);
        assert_eq!(sources.len(), 9);
        for &source in &sources {
            let Some(Tag::Int(identity)) = game.persist.raw[&source].get("identity") else {
                panic!("source object identity")
            };
            let mut map = Attachments::default();
            runtime
                .set(&mut map, Holder::Entity(source), *identity)
                .unwrap();
            game.entity_attachments.insert(source, map);
        }
        // Resident storage order is deliberately unrelated to the saved graph.
        let count = game.mobs.len();
        for index in 0..count / 2 {
            game.mobs.swap(index, count - 1 - index);
        }
        assert!(
            game.teleport_vehicle_across(
                Target::Mob(root),
                crate::game::Dim::Nether,
                [8.5, 200.0, 8.5],
                None,
                false,
                crate::game::vehicle_teleport::TeleportMotion::Stop,
            )
            .unwrap()
        );
        game.enter_level(crate::game::Dim::Nether).unwrap();
        let root = id(game, 990).unwrap();
        let restored = game.passenger_tree(root);
        assert_eq!(
            restored.len(),
            sources.len(),
            "every live object transfers once"
        );
        let identities = restored
            .iter()
            .map(|id| {
                let Some(Tag::Int(identity)) = game.persist.raw[id].get("identity") else {
                    panic!("restored object identity")
                };
                let map = game.entity_attachments.get_mut(id).unwrap();
                assert_eq!(runtime.get(map, Holder::Entity(*id)), Ok(*identity));
                *identity
            })
            .collect::<HashSet<_>>();
        assert_eq!(
            identities,
            HashSet::from([990, 991, 992, 9930, 9931, 994, 995, 996, 997])
        );
        let children = game
            .ordered_passenger_slots(root)
            .into_iter()
            .map(|slot| match slot {
                PassengerSlot::Live(id) => game.persist.uuid_of(id).unwrap()[3],
                PassengerSlot::Saved(_) => panic!("every transferred rider is an object"),
            })
            .collect::<Vec<_>>();
        assert_eq!(children, [991, 993, 993, 994, 995, 997]);
        assert_eq!(
            game.ordered_passenger_slots(root)
                .into_iter()
                .map(|slot| match slot {
                    PassengerSlot::Live(id) => match game.persist.raw[&id].get("identity") {
                        Some(Tag::Int(identity)) => *identity,
                        _ => panic!("restored rider identity"),
                    },
                    PassengerSlot::Saved(_) => panic!("every transferred rider is an object"),
                })
                .collect::<Vec<_>>(),
            [991, 9930, 9931, 994, 995, 997],
            "duplicate-UUID objects retain their distinct positions in the live graph",
        );
        assert_eq!(
            child_uuids(&game.vehicle_tree_nbt(root).unwrap()),
            [991, 993, 993, 995, 997],
            "noSave riders transfer but remain excluded from disk saves",
        );
        assert_eq!(
            restored
                .iter()
                .filter(|id| game.persist.off_level.contains_key(*id))
                .count(),
            1,
            "duplicate UUIDs retain distinct rider objects, not duplicate residents",
        );
        game.enter_level(crate::game::Dim::Overworld).unwrap();
        assert!(
            sources
                .into_iter()
                .all(|id| !game.passenger_object_present(id))
        );
    });
}

#[test]
#[ignore = "daily"]
fn dismount_and_reboard_appends_a_loaded_mob_after_existing_mixed_riders() {
    with_game(|game| {
        let root = passenger_record(
            "pig",
            1000,
            vec![
                passenger_record("cow", 1001, vec![]),
                passenger_record("armor_stand", 1002, vec![]),
                passenger_record("cow", 1003, vec![]),
            ],
        );
        game.spawn_loaded_entity((0, 0), root, None);
        let root = id(game, 1000).unwrap();
        let rider = id(game, 1001).unwrap();
        assert_eq!(
            child_uuids(&game.vehicle_tree_nbt(root).unwrap()),
            [1001, 1002, 1003],
        );
        game.dismount_mob(rider);
        game.ride_mount(Target::Mob(rider), Target::Mob(root))
            .unwrap();
        assert_eq!(
            child_uuids(&game.vehicle_tree_nbt(root).unwrap()),
            [1002, 1003, 1001],
            "boarding again appends the rider instead of reviving its old slot",
        );
        assert_eq!(
            game.ordered_live_passengers(root),
            [id(game, 1002).unwrap(), id(game, 1003).unwrap(), rider],
        );
    });
}

#[test]
#[ignore = "daily"]
fn saved_nonmob_slot_takes_destination_admission_without_moving_its_uuid_owner() {
    with_game(|game| {
        game.spawn_loaded_entity((0, 0), passenger_record("armor_stand", 1011, vec![]), None);
        let original = id(game, 1011).unwrap();
        let root = passenger_record(
            "pig",
            1010,
            vec![passenger_record(
                "armor_stand",
                1011,
                vec![passenger_record("cow", 1012, vec![])],
            )],
        );
        game.spawn_loaded_entity((0, 0), root, None);
        let root = id(game, 1010).unwrap();
        assert!(game.ordered_live_passengers(root).is_empty());
        assert!(id(game, 1012).is_none());
        assert!(
            game.teleport_vehicle_across(
                Target::Mob(root),
                crate::game::Dim::Nether,
                [8.5, 200.0, 8.5],
                None,
                false,
                crate::game::vehicle_teleport::TeleportMotion::Stop,
            )
            .unwrap()
        );
        game.enter_level(crate::game::Dim::Nether).unwrap();
        let root = id(game, 1010).unwrap();
        let stand = id(game, 1011).unwrap();
        let cow = id(game, 1012).unwrap();
        assert_ne!(stand, original);
        assert_eq!(game.passenger_vehicle(stand), Some(root));
        assert_eq!(game.passenger_vehicle(cow), Some(stand));
        assert_eq!(game.passenger_tree(root).len(), 3);
        game.enter_level(crate::game::Dim::Overworld).unwrap();
        assert_eq!(id(game, 1011), Some(original));
        assert!(id(game, 1010).is_none() && id(game, 1012).is_none());
    });
}

#[path = "completion_tests/generic_seating_tests.rs"]
mod generic_seating_tests;

/// Every entity family an unload sweep removes is reported as unloading to its chunk.
#[test]
#[ignore = "daily"]
fn chunk_unload_reports_unloaded_to_chunk_for_every_removed_family() {
    use std::sync::{Arc, Mutex};
    struct Observer(Arc<Mutex<Vec<(u32, mod_api::LeaveReason)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observer {
        fn entity_leave_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityLeaveLevelEvent<'_>,
        ) {
            self.0.lock().unwrap().push((event.entity, event.reason));
        }
    }
    let heard: Arc<Mutex<Vec<(u32, mod_api::LeaveReason)>>> = Arc::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "leave-observer",
        Box::new(Observer(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|g| {
            g.native_joins_skip();
            let chunk = (0, 0);
            let saved = |kind: &str, n: i32, at: [f64; 3], extra: Vec<(&str, Tag)>| {
                let mut fields = vec![
                    ("id", Tag::String(kind.into())),
                    ("UUID", Tag::IntArray(vec![2703, 0, 0, n])),
                    (
                        "Pos",
                        Tag::List(at.into_iter().map(|v| Tag::Double(v.to_bits())).collect()),
                    ),
                ];
                fields.extend(extra);
                Tag::compound(fields)
            };
            g.world.chunks.insert(chunk, Arc::new(Chunk::empty(0, 0)));
            g.world.queue_entity_nbt(
                chunk,
                vec![
                    saved(
                        "minecraft:experience_orb",
                        1,
                        [1.5, 70.0, 1.5],
                        vec![("Value", Tag::Short(5)), ("Count", Tag::Int(1))],
                    ),
                    saved("minecraft:end_crystal", 2, [2.5, 70.0, 2.5], vec![]),
                    saved("minecraft:tnt", 3, [3.5, 70.0, 3.5], vec![]),
                ],
            );
            g.spawn_loaded_entities();
            g.native_joins_flush(false, 0);
            assert_eq!(g.orbs.len(), 1);
            assert_eq!(g.crystals.len(), 1);
            assert_eq!(g.tnts.len(), 1);
            let ids = [g.orbs[0].id, g.crystals[0].id, g.tnts[0].id];
            heard.lock().unwrap().clear();
            g.entity_chunks(&HashSet::from([chunk]), true);
            g.native_leaves_flush();
            let heard = heard.lock().unwrap().clone();
            for id in ids {
                assert_eq!(
                    heard.iter().find(|(heard_id, _)| *heard_id == id),
                    Some(&(id, mod_api::LeaveReason::UnloadedToChunk))
                );
            }
        });
    });
}

/// A restored vehicle tree discarded for want of its attach leaves as discarded, not unloaded.
#[test]
#[ignore = "daily"]
fn a_discarded_spawned_tree_reports_discarded_leave_reason() {
    use std::sync::{Arc, Mutex};
    struct Observer(Arc<Mutex<Vec<(u32, mod_api::LeaveReason)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observer {
        fn entity_leave_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityLeaveLevelEvent<'_>,
        ) {
            self.0.lock().unwrap().push((event.entity, event.reason));
        }
    }
    let heard: Arc<Mutex<Vec<(u32, mod_api::LeaveReason)>>> = Arc::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "leave-observer",
        Box::new(Observer(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|g| {
            g.native_joins_skip();
            assert!(g.run_command(r#"summon pig 4.5 200 4.5 {UUID:[I;161,26,3,700],NoAI:1b,NoGravity:1b,Passengers:[{id:"minecraft:armor_stand",UUID:[I;161,26,3,701],NoGravity:1b,Passengers:[{id:"minecraft:item",UUID:[I;161,26,3,702],Item:{id:"minecraft:stone",count:2}}]},{id:"missing:entity"},{id:"minecraft:pig",UUID:[I;161,26,3,703],NoAI:1b}]}"#));
            let root = id(g, 700).unwrap();
            let body = g.vehicle_tree_nbt(root).unwrap();
            g.native_joins_flush(false, 0);
            g.remove_vehicle_tree(root);
            g.native_leaves_flush();
            heard.lock().unwrap().clear();
            let saved_player =
                Tag::compound([("RootVehicle", root_vehicle_tag([161, 26, 3, 699], body))]);
            match g.restore_saved_vehicle([161, 26, 3, 699], Some(&saved_player)) {
                crate::game::persist::SavedVehicle::Discarded => {}
                other => panic!("the attachless tree is discarded: {other:?}"),
            }
            g.native_leaves_flush();
            let heard = heard.lock().unwrap().clone();
            assert!(!heard.is_empty());
            assert!(
                heard
                    .iter()
                    .all(|(_, reason)| *reason == mod_api::LeaveReason::Discarded),
                "{heard:?}"
            );
        });
    });
}

/// ServerPlayer.saveParentVehicle and loadAndSpawnParentVehicle round-trip
/// AbstractBoat's leash, with a block position for a knot or a holder UUID.
#[test]
#[ignore = "daily"]
fn ridden_boat_leash_survives_player_save_and_return() {
    use horizon_client::mobs::leash::Holder;

    with_game(|g| {
        g.level.player_uuid = Some([161, 26, 3, 1]);
        assert!(g.run_command("setblock 3 200 3 oak_fence"));
        assert!(g.run_command("summon pig 4 200 4 {UUID:[I;161,26,3,2],NoAI:1b}"));
        assert!(g.run_command("summon oak_boat 5 200 4 {UUID:[I;161,26,3,3]}"));
        let pig = g.mob_by_uuid([161, 26, 3, 2]).unwrap();
        let boat = g.boat_by_uuid([161, 26, 3, 3]).unwrap();
        let uuid = |n| Tag::compound([("UUID", Tag::IntArray(vec![161, 26, 3, n]))]);
        for (holder, expected) in [
            (Holder::Knot([3, 200, 3]), Tag::IntArray(vec![3, 200, 3])),
            (Holder::Player, uuid(1)),
            (Holder::Mob(pig), uuid(2)),
            (Holder::Boat(boat), uuid(3)),
        ] {
            assert!(g.run_command("summon oak_boat 4 200 3"));
            let index = g.boats.len() - 1;
            let root = g.boats[index].id;
            g.boats.update(index, |b| b.leash = Some(holder));
            let (vehicle, _, attach) = g.parent_vehicle_tag(Some(root), &[]).unwrap();
            assert_eq!(vehicle.get("Entity").unwrap().get("leash"), Some(&expected));
            let player = Tag::compound([("RootVehicle", vehicle)]);
            g.remove_vehicle_tree(root);
            let SavedVehicle::Restored(id) = g.restore_saved_vehicle(attach, Some(&player)) else {
                panic!("could not restore boat with {holder:?}");
            };
            let mut restored = g.boat_object(id).unwrap().clone();
            g.tick_boat_leash(&mut restored);
            assert_eq!(restored.leash, Some(holder));
            assert_eq!(restored.leash_pending, None);
        }
    });
}

#[test]
#[ignore = "daily"]
fn off_level_boat_keeps_pending_leash_in_saves_and_transfers() {
    use horizon_client::mobs::leash::Pending;

    with_game(|g| {
        g.next_entity += 1;
        let id = g.next_entity;
        let mut boat =
            crate::game::boats::Boat::new(id, "oak".into(), Vec3::new(4.0, 200.0, 3.0), 0.0);
        boat.leash_pending = Some(Pending::Uuid([161, 26, 3, 4]));
        g.persist.off_level.insert(id, OffLevel::Boat(boat));
        let expected = Tag::compound([("UUID", Tag::IntArray(vec![161, 26, 3, 4]))]);
        let saved = g.vehicle_tree_nbt(id).unwrap();
        let (transferred, _) = g.take_vehicle_tree_transfer(id).unwrap();
        assert_eq!(transferred.get("leash"), Some(&expected));
        assert_eq!(saved.get("leash"), Some(&expected));
    });
}

/// `ItemStack.CODEC` leaves out what it cannot decode as an entity loads; a mob whose record has
/// to stay as saved keeps it.
#[test]
#[ignore = "daily"]
fn saved_items_are_decoded_only_as_their_entity_loads() {
    with_game(|game| {
        let record = |kind: &str, uuid: i32, at: &str, components: &str| {
            horizon_core::nbt::parse_snbt(&format!(
                r#"{{id:"{kind}",{at}UUID:[I;161,26,3,{uuid}],equipment:{{head:{{id:"minecraft:bat_spawn_egg",count:3{components}}}}}}}"#
            ))
            .unwrap()
            .0
        };
        let old = r#",components:{"minecraft:entity_data":{id:"Bat"}}"#;
        let pos = "Pos:[4.5d,200.0d,4.5d],";
        game.spawn_loaded_entity((0, 0), record("minecraft:armor_stand", 700, pos, old), None);
        let stand = game.armor_stands.last().expect("the stand loads").id;
        let saved = game.command_target_nbt(Target::Stand(stand)).unwrap();
        assert_eq!(
            saved.get("equipment"),
            record("minecraft:armor_stand", 700, pos, "").get("equipment")
        );

        // Of two riders, the one whose UUID is taken does not load and stays as saved.
        let riders = [700, 703].map(|uuid| record("minecraft:armor_stand", uuid, pos, old));
        let pig = passenger_record("pig", 702, riders.to_vec());
        game.spawn_loaded_entity((0, 0), pig, None);
        let pig = id(game, 702).expect("the pig loads");
        let saved = game.command_target_nbt(Target::Mob(pig)).unwrap();
        let Some(Tag::List(riders)) = saved.get("Passengers") else {
            panic!("both riders are saved");
        };
        for (rider, components) in [(700, old), (703, "")] {
            let saved = riders
                .iter()
                .find(|tag| entity_nbt::uuid(tag) == Some([161, 26, 3, rider]))
                .expect("a saved rider");
            assert_eq!(
                saved.get("equipment"),
                record("minecraft:armor_stand", rider, pos, components).get("equipment")
            );
        }

        // A mob without a position waits for chunk (0, 0).
        game.world.chunks.remove(&(0, 0));
        let waiting = record("minecraft:zombie", 701, "", old);
        game.spawn_loaded_entity((3, 3), waiting.clone(), None);
        assert_eq!(game.persist.unknown.get(&(3, 3)), Some(&vec![waiting]));
    });
}
