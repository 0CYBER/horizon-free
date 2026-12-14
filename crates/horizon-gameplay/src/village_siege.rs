//! `VillageSiege`: at midnight one night in ten, 20 zombies spawn two ticks
//! apart near a village 32 blocks from a player standing in it.
use crate::custom_spawner::{CustomSpawnerLevel, section, sections_to_village};
use horizon_client::mobs::{Species, spawn_rules};
use horizon_core::{geometry::Vec3, random::RandomSource};
use std::collections::HashSet;

/// `VillageSiege`: whether tonight is a siege, whether the spot is chosen,
/// and the zombies still to spawn there.
#[derive(Default)]
pub struct VillageSiege {
    tonight: bool,
    set_up: bool,
    zombies_to_spawn: i32,
    next_spawn_time: i32,
    spot: [i32; 3],
}

/// What the siege code calls on its level beyond [`CustomSpawnerLevel`]: the siege's state
/// and the game's own siege methods, which mods target. Each runs the function of this
/// module of the same name.
pub trait SiegeLevel: CustomSpawnerLevel {
    /// The level's siege state (`ServerLevel`'s `VillageSiege`).
    fn siege(&mut self) -> &mut VillageSiege;
    /// `ServerLevel.isVillage` ([`is_village`]).
    fn is_village(centers: &HashSet<(i32, i32, i32)>, pos: [i32; 3]) -> bool;
    /// `VillageSiege.tryToSetupSiege` ([`try_to_setup`]).
    fn try_to_setup_siege(&mut self) -> bool;
    /// `VillageSiege.trySpawn` ([`try_spawn`]).
    fn try_spawn_siege_zombie(&mut self);
    /// `VillageSiege.trySpawn`'s zombie: `new Zombie(level)` stands at the world origin and
    /// `finalizeSpawn` (an event) runs there, at the origin's local difficulty; then
    /// `snapTo(at, level.random.nextFloat() * 360, 0)` and `addFreshEntityWithPassengers`.
    /// The new zombie's id, or None when no zombie joined.
    fn spawn_siege_zombie(&mut self, at: [f64; 3]) -> Option<u32>;
    /// `VillageSiege.findRandomSpawnPos` ([`find_spawn_pos`]).
    fn find_siege_spawn_pos(
        &mut self,
        centers: &HashSet<(i32, i32, i32)>,
        spot: [i32; 3],
    ) -> Option<[f64; 3]>;
}

/// `VillageSiege.tick`.
pub fn tick<L: SiegeLevel + ?Sized>(l: &mut L) {
    if night(l) {
        run(l);
    }
}

/// The level-wide half of `VillageSiege.tick`: the day ends a siege, and at midnight one night in ten is
/// a siege night. True while tonight is one. With regions it is the global tick's, and the first region
/// with a player standing in a village claims the night and runs [`run`].
pub fn night<L: SiegeLevel + ?Sized>(l: &mut L) -> bool {
    if !l.overworld() {
        return false;
    }
    if l.sky_darken() < 4 || !l.spawn_mobs_and_monsters() {
        let siege = l.siege();
        siege.tonight = false;
        siege.set_up = false;
        return false;
    }
    // ClockTimeMarkers.ROLL_VILLAGE_SIEGE: tick 18000 of the 24000 tick day.
    let world = l.parts().world;
    if world.day_time.rem_euclid(24000) == 18000 {
        let tonight = world.random.next_int_bound(10).unwrap_or(1) == 0;
        l.siege().tonight = tonight;
    }
    l.siege().tonight
}

impl VillageSiege {
    /// Tonight is a siege night, as the global tick decided it (a region's copy of the state).
    pub fn set_tonight(&mut self, tonight: bool) {
        self.tonight = tonight;
        if !tonight {
            self.set_up = false;
        }
    }
    /// The spot is chosen: this region runs the siege.
    pub fn is_set_up(&self) -> bool {
        self.set_up
    }
    /// A region that lost the claim on the night drops what its failed setup chose.
    pub fn abandon(&mut self) {
        self.tonight = false;
        self.set_up = false;
        self.zombies_to_spawn = 0;
    }
    /// The siege has no zombies left to spawn and is over for tonight.
    pub fn is_over(&self) -> bool {
        !self.tonight
    }
}

