use super::*;
use horizon_core::geometry::Vec3;
use horizon_optifine::random_textures::RandomTextures;
use std::sync::RwLock;

/// A pack whose silverfish has a second variant, every silverfish wearing it.
fn data() -> MobData {
    let root = std::env::temp_dir().join(format!("horizon-render-random-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("assets/minecraft/optifine/random/entity");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("silverfish.properties"), "textures.1=2").unwrap();
    std::fs::write(dir.join("silverfish2.png"), "").unwrap();
    let random = RandomTextures::scan(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_owned(),
    ));
    let _ = std::fs::remove_dir_all(&root);
    MobData {
        random_textures: RwLock::new(random),
        ..empty_mob_data()
    }
}

fn uvs(m: &Mob, data: &MobData, atlas: Atlas) -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    render_with(
        m,
        0.0,
        glam::DVec3::ZERO,
        atlas,
        0,
        data,
        &Default::default(),
        &[],
        &mut out,
    );
    out.iter().map(|v| v.uv).collect()
}

#[test]
fn a_mob_draws_its_variant_and_the_texture_when_the_atlas_lacks_it() {
    let data = data();
    let mut m = silverfish();
    {
        let textures = data.random_textures.read().unwrap();
        let seen = crate::mobs::random_textures::Seen {
            biome: None,
            y: 64,
            blocks: Vec::new(),
            moon_phase: 0,
            day_time: 0,
            weather: horizon_optifine::random::Weather::Clear,
        };
        crate::mobs::random_textures::choose(
            &mut m,
            &textures,
            &data,
            &Default::default(),
            Some(seen),
            0,
            &|_| None,
        );
    }
    let both = |name: &str| match name {
        "entity/silverfish" => Some([0.0, 0.0, 0.5, 0.5]),
        "minecraft:optifine/random/entity/silverfish2" => Some([0.5, 0.5, 1.0, 1.0]),
        _ => None,
    };
    let drawn = uvs(&m, &data, &both);
    assert_eq!(drawn.len(), 4);
    assert!(drawn.iter().all(|uv| uv[0] >= 0.5 && uv[1] >= 0.5));
    let vanilla_only = |name: &str| (name == "entity/silverfish").then_some([0.0, 0.0, 0.5, 0.5]);
    let drawn = uvs(&m, &data, &vanilla_only);
    assert_eq!(drawn.len(), 4, "still drawn");
    assert!(drawn.iter().all(|uv| uv[0] <= 0.5 && uv[1] <= 0.5));
}

/// `EndermanRenderer.getRenderOffset` moves a creepy enderman by
/// `0.02 * state.scale` blocks sideways: at `minecraft:scale` 2 the same
/// gaussian offset doubles, and at the default it is the old 0.02.
#[test]
fn a_scaled_creepy_endermans_render_offset_scales() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:enderman".into();
    kind.species = Species::Enderman;
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    // Enderman.isCreepy: the angry flag that adds the offset.
    m.extra.flag = true;
    m.extra.model_scale = 1.0;
    let one = m.render_pose(0.5).origin(glam::DVec3::ZERO);
    assert!(one.length() > 0.0, "the offset is the renderer's gaussian");
    m.extra.model_scale = 2.0;
    let two = m.render_pose(0.5).origin(glam::DVec3::ZERO);
    assert!((two.x - 2.0 * one.x).abs() < 1.0e-12, "{two:?} vs {one:?}");
    assert!((two.z - 2.0 * one.z).abs() < 1.0e-12, "{two:?} vs {one:?}");
    assert_eq!(two.y, 0.0);
}

/// `LivingEntityRenderer.submit` translates a sleeper toward its pillow
/// before `poseStack.scale(state.scale)`: the bed offset is not scaled and
/// the pose after it is. The uniform scale after `setupRotations` instead
/// would leave the pose's own translations unscaled; the one before the
/// sleeping translation would scale the bed.
#[test]
fn a_scaled_sleepers_bed_offset_is_not_scaled() {
    use crate::mobs::Species;
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:villager".into();
    kind.species = Species::Villager;
    (kind.width, kind.height, kind.eye_height) = (0.6, 1.95, 1.62);
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    // Villager.sleeping: the bed faces north, so the head goes to +z.
    m.extra.ints[1] = 1;
    // The eye height of the standing pose, as `submit` extracts it.
    let bed = |m: &Mob| {
        let eye = m.awake_dims().2 as f32;
        glam::Vec3::new(0.0, 0.0, eye - 0.1)
    };
    let unscaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    let unscaled_pose = glam::Mat4::from_translation(-bed(&m)) * unscaled;
    m.extra.model_scale = 2.0;
    let scaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    let scaled_pose = glam::Mat4::from_translation(-bed(&m)) * scaled;
    let expected = glam::Mat4::from_scale(glam::Vec3::splat(2.0)) * unscaled_pose;
    let got = scaled_pose.to_cols_array();
    let want = expected.to_cols_array();
    for i in 0..16 {
        assert!(
            (got[i] - want[i]).abs() < 1.0e-4,
            "element {i}: {} != {}\nscaled: {got:?}\nunscaled x2: {want:?}",
            got[i],
            want[i]
        );
    }
}

/// A sleeping avatar's bed offset is `getEyeHeight(Pose.STANDING) - 0.1`,
/// and the standing eye height carries `minecraft:scale`: at scale 2 the
/// bed offset is 3.14, not the type's 1.52, and the pose after it doubles.
#[test]
fn a_scaled_sleeping_avatar_uses_its_scaled_eye_height() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:player".into();
    (kind.width, kind.height, kind.eye_height) = (0.6, 1.8, 1.62);
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    m.extra.avatar_pose = crate::pose::Pose::Sleeping;
    m.extra.ints[1] = 1;
    let bed = |m: &Mob| {
        let eye = m.kind.eye_height as f32 * m.model_scale();
        glam::Vec3::new(0.0, 0.0, eye - 0.1)
    };
    let unscaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    let unscaled_pose = glam::Mat4::from_translation(-bed(&m)) * unscaled;
    m.extra.model_scale = 2.0;
    let scaled = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    let scaled_pose = glam::Mat4::from_translation(-bed(&m)) * scaled;
    let expected = glam::Mat4::from_scale(glam::Vec3::splat(2.0)) * unscaled_pose;
    let got = scaled_pose.to_cols_array();
    let want = expected.to_cols_array();
    for i in 0..16 {
        assert!(
            (got[i] - want[i]).abs() < 1.0e-4,
            "element {i}: {} != {}\nscaled: {got:?}\nunscaled x2: {want:?}",
            got[i],
            want[i]
        );
    }
}

/// The avatar's 0.9375 `AvatarRenderer.scale` and the entity's own
/// `minecraft:scale` are two factors: at scale 2 the model is 1.875 times
/// the model's, not 3.75, so the submitted scale is not applied twice.
#[test]
fn an_avatar_at_scale_two_scales_its_model_once() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:player".into();
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    m.extra.model_scale = 2.0;
    let transform = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    for axis in [glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z] {
        let length = transform.transform_vector3(axis).length();
        assert!(
            (length - 1.875).abs() < 1.0e-5,
            "{axis:?} scales by {length}, not 2 * 0.9375"
        );
    }
}
