//! `draw.block_entity` (daily, with the game's resources): a mod's block entity drawn away from
//! its block. Its block's part draws a copy under the caller's pose, at the caller's block, with
//! the copy's saved fields; a second such draw from inside it is refused; a block with no part
//! draws nothing. `block_entity_type` names the type a mod declared for its block.
use super::native_block_entity_draw::BlockEntityDraw;
use glam::{Mat4, Vec3};
use horizon_client::block_entity_render::diffuse_lights;
use mod_api::{
    BlockEntityPart, BlockEntitySubmitEvent, BlockPart, BlockState, BlocksEvent, ClientHost,
    Compound, Hooks, Identifier, Registrar, RegistrationContext, SceneBlockEntity, Tag,
};
use std::sync::Mutex;

const BLOCK: &str = "nest_crate:crate";
const KIND: &str = "nest_crate:crate";
/// The frame's block: the copy's part sees it as its `pos`.
const AT: [i32; 3] = [5, 70, -3];
/// The state of `BLOCK`, for the part's try to draw itself.
static STATE: Mutex<Option<BlockState>> = Mutex::new(None);
/// What each submit saw: its `pos`, the `phase` field, and whether a draw from inside it drew.
static SEEN: Mutex<Vec<([i32; 3], i32, bool)>> = Mutex::new(Vec::new());

struct Crate;
#[mod_api::horizon_part]
impl BlockPart for Crate {}
#[mod_api::horizon_part]
impl BlockEntityPart for Crate {
    /// One stone quad whose x follows the `phase` field, then a try to draw itself inside.
    fn block_entity_submit(&self, _: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
        let Some(Tag::Int(phase)) = event.entity.nbt.get(&"phase".into()).cloned() else {
            panic!("the copy has no phase field");
        };
        let x = phase as f32 / 16.0;
        let draw = &mut *event.draw;
        assert!(draw.quad(
            "block/stone",
            [
                [x, 1.0, 0.0],
                [x, 0.0, 0.0],
                [x + 0.5, 0.0, 0.0],
                [x + 0.5, 1.0, 0.0],
            ],
            [0.0, 0.0, 16.0, 16.0],
            0xFFFF_FFFF,
        ));
        let state = STATE.lock().unwrap().unwrap();
        let again = SceneBlockEntity::new(
            Identifier::parse(event.entity.id()).unwrap(),
            Default::default(),
        );
        let inside = draw.block_entity(state, &again);
        SEEN.lock().unwrap().push((event.pos, phase, inside));
    }
}

struct Nest;
#[mod_api::__subscriptions]
impl Hooks for Nest {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let kind = r.block_entity_type("crate").blocks(&[BLOCK]).build();
        r.block_entity_part(&kind, Crate).unwrap();
    }
    fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event
            .blocks
            .push(mod_api::Block::new(BLOCK, "minecraft:stone"));
    }
}

fn entity(phase: i32) -> SceneBlockEntity {
    let mut entity = SceneBlockEntity::new(Identifier::parse(KIND).unwrap(), Default::default());
    let mut nbt = Compound::new();
    nbt.insert("phase".into(), Tag::Int(phase));
    entity.fields.nbt = nbt;
    entity
}

#[test]
#[ignore = "daily"]
fn a_mod_block_entity_is_drawn_away_from_its_block_under_the_callers_pose() {
    use crate::game::api_values::TryIntoApi as _;
    use crate::game::execution_role::ExecutionRole;
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_role};

    if run_fresh_cases(
        "game::native_block_entity_nested_tests::a_mod_block_entity_is_drawn_away_from_its_block_under_the_callers_pose",
        "HORIZON_NESTED_BLOCK_ENTITY_CHILD",
        &["game"],
    ) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("nest_crate", Box::new(Nest))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    with_game_role(root, ExecutionRole::Client, |game| {
        let registry = &game.pack.assets.registry;
        let state = registry.default_state(BLOCK).unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let chest = registry.default_state("minecraft:chest").unwrap();
        // the type a mod declared for its block; vanilla blocks as before
        assert_eq!(
            game.block_state_block_entity_type(state).as_deref(),
            Some(KIND)
        );
        assert_eq!(game.block_state_block_entity_type(stone), None);
        assert_eq!(
            game.block_state_block_entity_type(chest).as_deref(),
            Some("minecraft:chest")
        );

        let api = state.try_into_api().unwrap();
        *STATE.lock().unwrap() = Some(api);
        let pose = Mat4::from_translation(Vec3::new(2.0, 3.0, 4.0))
            * Mat4::from_scale(Vec3::splat(0.5))
            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let frame = || {
            BlockEntityDraw::posed(
                0.5,
                100,
                0x00F0_00F0,
                AT,
                pose,
                diffuse_lights(false),
                Vec::new(),
            )
        };

        let mut draw = frame();
        assert!(game.native_draw_block_entity(&mut draw, api, &entity(4)));
        assert_eq!(
            std::mem::take(&mut *SEEN.lock().unwrap()),
            [(AT, 4, false)],
            "the copy draws once, at the frame's block, and cannot draw itself inside"
        );
        let (vertices, _) = draw.into_turning();
        assert_eq!(vertices.len(), 4);
        // the quad's top corner at x = 4 / 16, posed by the caller: turned a quarter about +y
        // (+x to -z), halved, then moved
        let want = pose.transform_point3(Vec3::new(0.25, 1.0, 0.0));
        let got = Vec3::from_array(vertices[0].pos);
        assert!(got.distance(want) < 1e-4, "{got} != {want}");
        assert!(got.distance(Vec3::new(2.0, 3.5, 3.875)) < 1e-4, "{got}");
        assert_eq!(vertices[0].light, 0x00F0_00F0, "the frame's light");

        // the saved fields reach the copy
        let mut draw = frame();
        assert!(game.native_draw_block_entity(&mut draw, api, &entity(8)));
        assert_eq!(SEEN.lock().unwrap().pop().map(|seen| seen.1), Some(8));

        // a block with no part draws nothing
        let mut draw = frame();
        let stone = stone.try_into_api().unwrap();
        assert!(!game.native_draw_block_entity(&mut draw, stone, &entity(4)));
        assert!(draw.into_turning().0.is_empty());
        assert!(SEEN.lock().unwrap().is_empty());
    });
}
