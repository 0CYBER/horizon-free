//! Fluid interaction and live `/data get` field serialization for potion
//! `AreaEffectCloud`s (`Entity.baseTick` -> `updateFluidInteraction`).
use super::super::{Game, dragon::Breath};
use horizon_core::{
    geometry::{Aabb, Vec3},
    nbt::Tag,
};

/// Scan budget for the cloud's fluid box: one unit per cell the deflated box
/// visits, plus one per chunk column and section the loaded-chunk check
/// reads (the box grown by one block), mirroring `EntityFluidInteraction`.
/// The default 4096 cannot cover a maximum-radius (32) cloud.
fn fluid_scan_budget(bounds: Aabb) -> usize {
    let (min, max) = (bounds.min_position(), bounds.max_position());
    let axis =
        |lo: f64, hi: f64| ((hi - 0.001).ceil() as i64 - 1) - (lo + 0.001).floor() as i64 + 1;
    let cells_x = axis(min.x, max.x).max(0);
    let cells_y = axis(min.y, max.y).max(0);
    let cells_z = axis(min.z, max.z).max(0);
    let (low_x, high_x) = (
        (min.x + 0.001).floor() as i64,
        (max.x - 0.001).ceil() as i64 - 1,
    );
    let (low_y, high_y) = (
        (min.y + 0.001).floor() as i64,
        (max.y - 0.001).ceil() as i64 - 1,
    );
    let (low_z, high_z) = (
        (min.z + 0.001).floor() as i64,
        (max.z - 0.001).ceil() as i64 - 1,
    );
    let chunk_columns = (((high_x + 1) >> 4) - ((low_x - 1) >> 4) + 1).max(0)
        * (((high_z + 1) >> 4) - ((low_z - 1) >> 4) + 1).max(0);
    let sections = ((high_y >> 4) - (low_y >> 4) + 1).max(0);
    let cells = cells_x.saturating_mul(cells_y).saturating_mul(cells_z);
    let checks = chunk_columns.saturating_mul(sections.saturating_add(1));
    let total = cells.saturating_add(checks).saturating_add(8);
    usize::try_from(total).unwrap_or(usize::MAX)
}

impl Game<'_> {
    /// `Entity.baseTick` -> `updateFluidInteraction`: a cloud whose box
    /// (`radius * 2` wide, 0.5 high) is in fluid receives current push
    /// (`isPushedByFluid` is true) and resets any loaded fall distance in water.
    pub(super) fn tick_potion_cloud_fluids(&mut self, c: &mut Breath) {
        if c.potion.is_none() {
            return;
        }
        let r = f64::from(c.radius);
        let pos = Vec3::new(c.at[0], c.at[1], c.at[2]);
        let bounds = Aabb::new(
            Vec3::new(c.at[0] - r, c.at[1], c.at[2] - r),
            Vec3::new(c.at[0] + r, c.at[1] + 0.5, c.at[2] + r),
        );
        let mut velocity = Vec3::new(c.motion[0], c.motion[1], c.motion[2]);
        let (water_height, _, _) = horizon_client::entities::update_entity_fluids_with_budget(
            bounds,
            pos,
            c.at[1] + f64::from(0.5_f32 * 0.85_f32),
            &mut velocity,
            &self.world,
            &self.res.motion().fluids,
            &self.loop_context,
            fluid_scan_budget(bounds),
        );
        c.motion = [velocity.x, velocity.y, velocity.z];
        if water_height > 0.0
            && let Some(Tag::Compound(raw)) = self.persist.raw.get_mut(&c.id)
            && raw.contains_key(&"fall_distance".into())
        {
            raw.insert("fall_distance".into(), Tag::Double(0.0_f64.to_bits()));
        }
    }
}

