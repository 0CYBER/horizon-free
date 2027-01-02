"""Exercise the live remote_mining method with scripted world and packet sinks.

Vanilla reference: MultiPlayerGameMode.startDestroyBlock/continueDestroyBlock.
The first_person parity harness separately checks consecutive instant breaks
against the pinned client; this fixture catches drift in the multiplayer path.
"""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(shutil.which("rustc"), "requires Rust")
class RemoteMiningTests(unittest.TestCase):
    def test_break_timing_and_packets(self):
        source = (next(ROOT.glob('crates/horizon-client/src/game/*/remote/mining.rs'))).read_text()
        start = source.index("    pub(super) fn stop_remote_mining_body(")
        end = source.index("    pub(super) fn veto_mining_prediction_body(", start)
        fixture = r'''
#![allow(dead_code)]
#[derive(Clone, Copy)]
struct Hit { pos: [i32; 3], face: u8 }
/// The held stack: `ItemStack.item`, which the debug-stick check reads.
struct Stack { item: &'static str }
struct Mining { pos: [i32; 3], progress: f32, per_tick: f32, ticks: u32 }
impl Mining {
    fn stage(&self) -> Option<u8> {
        (self.progress > 0.0).then(|| ((self.progress * 10.0) as u8).min(9))
    }
}
#[derive(Default)]
struct Remote { destroy_delay: u32, destroying: Option<([i32; 3], u8, f32)>, destroying_item: String, is_destroying: bool }
struct Ground { on_ground: bool }
struct Player { ground: Ground }
#[derive(Clone)]
struct Sounds { hit: String, volume: f32, pitch: f32 }
#[derive(Clone)]
struct Facts { hardness: f32, name: String, requires_tool: bool, sounds: Sounds }
struct Resources { facts: Facts, speed: f32, tool_allows_creative: bool }
impl Resources {
    fn can_destroy_block(&self, _: Option<&Stack>, creative: bool) -> bool {
        !creative || self.tool_allows_creative
    }
    fn facts(&self) -> &Self { self }
    fn items(&self) -> &Self { self }
    fn get(&self, _: u32) -> &Facts { &self.facts }
    fn is_air(&self, state: u32) -> bool { state == 0 }
    fn mining_speed(&self, _: Option<&()>, _: &str) -> f32 { self.speed }
    fn correct_for_drops(&self, _: Option<&()>, _: &str) -> bool { true }
}
#[derive(Default)]
struct World { broken: Vec<[i32; 3]>, lit: Vec<[i32; 3]> }
impl World {
    fn block(&self, x: i32, y: i32, z: i32) -> u32 {
        // 1: plain, 2: the lit preview's state, 0: broken away.
        if self.broken.contains(&[x, y, z]) { 0 }
        else if self.lit.contains(&[x, y, z]) { 2 }
        else { 1 }
    }
}
struct Audio { played: Vec<String> }
impl Audio {
    fn play(&mut self, name: &str, _: Option<[f64; 3]>, _: f32, _: f32) {
        self.played.push(name.to_string());
    }
}
mod play {
    #[derive(Debug, PartialEq)]
    pub struct PlayerAction {
        pub action: u8, pub pos: [i32; 3], pub direction: u8, pub sequence: i32,
    }
}
enum S { PlayerAction(play::PlayerAction) }
fn face_direction(face: u8) -> u8 { face }
/// WorldBorder.isWithinBounds for a square border of half-width `half` at the origin.
struct Border { half: f64 }
impl Border {
    fn contains(&self, x: f64, z: f64) -> bool { x.abs() < self.half && z.abs() < self.half }
}
struct Game {
    remote: Option<Remote>, mining: Option<Mining>, creative: bool,
    world: World, res: Resources, player: Option<Player>, audio: Audio,
    hit: Hit, sequence: i32, packets: Vec<play::PlayerAction>, restricted: bool,
    veto: bool, border: Border, lit_predictions: Vec<([i32; 3], u32, i32)>,
    break_states: Vec<u32>, break_progress: Vec<([i32; 3], i32)>,
}
impl Game {
    fn main_hand_key(&self) -> String { String::new() }
    fn same_destroying_item(&self, began: &String) -> bool { *began == self.main_hand_key() }
    fn reset_attack_strength(&mut self) {}
    fn new(hardness: f32, speed: f32, creative: bool) -> Self {
        Self {
            remote: Some(Remote::default()), mining: None, creative,
            world: World::default(),
            res: Resources { facts: Facts { hardness, name: "block".into(),
                requires_tool: false, sounds: Sounds { hit: "hit".into(), volume: 1.0, pitch: 1.0 } }, speed, tool_allows_creative: true },
            player: Some(Player { ground: Ground { on_ground: true } }),
            audio: Audio { played: Vec::new() },
            hit: Hit { pos: [0, 64, 0], face: 1 }, sequence: 0, packets: vec![],
            restricted: false, veto: false, border: Border { half: 1.0e6 },
            lit_predictions: Vec::new(), break_states: Vec::new(),
            break_progress: Vec::new(),
        }
    }
    fn pick(&self) -> Option<Hit> { Some(self.hit) }
    fn held(&self) -> Option<&Stack> { None }
    // Player.blockActionRestricted: adventure without a can_break item.
    fn remote_break_restricted(&self, _: [i32; 3]) -> bool { self.restricted }
    fn veto_mining_prediction(&self, _: [i32; 3], _: u8, _: bool, _: f32) -> bool {
        self.veto
    }
    // Game::destroy_progress (hand.rs) for a harvestable block on the ground.
    fn destroy_progress(&self, _: [i32; 3]) -> f32 {
        self.res.speed / self.res.facts.hardness / 30.0
    }
    fn next_sequence(&mut self) -> i32 { self.sequence += 1; self.sequence }
    fn predict_break(&mut self, pos: [i32; 3], state: u32, _: i32) {
        self.break_states.push(state);
        self.world.broken.push(pos);
    }
    fn send(&mut self, S::PlayerAction(packet): S) { self.packets.push(packet); }
    fn crack_particle(&mut self, _: [i32; 3], _: u8, _: u32) {}
    // RedStoneOreBlock.attack's dust (sculk.rs): no particles in this fixture.
    fn redstone_ore_particles(&mut self, _: [i32; 3]) {}
    // RedStoneOreBlock.interact's lit preview (break_prediction.rs): recorded
    // under the START sequence and set on this fixture's world (state 2).
    fn predict_redstone_ore_lit(&mut self, pos: [i32; 3], state: u32, seq: i32) {
        self.lit_predictions.push((pos, state, seq));
        self.world.lit.push(pos);
    }
    // ClientLevel.addBreakingBlockEffects: the hit sound once, when the dig
    // starts; the server's level events play it while the block is mined.
    fn breaking_block_effects(&mut self, _: [i32; 3], _: u8, play_sound: bool) {
        if play_sound {
            self.audio.play("hit", None, 1.0, 1.0);
        }
    }
    // Tutorial.onDestroyBlock (tutorial.rs): the hints play no part in mining.
    fn tutorial_destroy<T>(&mut self, _: T, _: f32) {}
    fn local_client_break_progress(&mut self, pos: [i32; 3], progress: i32) {
        self.break_progress.push((pos, progress));
    }
METHOD
}
fn main() {
    let mut game = Game::new(1.0, 1.0, false);
    game.veto = true;
    assert!(!game.remote_mining(true));
    assert!(game.packets.is_empty());
    assert!(game.mining.is_none());
    // A vetoed start predicts nothing, lit included.
    assert!(game.lit_predictions.is_empty());
    game.veto = false;
    assert!(game.remote_mining(true));
    // state.attack previews the ore lit under the START sequence.
    assert_eq!(game.lit_predictions, [([0, 64, 0], 1, 1)]);
    let before = game.remote.as_ref().unwrap().destroying;
    game.veto = true;
    assert!(!game.remote_mining(false));
    assert_eq!(game.remote.as_ref().unwrap().destroying, before);
    assert!(game.remote.as_ref().unwrap().is_destroying);
    assert!(game.stop_remote_mining());
    assert!(!game.stop_remote_mining());
    assert_eq!(game.packets.iter().map(|p| p.action).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(game.break_progress, [([0, 64, 0], -1), ([0, 64, 0], -1)]);

    // Zero-hardness blocks and a tool fast enough to break in one tick.
    for (hardness, speed) in [(0.0, 1.0), (0.5, 15.0), (0.5, 30.0)] {
        let mut game = Game::new(hardness, speed, false);
        for tick in 0..8 {
            game.hit.pos[0] = tick;
            game.remote_mining(tick == 0);
            assert_eq!(game.world.broken.len(), tick as usize + 1,
                "instant break must happen every held tick");
            let remote = game.remote.as_ref().unwrap();
            assert_eq!(remote.destroy_delay, 0);
            assert!(remote.destroying.is_none());
            assert!(game.mining.is_none());
            assert_eq!(game.packets[tick as usize], play::PlayerAction {
                action: 0, pos: [tick, 64, 0], direction: 1, sequence: tick + 1,
            });
        }
        assert_eq!(game.packets.len(), 8, "instant breaks only send START");
        // Each instant break removes the lit preview attack just set.
        assert!(game.break_states.iter().all(|s| *s == 2),
            "instant break must start from the lit state: {:?}", game.break_states);
    }
    // Gradual breaking still sends STOP and waits five continuation ticks.
    let mut game = Game::new(1.0, 15.0, false);
    game.remote_mining(true);
    assert!(game.world.broken.is_empty());
    // The dig plays the hit sound once, when it starts (#2277): the server's
    // destroy progress level events play it while the block is mined.
    assert_eq!(game.audio.played, ["hit"]);
    game.remote_mining(false);
    assert!(game.world.broken.is_empty());
    game.remote_mining(false);
    assert_eq!(game.world.broken.len(), 1);
    assert_eq!(game.audio.played, ["hit"], "the client must not play the mining sound in the loop");
    assert_eq!(game.packets.iter().map(|p| p.action).collect::<Vec<_>>(), [0, 3]);
    assert_eq!(
        game.break_progress,
        [([0, 64, 0], -1), ([0, 64, 0], 5), ([0, 64, 0], -1)]
    );
    assert_eq!(game.remote.as_ref().unwrap().destroy_delay, 5);
    game.hit.pos[0] = 1;
    for _ in 0..5 {
        game.remote_mining(false);
        assert_eq!(game.packets.len(), 2);
    }
    game.remote_mining(false);
    assert_eq!(game.packets.len(), 3);
    assert_eq!(game.packets[2].action, 0);
    // Creative also keeps its five-tick delay, even for zero-hardness blocks.
    let mut game = Game::new(0.0, 1.0, true);
    game.remote_mining(true);
    game.hit.pos[0] = 1;
    assert_eq!(game.remote.as_ref().unwrap().destroy_delay, 5);
    for _ in 0..5 {
        game.remote_mining(false);
        assert_eq!(game.world.broken.len(), 1);
    }
    game.remote_mining(false);
    assert_eq!(game.world.broken.len(), 2);
    assert_eq!(game.remote.as_ref().unwrap().destroy_delay, 5);
    // A restricted tool predicts no break in Creative, but the click still sends its START
    // (MultiPlayerGameMode.startDestroyBlock).
    let mut game = Game::new(1.0, 1.0, true);
    game.res.tool_allows_creative = false;
    game.remote_mining(true);
    game.remote_mining(false);
    assert!(game.world.broken.is_empty());
    assert_eq!(game.packets.len(), 1);
    assert_eq!(game.packets.remove(0).action, 0);
    // Survival still mines with the same tool. Releasing the button aborts the crack.
    game.creative = false;
    game.remote_mining(true);
    assert_eq!(game.packets[0].action, 0);
    game.stop_remote_mining();
    assert_eq!(game.packets.iter().map(|p| p.action).collect::<Vec<_>>(), [0, 2]);
    // stopDestroyBlock keeps destroyBlockPos and the item and zeroes only the progress, so a
    // resumed dig on the same block sends no new START (#4124).
    let stopped = game.remote.as_ref().unwrap();
    assert_eq!(
        stopped.destroying.map(|(p, _, progress)| (p, progress)),
        Some((game.hit.pos, 0.0))
    );
    assert!(!stopped.is_destroying);
    assert!(game.world.broken.is_empty());
    // An adventure player without can_break (#3027): startDestroyBlock
    // refuses before predicting, so nothing breaks, cracks or is sent.
    for (hardness, speed) in [(0.0, 1.0), (1.0, 15.0)] {
        let mut game = Game::new(hardness, speed, false);
        game.restricted = true;
        game.remote_mining(true);
        for _ in 0..40 {
            game.remote_mining(false);
        }
        assert!(game.world.broken.is_empty());
        assert!(game.packets.is_empty());
        assert!(game.audio.played.is_empty());
        assert!(game.mining.is_none());
        assert!(game.remote.as_ref().unwrap().destroying.is_none());
    }
    // A block outside the world border: startDestroyBlock returns false before
    // its creative branch, so neither mode predicts, sends or swings (#19898).
    for creative in [false, true] {
        let mut game = Game::new(1.0, 1.0, creative);
        game.border = Border { half: 8.0 };
        game.hit.pos = [20, 64, 0];
        assert!(!game.remote_mining(true));
        assert!(!game.remote_mining(false));
        assert!(game.world.broken.is_empty());
        assert!(game.packets.is_empty());
        assert!(game.audio.played.is_empty());
        assert!(game.mining.is_none());
    }
    // Repeated stages during a slow dig are each reported, followed by -1 on stop.
    let mut game = Game::new(1.0, 1.0, false);
    assert!(game.remote_mining(true));
    assert!(game.remote_mining(false));
    assert!(game.remote_mining(false));
    assert!(game.remote_mining(false));
    assert!(game.stop_remote_mining());
    assert_eq!(
        game.break_progress,
        [
            ([0, 64, 0], -1),
            ([0, 64, 0], 0),
            ([0, 64, 0], 0),
            ([0, 64, 0], 1),
            ([0, 64, 0], -1),
        ]
    );
}
'''.replace("METHOD", source[start:end].replace("pub(super) fn", "fn").replace("_body(", "("))
        with tempfile.TemporaryDirectory(prefix="remote-mining-") as directory:
            path = Path(directory)
            (path / "main.rs").write_text(fixture)
            probe = path / ("probe.exe" if os.name == "nt" else "probe")
            compile_result = subprocess.run(
                ["rustc", "--edition=2024", str(path / "main.rs"), "-o", str(probe)],
                capture_output=True, text=True,
            )
            self.assertEqual(compile_result.returncode, 0, compile_result.stderr)
            result = subprocess.run([str(probe)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
