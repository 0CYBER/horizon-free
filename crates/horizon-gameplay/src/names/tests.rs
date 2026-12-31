use super::*;
use horizon_client::mobs::{Anim, Brain, MobType, Part, Species};
use horizon_client::pose::Pose;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
fn faded_alpha_and_exact_light_options_preserve_defaults_and_apply_overrides() {
    // Default faded alpha matches vanilla's 0x7F; explicit overrides pass through unchanged.
    assert_eq!(faded_name_tag_alpha(None), 0x7F);
    assert_eq!(faded_name_tag_alpha(Some(0x00)), 0x00);
    assert_eq!(faded_name_tag_alpha(Some(0x40)), 0x40);
    assert_eq!(faded_name_tag_alpha(Some(0xFF)), 0xFF);

    // Default lighting floors both sky (high nibble) and block (low nibble) light at 2.
    assert_eq!(see_through_name_tag_light(0x00, false), 0x22);
    assert_eq!(see_through_name_tag_light(0x10, false), 0x22);
    assert_eq!(see_through_name_tag_light(0x51, false), 0x52);
    assert_eq!(see_through_name_tag_light(0x1F, false), 0x2F);
    assert_eq!(see_through_name_tag_light(0xF8, false), 0xF8);

    // exact_light bypasses the floor of 2 and preserves the entity's exact packed light.
    assert_eq!(see_through_name_tag_light(0x00, true), 0x00);
    assert_eq!(see_through_name_tag_light(0x10, true), 0x10);
    assert_eq!(see_through_name_tag_light(0x51, true), 0x51);
    assert_eq!(see_through_name_tag_light(0x1F, true), 0x1F);
    assert_eq!(see_through_name_tag_light(0xF8, true), 0xF8);
}

#[test]
fn a_mobs_name_is_sent_with_its_style() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let Ok(types) = horizon_client::mobs::MobTypes::load(&root) else {
        return;
    };
    let cow = Arc::new(types.types["minecraft:cow"].clone());
    let mut m = Mob::new(1, cow, Vec3::new(0.0, 64.0, 0.0), 0.0);
    m.custom_name = Some("RED NAME".into());
    let plain = horizon_protocol::text::literal("RED NAME");
    assert_eq!(name_component(&m, "RED NAME"), plain);
    let styled = horizon_core::nbt::Tag::compound([
        ("text", horizon_core::nbt::Tag::String("RED NAME".into())),
        ("color", horizon_core::nbt::Tag::String("red".into())),
    ]);
    m.custom_name_text = Some(horizon_client::entity_nbt::name_text(&styled));
    let sent = horizon_client::entity_nbt::name_text(&name_component(&m, "RED NAME"));
    assert_eq!(sent, horizon_client::entity_nbt::name_text(&styled));
    assert_ne!(sent, horizon_client::entity_nbt::name_text(&plain));
}

fn tag_font() -> HudAtlas {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-tag-cache-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let textures = root.join("assets/minecraft/textures/font");
    std::fs::create_dir_all(root.join("assets/minecraft/font")).unwrap();
    std::fs::create_dir_all(&textures).unwrap();
    std::fs::write(root.join("assets/minecraft/font/default.json"),
        r#"{"providers":[{"type":"bitmap","file":"minecraft:font/cache.png","ascent":7,"chars":["ab"]}]}"#).unwrap();
    let file = std::fs::File::create(textures.join("cache.png")).unwrap();
    let mut encoder = png::Encoder::new(file, 16, 8);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..128)
        .flat_map(|i| [255, 255, 255, if i % 8 < 4 { 255 } else { 0 }])
        .collect();
    writer.write_image_data(&pixels).unwrap();
    drop(writer);
    let mut atlas = HudAtlas::boot();
    atlas.font = horizon_client::font::Font::load(
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        &Default::default(),
        &[],
        (1024, 1024),
        (512, 512),
        atlas.sprites["horizon/white"],
    );
    std::fs::remove_dir_all(root).unwrap();
    atlas
}

