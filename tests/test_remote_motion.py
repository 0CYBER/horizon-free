"""Exercise Entity motion delivery through the live multiplayer handler."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(shutil.which("rustc"), "requires Rust")
class RemoteMotionTests(unittest.TestCase):
    def test_mob_velocity_reaches_squid_animation(self):
        source = (next(ROOT.glob('crates/horizon-client/src/game/*/remote/entity_updates.rs'))).read_text()
        start = source.index("    pub(super) fn remote_motion_body(")
        end = source.index("    pub(super) fn apply_remote_health_body(", start)
        fixture = r'''
#![allow(dead_code)]
use std::collections::HashMap;
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Vec3(f64, f64, f64);
impl Vec3 {
    fn new(x: f64, y: f64, z: f64) -> Self { Self(x,y,z) }
    fn length_squared(self) -> f64 { self.0 * self.0 + self.1 * self.1 + self.2 * self.2 }
}
#[derive(Default)]
struct ArrowState { in_ground: bool, life: i32 }
#[derive(Default)]
struct Entity {
    id: u32, velocity: Vec3, arrow: Option<ArrowState>, stuck: bool, in_ground: bool, in_ground_time: u32,
}
// Scoped entity edits used by remote motion.
trait EditEntity { fn update<R>(&mut self, i: usize, edit: impl FnOnce(&mut Entity) -> R) -> R; }
impl EditEntity for Vec<Entity> { fn update<R>(&mut self, i: usize, edit: impl FnOnce(&mut Entity) -> R) -> R { edit(&mut self[i]) }
}
#[derive(Default)]
struct GeneralEntities;
impl GeneralEntities { fn set_motion(&mut self, _id: i32, _velocity: [f64; 3]) -> bool { false } }
#[derive(Default)]
struct PendingItem { position: [f64; 3], velocity: Vec3, no_gravity: bool }
#[derive(Default)]
struct Remote { pending_items: HashMap<i32, PendingItem>, general_entities: GeneralEntities }
#[derive(Default)]
struct Creatures { projectiles: Vec<Entity> }
#[derive(Default)]
struct GeneralStore { rows: Vec<Entity> }
#[derive(Default)]
struct ResidentEntities { general: GeneralStore }
#[derive(Default)]
struct Potions;
impl Potions { fn remote_thrown_motion(&mut self, _id: u32, _v: Vec3) -> bool { false } }
#[derive(Default)]
struct End;
impl End { fn remote_eye_motion(&mut self, _id: u32, _v: [f64; 3]) {} }
// game/mobs/mob_index.rs: the same answers as a linear search.
#[derive(Default)]
struct MobIndex;
impl MobIndex {
    fn get_mut<'a>(&mut self, mobs: &'a mut [Entity], id: u32) -> Option<&'a mut Entity> {
        mobs.iter_mut().find(|m| m.id == id)
    }
}
// mob_index::IdIndex for the item / falling-block / TNT / orb lists: the
// same answers as a linear search.
#[derive(Default)]
struct IdIndex;
impl IdIndex {
    fn find<T>(&mut self, items: &[T], id_of: impl Fn(&T) -> u32, id: u32) -> Option<usize> {
        items.iter().position(|item| id_of(item) == id)
    }
}
#[derive(Clone, Copy, PartialEq)]
enum TrackedKind { Item, FallingBlock, Tnt, ExperienceOrb, Other }
#[derive(Default)]
struct Game {
    mobs: Vec<Entity>, mob_index: MobIndex, dropped: Vec<Entity>, falling: Vec<Entity>, tnts: Vec<Entity>, orbs: Vec<Entity>,
    dropped_index: IdIndex, falling_index: IdIndex, tnt_index: IdIndex, orb_index: IdIndex,
    creatures: Creatures, dragon_fireballs: Vec<Entity>, tridents: Vec<Entity>,
    rockets: Vec<Entity>, carts: Vec<Entity>, boats: Vec<Entity>, remote: Option<Remote>,
    potions: Potions, end: End, resident_entities: ResidentEntities,
}
impl Game {
fn tracked_entity_kind(&self, id: i32) -> TrackedKind {
    if self.dropped.iter().any(|d| d.id == id as u32) { TrackedKind::Item }
    else if self.falling.iter().any(|f| f.id == id as u32) { TrackedKind::FallingBlock }
    else if self.tnts.iter().any(|t| t.id == id as u32) { TrackedKind::Tnt }
    else if self.orbs.iter().any(|o| o.id == id as u32) { TrackedKind::ExperienceOrb }
    else { TrackedKind::Other }
}
fn remote_dragon_motion(&mut self, _id: i32, _velocity: [f64; 3]) {}
fn remote_hook_motion(&mut self, _id: u32, _v: Vec3) -> bool { false }
METHOD
}
fn main() {
    let mut game = Game::default();
    game.mobs.push(Entity { id: 42, ..Entity::default() });
    game.dropped.push(Entity { id: 43, ..Entity::default() });
    // AddEntity initial motion and subsequent SetEntityMotion share this handler.
    for motion in [[0.12, -0.04, 0.08], [-0.05, 0.03, 0.2], [0.0; 3]] {
        game.remote_motion(42, motion);
        assert_eq!(game.mobs[0].velocity, Vec3::new(motion[0], motion[1], motion[2]));
        assert_eq!(game.dropped[0].velocity, Vec3::default());
    }
    game.remote_motion(43, [0.1, 0.2, 0.3]);
    assert_eq!(game.dropped[0].velocity, Vec3::new(0.1, 0.2, 0.3));
    game.carts.push(Entity { id: 44, ..Entity::default() });
    game.remote_motion(44, [-0.7, 0.25, 1.5]);
    assert_eq!(game.carts[0].velocity, Vec3::new(-0.7, 0.25, 1.5));
    game.boats.push(Entity { id: 47, ..Entity::default() });
    game.remote_motion(47, [0.25, 0.4, -0.15]);
    assert_eq!(game.boats[0].velocity, Vec3::new(0.25, 0.4, -0.15));
    game.resident_entities.general.rows.push(Entity { id: 48, ..Entity::default() });
    game.remote_motion(48, [0.125, -0.5, 0.25]);
    assert_eq!(game.resident_entities.general.rows[0].velocity, Vec3::new(0.125, -0.5, 0.25));
    assert_eq!(game.boats[0].velocity, Vec3::new(0.25, 0.4, -0.15));
    game.remote_motion(999, [1.0; 3]); // Untracked entity is harmless.
    assert_eq!(game.resident_entities.general.rows[0].velocity, Vec3::new(0.125, -0.5, 0.25));
    // AbstractArrow.lerpMotion: life restarts on any motion; only a non-zero
    // motion takes a stuck arrow or trident out of its block.
    let stuck_arrow = |id| Entity {
        id, stuck: true, arrow: Some(ArrowState { in_ground: true, life: 600 }), ..Entity::default()
    };
    game.creatures.projectiles.push(stuck_arrow(46));
    game.remote_motion(46, [0.0; 3]);
    let a = &game.creatures.projectiles[0];
    assert!(a.stuck && a.arrow.as_ref().unwrap().in_ground);
    assert_eq!(a.arrow.as_ref().unwrap().life, 0);
    game.creatures.projectiles[0].arrow.as_mut().unwrap().life = 600;
    game.remote_motion(46, [0.0, 0.5, 0.0]);
    let a = &game.creatures.projectiles[0];
    assert!(!a.stuck && !a.arrow.as_ref().unwrap().in_ground);
    assert_eq!(a.arrow.as_ref().unwrap().life, 0);
    game.tridents.push(Entity { id: 45, in_ground: true, in_ground_time: 30, ..Entity::default() });
    game.remote_motion(45, [0.0; 3]);
    assert!(game.tridents[0].in_ground);
    assert_eq!(game.tridents[0].in_ground_time, 0);
    game.remote_motion(45, [0.1, 0.0, 0.0]);
    assert!(!game.tridents[0].in_ground);
}
'''.replace("METHOD", source[start:end].replace("pub(super) fn", "fn").replace("_body(", "("))
        with tempfile.TemporaryDirectory(prefix="remote-motion-") as directory:
            path = Path(directory)
            (path / "main.rs").write_text(fixture)
            subprocess.run(["rustc", "--edition=2024", str(path / "main.rs"), "-o", str(path / "probe")],
                           check=True, capture_output=True, text=True)
            result = subprocess.run([str(path / "probe")], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
