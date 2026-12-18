//! Per-spawn cost probe: `Mob::new` (goal registration included) plus
//! `finalizeSpawn` for a rotating set of common species, dropped each
//! iteration. Prints a checksum of the outcomes so the work cannot be
//! optimized away, and a timing line per species batch.
//!
//!     cargo run --release -p horizon-client-lib --example mob_spawn_bench -- \
//!         .local/horizon-client/26.3 [iterations]
extern crate horizon_client_lib as horizon_client;
use horizon_client::{
    enchant::Enchantments,
    items::Items,
    mobs::{
        Mob, MobTypes,
        finalize::{Ctx, FinalizeLevel, SpawnData, SpawnRegistries},
        spawn_rules::Reason,
        spawning::LocalDifficulty,
    },
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource},
};
use std::{path::Path, sync::Arc, time::Instant};

struct Level<'a> {
    registries: &'a SpawnRegistries,
    enchantments: &'a Enchantments,
    items: &'a Items,
}
impl FinalizeLevel for Level<'_> {
    fn biome(&self, _pos: [i32; 3]) -> String {
        "minecraft:plains".into()
    }
    fn biome_tag(&self, _tag: &str, _pos: [i32; 3]) -> bool {
        false
    }
    fn structures_with_piece_at(&self, _pos: [i32; 3]) -> Vec<String> {
        Vec::new()
    }
    fn moon_phase(&self, _pos: [i32; 3]) -> usize {
        0
    }
    fn spawning_monsters(&self) -> bool {
        true
    }
    fn no_collision(&self, _bounds: Aabb) -> bool {
        true
    }
    fn free_chicken(&self, _bounds: Aabb) -> Option<u32> {
        None
    }
    fn ride_chicken(&mut self, _chicken: u32, _rider: u32) {}
    fn game_time(&self) -> i64 {
        0
    }
    fn halloween(&self) -> bool {
        false
    }
    fn create(&mut self, _kind: &str, _reason: Reason) -> Option<Mob> {
        None
    }
    fn spawn_data(&self) -> SpawnData<'_> {
        SpawnData {
            registries: self.registries,
            enchantments: self.enchantments,
            items: self.items,
            camel_husk_size: (1.7, 2.375),
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root_buf = args.next().expect("resources path");
    let root = Path::new(&root_buf);
    let iterations: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(200_000);
    let types = MobTypes::load(root).expect("mob types");
    let registries = SpawnRegistries::load(root);
    let defaults = horizon_world::item_defaults::read(root).expect("item defaults");
    let enchantments = Enchantments::load(root, &defaults).expect("enchantments");
    let items =
        Items::tags_only(root, &horizon_world::loot::PackOverlay::NONE, &defaults).expect("items");
    let species = [
        "minecraft:pig",
        "minecraft:cow",
        "minecraft:sheep",
        "minecraft:chicken",
        "minecraft:zombie",
        "minecraft:skeleton",
        "minecraft:spider",
        "minecraft:rabbit",
    ];
    let kinds: Vec<Arc<horizon_client::mobs::MobType>> = species
        .iter()
        .map(|name| Arc::new(types.types[*name].clone()))
        .collect();
    let difficulty = LocalDifficulty::new(3, 1_512_000, 3_600_000, 1.0);
    let mut level = Level {
        registries: &registries,
        enchantments: &enchantments,
        items: &items,
    };
    let mut checksum: u64 = 0;
    let start = Instant::now();
    for i in 0..iterations {
        let kind = &kinds[(i as usize) % kinds.len()];
        let mut mob = Mob::new(i + 1, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
        let mut random = LegacyRandom::new(0x5eed_i64.wrapping_add(i64::from(i)));
        let _ = random.next_int();
        let mut cx = Ctx {
            level: &mut level,
            random: &mut random,
            difficulty,
            created: Vec::new(),
            jockey_rider: None,
        };
        cx.finalize(&mut mob, Reason::Natural, None);
        checksum = checksum.wrapping_add(u64::from(mob.extra.variant));
        checksum = checksum.wrapping_add(mob.health.to_bits() as u64);
        checksum = checksum.wrapping_add(
            mob.extra
                .equipment
                .iter()
                .filter(|slot| slot.is_some())
                .count() as u64,
        );
        checksum = checksum.wrapping_add(
            mob.extra
                .attributes
                .as_ref()
                .map_or(0, |a| a.modifiers.len() as u64),
        );
        for created in &cx.created {
            checksum = checksum.wrapping_add(u64::from(created.extra.variant));
        }
    }
    let elapsed = start.elapsed();
    println!(
        "iterations={iterations} seconds={:.3} ns_per_spawn={:.1} checksum={checksum}",
        elapsed.as_secs_f64(),
        elapsed.as_nanos() as f64 / f64::from(iterations),
    );
}