fn tag_bytes(
    cache: &mut NameTagLayouts,
    atlas: &HudAtlas,
    text: &Text,
    alpha: u32,
    background: bool,
) -> Vec<u8> {
    cache.begin_frame(atlas);
    let mut batch = HudBatch::scratch([1, 1]);
    let behind = cache.name_tag(&mut batch, atlas, text, 0.0, alpha, background);
    cache.end_frame();
    let mut fresh = HudBatch::scratch([1, 1]);
    assert_eq!(
        behind,
        fresh.name_tag(
            atlas,
            text,
            0.0,
            alpha << 24 | 0xFF_FFFF,
            if background { 0x3F00_0000 } else { 0 }
        )
    );
    let bytes: &[u8] = bytemuck::cast_slice(&batch.vertices);
    assert_eq!(bytes, bytemuck::cast_slice::<_, u8>(&fresh.vertices));
    bytes.to_vec()
}

#[test]
fn cached_tag_quads_follow_text_style_pass_and_font_changes() {
    let mut atlas = tag_font();
    let mut cache = NameTagLayouts::default();
    let a = Text::literal("a");
    let first = tag_bytes(&mut cache, &atlas, &a, 255, false);
    assert!(!first.is_empty());
    assert_eq!(tag_bytes(&mut cache, &atlas, &a, 255, false), first);
    for text in [
        Text::literal("b"),
        a.clone().bold(),
        Text::colored("a", 0x12AB34),
    ] {
        assert_ne!(tag_bytes(&mut cache, &atlas, &text, 255, false), first);
        tag_bytes(&mut cache, &atlas, &text, 255, false);
    }
    assert_ne!(tag_bytes(&mut cache, &atlas, &a, 127, true), first);
    tag_bytes(&mut cache, &atlas, &a, 127, true);
    tag_bytes(&mut cache, &atlas, &a, 255, false);
    // Reset and occupy the first glyph slot with b: a's old UV is now wrong.
    atlas.font.reset_cache();
    atlas.font.glyph('b');
    assert_ne!(tag_bytes(&mut cache, &atlas, &a, 255, false), first);
    // Font options may change without replacing the atlas.
    atlas.font.uniform = true;
    tag_bytes(&mut cache, &atlas, &a, 255, false);
}

#[test]
fn obfuscated_tag_glyphs_keep_animating_after_cache_warmup() {
    let atlas = tag_font();
    let mut cache = NameTagLayouts::default();
    let text = Text::legacy("§kaaaaaaaaaaaaaaaa");
    let mut images = std::collections::HashSet::new();
    for seed in 0..8 {
        cache.begin_frame(&atlas);
        atlas.font.reseed(seed);
        let mut batch = HudBatch::scratch([1, 1]);
        cache.name_tag(&mut batch, &atlas, &text, 0.0, 255, false);
        cache.end_frame();
        let bytes = bytemuck::cast_slice::<_, u8>(&batch.vertices).to_vec();
        atlas.font.reseed(seed);
        let mut fresh = HudBatch::scratch([1, 1]);
        fresh.name_tag(&atlas, &text, 0.0, u32::MAX, 0);
        assert_eq!(bytes, bytemuck::cast_slice::<_, u8>(&fresh.vertices));
        images.insert(bytes);
    }
    assert!(images.len() > 1, "the fixture must actually animate");
}

#[test]
fn inline_tag_objects_follow_live_sprite_updates() {
    let mut atlas = HudAtlas::boot();
    let mut sprite = atlas.sprites["horizon/white"];
    atlas.sprites.insert("item/probe".into(), sprite);
    let text = horizon_client::component::to_text(
        &serde_json::json!({"object":"atlas", "sprite":"minecraft:item/probe"}),
        &mut |_| Text::empty(),
    );
    let mut cache = NameTagLayouts::default();
    let first = tag_bytes(&mut cache, &atlas, &text, 255, false);
    assert!(!first.is_empty());
    sprite.u0 += 0.1;
    atlas.sprites.insert("item/probe".into(), sprite);
    assert_ne!(tag_bytes(&mut cache, &atlas, &text, 255, false), first);
}

