"""Run the outline filter and native selection with a fake mod and renderer."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class BlockHighlightHookTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_cancel_filters_only_the_target_outline(self):
        source = (ROOT / "crates/horizon-client/src/game/loop_split/game_render_scene.rs").read_text(encoding="utf-8")
        call = source.index("self.native_block_highlight(")
        gate = source.index("let spectator_hit =")
        end = source.index(".map(|h| {", call)
        assignment = source.index("pack_inputs.selected_block =", end)
        selection = source.rindex("\n        if ", end, assignment)
        selection_end = source.index("\n        }", assignment) + len("\n        }")
        hud = (ROOT / "crates/horizon-client/src/game/interface/hud_render.rs").read_text(encoding="utf-8")
        gate_helper = hud.index("pub(super) fn block_outline_drawn(")
        gate_helper_end = hud.index("\n}", gate_helper) + 2
        hand = (
            ROOT / "crates/horizon-client/src/game/items/hand.rs"
        ).read_text(encoding="utf-8")
        predicate = hand.index("fn block_outline_allowed")
        self.assertLess(predicate, hand.index("fn block_is_empty_lectern", predicate))
        body = hand[predicate : hand.index("fn block_is_empty_lectern", predicate)]
        self.assertIn("self.spectator()", body)
        self.assertIn("self.block_interactable_for_spectator(hit)", body)
        self.assertIn("self.may_build()", body)
        self.assertIn("!self.block_action_restricted(hit.pos)", body)
        self.assertIn("self.can_place_on_in_adventure(hit.pos)", body)
        fixture = r"""
use std::cell::Cell;
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit { pos: [i32; 3] }
#[derive(Clone, Copy, Debug, PartialEq)]
struct BlockStateId(u32);
struct World;
impl World { fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId { assert_eq!([x,y,z], [1,2,3]); BlockStateId(42) } }
struct Ui { hide_gui: bool }
struct Renderer;
impl Renderer { fn native_pack_name(&self) -> Option<&str> { Some("selection") } }
type Selection = ([i32; 3], Option<u32>);
#[derive(Default)]
struct PackInputs { selected_block: Option<Selection> }
struct Game {
    world: World, ui: Ui, hit: Option<Hit>, cancel: bool, calls: Cell<usize>,
    allowed: bool, spectator: bool, entity: bool, panorama: bool, renderer: Option<Renderer>, pack: (),
}
HUD_GATE
impl Game {
    fn native_block_highlight(&self, pos: [i32; 3], state: BlockStateId, partial: f32, canceled: &mut bool) {
        assert_eq!(pos, [1,2,3]); assert_eq!(state, BlockStateId(42)); assert_eq!(partial, 0.5);
        self.calls.set(self.calls.get()+1); *canceled = self.cancel;
    }
    fn pick(&self) -> Option<Hit> { self.hit }
    fn crosshair_state(&self, [x, y, z]: [i32; 3]) -> BlockStateId { self.world.block(x, y, z) }
    fn spectator(&self) -> bool { self.spectator }
    fn may_build(&self) -> bool { false }
    fn entity_targeted(&self) -> bool { self.entity }
    fn shows_panorama(&self) -> bool { self.panorama }
    fn block_outline_allowed(&self, _: &Hit) -> bool { self.allowed }
    fn block_particle_layer(_: &(), state: BlockStateId) -> Option<u32> {
        assert_eq!(state, BlockStateId(42));
        Some(17)
    }
    fn filter(&self) -> (Option<Hit>, Option<Selection>) {
        let alpha = 0.5;
        let adventure = !self.spectator;
        OUTLINE_FILTER.copied()
        } else {
            None
        };
        let mut pack_inputs = PackInputs::default();
        SELECTION
        (outline, pack_inputs.selected_block)
    }
}
const HIT: Hit = Hit { pos: [1,2,3] };
const SELECTED: Option<Selection> = Some((HIT.pos, Some(17)));
fn game() -> Game {
    Game {
        world: World, ui: Ui { hide_gui: false }, hit: Some(HIT), cancel: false,
        calls: Cell::new(0), allowed: true, spectator: false, entity: false,
        panorama: false, renderer: Some(Renderer), pack: (),
    }
}
#[test]
fn only_allowed_visible_outlines_reach_the_mod() {
    for visible in [game(), Game { spectator: true, ..game() }] {
        assert_eq!(visible.filter(), (Some(HIT), SELECTED));
        assert_eq!(visible.calls.get(), 1);
    }
    let canceled = Game { cancel: true, ..game() };
    assert_eq!(canceled.filter(), (None, SELECTED));
    assert_eq!(canceled.calls.get(), 1);
    for denied in [
        Game { allowed: false, ..game() },
        Game { allowed: false, spectator: true, ..game() },
        Game { ui: Ui { hide_gui: true }, ..game() },
    ] {
        assert_eq!(denied.filter(), (None, SELECTED));
        assert_eq!(denied.calls.get(), 0);
    }
}
#[test]
fn an_entity_panorama_or_miss_clears_the_selection() {
    for missing in [
        Game { entity: true, ..game() },
        Game { panorama: true, ..game() },
        Game { hit: None, ..game() },
    ] {
        assert_eq!(missing.filter(), (None, None));
        assert_eq!(missing.calls.get(), 0);
    }
    assert_eq!(Game { renderer: None, ..game() }.filter(), (Some(HIT), None));
}
""".replace("HUD_GATE", hud[gate_helper:gate_helper_end].replace("pub(super) ", "")).replace(
            "OUTLINE_FILTER", source[gate:end]
        ).replace("SELECTION", source[selection:selection_end])
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "outline.rs", Path(folder) / "outline.exe"
            src.write_text(fixture)
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