/// What `VillageSiege.tick` does on a siege night: the spot, then the zombies.
pub fn run<L: SiegeLevel + ?Sized>(l: &mut L) {
    run_claiming(l, &mut || true);
}

/// [`run`], asking `claim` once the spot is chosen: with regions only one region may run tonight's siege.
/// When the claim is refused the setup is dropped and the siege is not this level's to run.
pub fn run_claiming<L: SiegeLevel + ?Sized>(l: &mut L, claim: &mut dyn FnMut() -> bool) {
    if !l.siege().set_up {
        if !l.try_to_setup_siege() {
            return;
        }
        if !claim() {
            l.siege().abandon();
            return;
        }
        l.siege().set_up = true;
    }
    if l.siege().next_spawn_time > 0 {
        l.siege().next_spawn_time -= 1;
        return;
    }
    l.siege().next_spawn_time = 2;
    if l.siege().zombies_to_spawn > 0 {
        l.try_spawn_siege_zombie();
        l.siege().zombies_to_spawn -= 1;
    } else {
        l.siege().tonight = false;
    }
}

/// `VillageSiege.tryToSetupSiege`: the first player standing in a village
/// picks a spot 32 blocks away (ten tries); true when one stood in a
/// village, even if no spot was found.
pub fn try_to_setup<L: SiegeLevel + ?Sized>(l: &mut L) -> bool {
    let centers = l.village_centers();
    for player in l.players() {
        if player.spectator {
            continue;
        }
        let center = block_of(player.position);
        if !L::is_village(&centers, center)
            || l.biome_tag("minecraft:without_zombie_sieges", center)
        {
            continue;
        }
        for _ in 0..10 {
            let angle = l.parts().world.random.next_float() * std::f32::consts::TAU;
            let spot = [
                center[0] + (angle.cos() * 32.0).floor() as i32,
                center[1],
                center[2] + (angle.sin() * 32.0).floor() as i32,
            ];
            if let Some(attempted_pos) = l.find_siege_spawn_pos(&centers, spot) {
                if l.village_siege_cancelled(player.uuid, attempted_pos) {
                    return false;
                }
                let siege = l.siege();
                siege.spot = spot;
                siege.next_spawn_time = 0;
                siege.zombies_to_spawn = 20;
                break;
            }
        }
        return true;
    }
    false
}

/// `VillageSiege.trySpawn`: one zombie, finalized where `new Zombie` stands
/// (the world origin), then snapped to its spot in a random yaw
/// ([`SiegeLevel::spawn_siege_zombie`]).
pub fn try_spawn<L: SiegeLevel + ?Sized>(l: &mut L) {
    let centers = l.village_centers();
    let spot = l.siege().spot;
    let Some(at) = l.find_siege_spawn_pos(&centers, spot) else {
        return;
    };
    l.spawn_siege_zombie(at);
}

/// `ServerLevel.isVillage`: within one section of a village.
pub fn is_village(centers: &HashSet<(i32, i32, i32)>, pos: [i32; 3]) -> bool {
    sections_to_village(centers, section(pos)) <= 1
}

/// `VillageSiege.findRandomSpawnPos`: ten tries within 8 blocks of the
/// spot for a village column where a zombie may spawn.
pub fn find_spawn_pos<L: SiegeLevel + ?Sized>(
    l: &mut L,
    centers: &HashSet<(i32, i32, i32)>,
    spot: [i32; 3],
) -> Option<[f64; 3]> {
    for _ in 0..10 {
        let world = l.parts().world;
        let x = spot[0] + world.random.next_int_bound(16).unwrap_or(0) - 8;
        let z = spot[2] + world.random.next_int_bound(16).unwrap_or(0) - 8;
        if !world.chunks.contains_key(&(x >> 4, z >> 4)) {
            continue;
        }
        let y = l.surface_height(x, z);
        if L::is_village(centers, [x, y, z])
            && l.check_spawn_rules(
                "minecraft:zombie",
                Species::Zombie,
                spawn_rules::Reason::Event,
                [x, y, z],
            )
        {
            return Some([f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]);
        }
    }
    None
}

fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}