#[test]
fn name_tag_culling_keeps_intersecting_entity_boxes_within_distance() {
    // A 90-degree camera looking down -Z, with near/far at 1/100.
    struct View;
    impl horizon_client::gfx::Cull for View {
        fn intersects(&self, lo: glam::Vec3, hi: glam::Vec3) -> bool {
            lo.z <= -1.0
                && hi.z >= -100.0
                && lo.x + lo.z <= 0.0
                && hi.x - lo.z >= 0.0
                && lo.y + lo.z <= 0.0
                && hi.y - lo.z >= 0.0
        }
        fn contains(&self, lo: glam::Vec3, hi: glam::Vec3) -> bool {
            self.intersects(lo, hi)
        }
    }
    // The head/anchor at y=12 is outside the top plane, but the
    // entity's feet are inside: vanilla still submits its name.
    assert!(name_tag_in_view(
        Some(&View),
        181.0,
        glam::Vec3::new(-0.8, 8.5, -10.8),
        glam::Vec3::new(0.8, 11.3, -9.2),
        64.0
    ));
    for (offset, distance, expected) in [
        ([0.0, 0.0, -10.0], 100.0, true),
        ([0.0, 0.0, 10.0], 100.0, false),
        ([12.0, 0.0, -10.0], 244.0, false),
        ([0.0, 12.0, -10.0], 244.0, false),
        ([0.0, 0.0, -65.0], 4225.0, false),
        ([0.0, 0.0, -64.0], 4096.0, false),
        ([0.0, 0.0, -63.0], 3969.0, true),
    ] {
        assert_eq!(
            name_tag_in_view(
                Some(&View),
                distance,
                glam::Vec3::from_array(offset) - glam::Vec3::splat(0.5),
                glam::Vec3::from_array(offset) + glam::Vec3::splat(0.5),
                64.0
            ),
            expected
        );
    }
    // A server-synced `minecraft:name_tag_distance` of 5 hides a tag
    // six blocks away even though the vanilla default reaches 64.
    assert!(!name_tag_in_view(
        Some(&View),
        36.0,
        glam::Vec3::splat(-0.5),
        glam::Vec3::splat(0.5),
        5.0
    ));
}

#[test]
fn name_tag_id_lookup_matches_scan_on_randomized_duplicate_lists() {
    let mut seed = 4664_u32;
    for len in [0, 1, 10, 150, 300] {
        let mut mobs = Vec::new();
        for _ in 0..len {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut mob = player_mob();
            mob.id = seed % 80;
            mobs.push(mob);
        }
        let indices = first_mob_indices(&mobs);
        for id in 0..100 {
            assert_eq!(
                indices.get(&id).copied(),
                mobs.iter().position(|m| m.id == id)
            );
        }
    }
}

/// The player model `perspective::player_type` builds from the prepared
/// resources, without them: its box only needs the id and the pointer.
fn player_mob() -> Mob {
    let part = Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: Vec::new(),
    };
    let kind = MobType {
        shadow: None,
        id: "minecraft:player".into(),
        species: Species::Zombie,
        width: 0.6,
        height: 1.8,
        eye_height: 1.62,
        category: "misc".into(),
        max_health: 20.0,
        speed: 0.1,
        flying_speed: 0.02,
        attack_damage: 1.0,
        attack_knockback: 0.0,
        follow_range: 0.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Default::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 80,
        flags: Default::default(),
        model: Arc::new(part),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Humanoid { zombie_arms: false },
        sounds: [
            "entity.player.hurt",
            "entity.player.hurt",
            "entity.player.death",
        ],
        sound_overrides: Default::default(),
        food: Default::default(),
        tempt: Default::default(),
        passenger_attachments: Vec::new(),
    };
    Mob::new(0, Arc::new(kind), Vec3::ZERO, 0.0)
}