/// Overlay a live cloud's `Motion`, lifetime, radius and potion settings onto a
/// `/data get entity` compound.
pub(in crate::game) fn write_cloud_data_fields(tag: &mut Tag, c: &Breath) {
    let Tag::Compound(map) = tag else {
        return;
    };
    map.insert(
        "Motion".into(),
        Tag::List(
            c.motion
                .into_iter()
                .map(|v| Tag::Double(v.to_bits()))
                .collect(),
        ),
    );
    map.insert("Age".into(), Tag::Int(c.age));
    map.insert("Duration".into(), Tag::Int(c.duration));
    map.insert("Radius".into(), Tag::Float(c.radius.to_bits()));
    let wait = c.potion.as_ref().map_or(20, |p| p.settings.wait_time);
    map.insert("WaitTime".into(), Tag::Int(wait));
    if let Some(p) = &c.potion {
        map.insert(
            "ReapplicationDelay".into(),
            Tag::Int(p.settings.reapplication_delay),
        );
        map.insert("DurationOnUse".into(), Tag::Int(p.settings.duration_on_use));
        map.insert(
            "RadiusOnUse".into(),
            Tag::Float(p.settings.radius_on_use.to_bits()),
        );
        map.insert(
            "RadiusPerTick".into(),
            Tag::Float(p.radius_per_tick.to_bits()),
        );
        if p.settings.duration_scale != 1.0 {
            map.insert(
                "potion_duration_scale".into(),
                Tag::Float(p.settings.duration_scale.to_bits()),
            );
        } else {
            map.remove(&"potion_duration_scale".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{potion_cloud_from_nbt, potion_cloud_to_nbt};
    use crate::game::Game;
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    /// The `with_game` fixture loads no chunks and allows no commands; give
    /// the named chunk range empty chunks and command access, as
    /// `death_drop_position_tests` does for its fill.
    fn prepare_chunks(game: &mut Game<'_>, chunks: std::ops::RangeInclusive<i32>) {
        // `with_game` prepares lifecycle, not world-open command registries.
        game.build_registries();
        game.load_server_loot();
        game.set_allow_commands(true);
        for cx in chunks.clone() {
            for cz in chunks.clone() {
                game.world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
                game.block_ticks
                    .add_empty_chunk(ChunkPos::new(cx, cz))
                    .unwrap();
            }
        }
    }

    /// `AreaEffectCloud.tick` -> `Entity.baseTick` -> `updateFluidInteraction`:
    /// a potion cloud in flowing water receives current push into its saved
    /// `Motion` and resets any loaded `fall_distance`.
    #[test]
    #[ignore = "daily"]
    fn an_effect_cloud_in_flowing_water_resets_fall_distance_and_drifts() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.breath_clouds.clear();
            prepare_chunks(game, 0..=0);
            assert!(game.run_command("fill 2 79 3 7 79 5 stone"));
            assert!(game.run_command("fill 2 80 3 7 80 3 stone"));
            assert!(game.run_command("fill 2 80 5 7 80 5 stone"));
            assert!(game.run_command("setblock 3 80 4 water"));
            assert!(game.run_command("setblock 4 80 4 water[level=1]"));
            assert!(game.run_command("setblock 5 80 4 water[level=2]"));

            let (tag, _) = horizon_core::nbt::parse_snbt(
                "{Pos:[4.5d,80.0d,4.5d],Motion:[0.0d,0.0d,0.0d],Radius:0.4f,Duration:100,WaitTime:20,fall_distance:5.0d}",
            )
            .unwrap();
            let id = game.load_potion_cloud(&tag).unwrap();
            game.persist.raw.insert(id, tag);

            game.tick_potion_clouds();

            let cloud = game.breath_clouds.iter().find(|c| c.id == id).unwrap();
            assert!(
                (cloud.motion[0] - 0.014).abs() < 1.0e-9,
                "eastward water current pushes x motion by 0.014, got {:?}",
                cloud.motion
            );
            assert!(
                cloud.motion[2].abs() < 1.0e-9,
                "channel flows due east, got {:?}",
                cloud.motion
            );
            assert_eq!(
                horizon_client::save::float(game.persist.raw[&id].get("fall_distance")),
                Some(0.0),
                "water resets loaded fall_distance"
            );

            let saved = potion_cloud_to_nbt(cloud, [1, 2, 3, 4], game.persist.raw.get(&id));
            let (_, reloaded) = potion_cloud_from_nbt(&saved).expect("reloads saved cloud");
            assert_eq!(
                reloaded.motion, cloud.motion,
                "saved cloud preserves motion"
            );
            assert_eq!(
                horizon_client::save::float(saved.get("fall_distance")),
                Some(0.0),
                "saved cloud keeps reset fall_distance"
            );
        });
    }

    /// A maximum-radius (32) cloud's box spans 65x65 cells, past the shared
    /// fluid scan's default 4096 budget; the cloud-sized budget still finds
    /// the water, applies its current and resets the loaded `fall_distance`.
    #[test]
    #[ignore = "daily"]
    fn a_max_radius_effect_cloud_in_flowing_water_still_receives_current_push() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.breath_clouds.clear();
            prepare_chunks(game, -2..=2);
            assert!(game.run_command("fill -27 79 -27 36 79 36 stone"));
            assert!(game.run_command("fill -27 80 -27 36 80 36 water"));
            // A level1-to-level2 gradient: every row's boundary falls eastward.
            assert!(game.run_command("fill -27 80 -27 4 80 36 water[level=1]"));
            assert!(game.run_command("fill 5 80 -27 36 80 36 water[level=2]"));

            let (tag, _) = horizon_core::nbt::parse_snbt(
                "{Pos:[4.5d,80.0d,4.5d],Motion:[0.0d,0.0d,0.0d],Radius:32.0f,Duration:100,WaitTime:20,fall_distance:5.0d}",
            )
            .unwrap();
            let id = game.load_potion_cloud(&tag).unwrap();
            game.persist.raw.insert(id, tag);

            game.tick_potion_clouds();

            let cloud = game.breath_clouds.iter().find(|c| c.id == id).unwrap();
            assert!(
                (cloud.motion[0] - 0.014).abs() < 1.0e-9,
                "eastward water current pushes x motion by 0.014, got {:?}",
                cloud.motion
            );
            assert_eq!(
                horizon_client::save::float(game.persist.raw[&id].get("fall_distance")),
                Some(0.0),
                "water resets loaded fall_distance"
            );
        });
    }
}
