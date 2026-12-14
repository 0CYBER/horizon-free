//! `/data merge` on a live lingering cloud updates the resident `Breath`
//! (`AreaEffectCloud.readAdditionalSaveData`) while keeping its entity ID,
//! join order, UUID, dragon-breath flag, and runtime attribution.
use super::saved_tag_tests::with_command_game;
use super::*;

const CLOUD: &str = "00001234-0000-0000-0000-00000000000c";
const CLOUD_UUID: [i32; 4] = [4660, 0, 0, 12];

fn say(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter().map(horizon_client::text::Text::plain).collect(),
    )
}

#[test]
#[ignore = "daily"]
fn data_merge_updates_live_lingering_cloud_and_keeps_identity() {
    with_command_game("cloud-merge-live", |game| {
        assert!(game.run_command(
            "summon minecraft:area_effect_cloud 4.5 200 4.5 {UUID:[I;4660,0,0,12],Radius:2.0f,Duration:100}"
        ));
        let Some(Target::Cloud(id)) = game.target_with_uuid(CLOUD_UUID) else {
            panic!("summoned area_effect_cloud is a live cloud target");
        };
        let before = game
            .breath_clouds
            .iter()
            .find(|c| c.id == id)
            .expect("resident cloud exists");
        let join = before.join;
        assert_eq!(before.radius, 2.0);
        assert_eq!(before.duration, 100);

        assert!(game.run_command(&format!(
            "data merge entity {CLOUD} {{Radius:5.5f,Duration:240,Age:12,WaitTime:15,ReapplicationDelay:30,DurationOnUse:-5,RadiusOnUse:-0.25f,RadiusPerTick:-0.01f,potion_duration_scale:0.5f,UUID:[I;4660,0,0,99]}}"
        )));

        let after = game
            .breath_clouds
            .iter()
            .find(|c| c.id == id)
            .expect("resident cloud kept its entity id");
        assert_eq!(after.join, join);
        assert!(!after.from_dragon);
        assert_eq!(after.radius, 5.5);
        assert_eq!(after.duration, 240);
        assert_eq!(after.age, 12);
        let potion = after.potion.as_ref().expect("still a potion cloud");
        assert_eq!(potion.settings.wait_time, 15);
        assert_eq!(potion.settings.reapplication_delay, 30);
        assert_eq!(potion.settings.duration_on_use, -5);
        assert_eq!(potion.settings.radius_on_use, -0.25);
        assert_eq!(potion.settings.duration_scale, 0.5);
        assert_eq!(potion.radius_per_tick, -0.01);
        assert_eq!(game.uuid_for(id), CLOUD_UUID);
        assert_eq!(
            game.persist.raw.get(&id).and_then(|t| t.get("UUID")),
            Some(&Tag::IntArray(CLOUD_UUID.to_vec()))
        );

        let (ok_r, out_r) = say(game, &format!("data get entity {CLOUD} Radius"));
        assert!(ok_r, "data get Radius failed: {out_r}");
        assert!(out_r.contains("5.5"), "expected Radius 5.5, got: {out_r}");

        let (ok_d, out_d) = say(game, &format!("data get entity {CLOUD} Duration"));
        assert!(ok_d, "data get Duration failed: {out_d}");
        assert!(out_d.contains("240"), "expected Duration 240, got: {out_d}");
    });
}

#[test]
#[ignore = "daily"]
fn data_merge_on_dragon_breath_cloud_does_not_invent_potion_settings() {
    with_command_game("cloud-merge-dragon-breath", |game| {
        let id = game.take_entity_id();
        game.persist.uuids.insert(id, CLOUD_UUID);
        game.breath_clouds.push(crate::game::dragon::Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            at: [4.5, 200.0, 4.5],
            motion: [0.0, 0.0, 0.0],
            radius: 3.0,
            age: 5,
            duration: 600,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        });
        let join = game
            .breath_clouds
            .iter()
            .find(|c| c.id == id)
            .expect("resident dragon cloud")
            .join;

        assert!(game.run_command(&format!(
            "data merge entity {CLOUD} {{Radius:4.25f,Duration:300,Age:10}}"
        )));

        let after = game
            .breath_clouds
            .iter()
            .find(|c| c.id == id)
            .expect("resident dragon cloud kept its id");
        assert_eq!(after.join, join);
        assert!(after.from_dragon);
        assert!(
            after.potion.is_none(),
            "dragon-breath cloud must not invent potion settings on data merge"
        );
        assert_eq!(after.radius, 4.25);
        assert_eq!(after.duration, 300);
        assert_eq!(after.age, 10);
    });
}