/// A server that names its players -- a rank prefix, a nickname -- sets a
/// custom name on the player entity. The player list already names that
/// player, so the custom-name pass has to skip it or the two tags are drawn
/// on top of each other. The set of already-named players was briefly built
/// only when native mods were loaded, so without mods every such server
/// showed the pair overlapping.
///
/// An entity the player list does not name keeps its own tag: that is how a
/// shopkeeper NPC spawned as a player entity is named at all.
#[test]
fn a_listed_player_is_named_once_whatever_custom_name_a_server_sets() {
    let mut listed = player_mob();
    listed.id = 7;
    listed.custom_name = Some("[MVP+] Steve".to_owned());
    let mut unlisted = player_mob();
    unlisted.id = 9;
    unlisted.custom_name = Some("Shopkeeper".to_owned());
    // The player list names 7 and knows nothing of 9.
    let players = vec![(&listed, "Steve")];
    let named = named_by_player_list(&players);
    assert!(
        named.contains(&listed.id),
        "the player list names 7, so its custom name must not add a second tag"
    );
    assert!(
        !named.contains(&unlisted.id),
        "9 is named by nothing else, so its custom name is its only tag"
    );
}

/// #4129: the tag hangs from the box of the pose (0.6 swimming, 1.5
/// crouching, 1.8 standing) and never from the sneak flag, which a
/// sprint-swimming or gliding player still has set. Today's
/// `if player && m.extra.crouching { 1.5 }` gives 2.0 for the first.
#[test]
fn a_name_tag_hangs_from_the_pose_box_not_the_sneak_flag() {
    let mut m = player_mob();
    let at_y = |m: &Mob| name_tag_at(m, 1.0).y;
    m.extra.crouching = true;
    m.extra.avatar_pose = Pose::Swimming;
    assert!((at_y(&m) - 1.1).abs() < 1e-6, "0.6 + 0.5, not 2.0");
    // A crouching player's tag keeps the height it had: 1.5 + 0.5.
    m.extra.avatar_pose = Pose::Crouching;
    assert!((at_y(&m) - 2.0).abs() < 1e-6, "1.5 + 0.5, as before");
    m.extra.avatar_pose = Pose::Standing;
    m.extra.crouching = false;
    assert!((at_y(&m) - 2.3).abs() < 1e-6, "1.8 + 0.5");
}

/// #9477: When server plugins attach a TextDisplay or ArmorStand to a player
/// (e.g. rank prefixes on multiplayer lobbies), vanilla's `LivingEntityRenderer.shouldShowName`
/// hides the default nametag because `entity.isVehicle()` is true.
///
/// For the local player with `ownNameTag: true`, `player_model` has ID 0 while
/// the server sends passengers for `local_entity_id`. `collect_vehicle_ids`
/// maps `local_entity_id -> 0` so that `ownNameTag` is not drawn twice over the
/// server's rider nametag.
#[test]
fn vehicle_with_text_display_or_armor_stand_passenger_is_marked_ridden() {
    let mut remote_player = player_mob();
    remote_player.id = 42;
    let mobs = vec![remote_player];

    // 1. TextDisplay riding remote player 42
    let ridden = collect_vehicle_ids(&mobs, vec![42], None, Some(100));
    assert!(
        ridden.contains(&42),
        "remote player 42 is ridden by text display"
    );
    assert!(!ridden.contains(&100), "local player 100 has no passenger");
    assert!(!ridden.contains(&0), "local model 0 has no passenger");

    // 2. ArmorStand riding local player 100 -> model 0 must be in ridden
    let ridden_local = collect_vehicle_ids(&mobs, vec![100], None, Some(100));
    assert!(
        ridden_local.contains(&100),
        "local player 100 is ridden by armor stand"
    );
    assert!(
        ridden_local.contains(&0),
        "local player model (id 0) must be mapped to vehicle so ownNameTag is suppressed (#9477)"
    );

    // 3. Name tag is suppressed for vehicles when team is None
    let view_vehicle = sb::NameView {
        is_vehicle: true,
        ..Default::default()
    };
    assert!(
        !sb::name_shown(None, None, view_vehicle),
        "vanilla shouldShowName hides tag for vehicles with no team"
    );
}
