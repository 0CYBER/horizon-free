//! Pure player-model, preview, rotation, visibility and ray-shape helpers
//! backing `horizon-client`'s perspective and third-person camera subsystem.
mod preview;
pub use preview::{
    PreviewGlint, PreviewQuad, emit_preview, entity_in_ui_shade, player_preview_quads,
    player_preview_quads_no_cull, preview_glint_quads,
};

use horizon_client::{
    mobs::{Anim, Brain, MobType},
    mouse::Rotation,
};
use horizon_core::geometry::{Aabb, ShapeOp, Vec3, VoxelShape};
use horizon_world::registry::BlockStateId;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub fn outline_offset(
    tables: &horizon_client::mesher::MeshTables,
    state: BlockStateId,
    x: i32,
    z: i32,
    follows_offset: bool,
) -> [f64; 3] {
    if follows_offset {
        tables.offset(state, x, z).unwrap_or([0.0; 3])
    } else {
        [0.0; 3]
    }
}

pub fn ray_shape_from_boxes(boxes: &[[f64; 6]]) -> io::Result<VoxelShape> {
    let mut shape = VoxelShape::empty();
    for b in boxes {
        let part = VoxelShape::from_box(Aabb::new(
            Vec3::new(b[0], b[1], b[2]),
            Vec3::new(b[3], b[4], b[5]),
        ))
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
        shape = shape
            .join(&part, ShapeOp::OR)
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
    }
    Ok(shape)
}

/// `Entity.isInvisible` for the window's player: shared flag 5 as its server
/// sets it (`shared_flag`), with the Invisibility effect or by a plugin's
/// `setInvisible` alone, as pose plugins hide the real body under the pose
/// (#3788); a world in the frame has only the effect.
pub fn own_invisible(effects: &horizon_client::effects::PlayerEffects, shared_flag: bool) -> bool {
    shared_flag || effects.get("invisibility").is_some()
}
/// `Entity.isCurrentlyGlowing` for the window's player: shared flag 6 as its server
/// sets it (`shared_flag`), from the Glowing effect or the `Glowing` tag a command or
/// a plugin's `setGlowing` gives, which no effect shows (#18838); a world in the frame
/// has only the effect.
pub fn own_glowing(effects: &horizon_client::effects::PlayerEffects, shared_flag: bool) -> bool {
    shared_flag || effects.get("glowing").is_some()
}
/// `LivingEntityRenderer.isBodyVisible` and `isInvisibleTo` for the player's
/// own body, seen by itself: an invisible player (`own_invisible`) hides it
/// unless its team sees friendly invisibles, where vanilla draws it
/// translucent.
pub fn body_visible(invisible: bool, team: Option<&horizon_client::scoreboard::Team>) -> bool {
    !horizon_client::scoreboard::invisible_to(team, team, false, invisible)
}
/// The player's model type for each resources root it was asked for.
static PLAYER_TYPES: Mutex<Vec<(PathBuf, Option<Arc<MobType>>)>> = Mutex::new(Vec::new());

/// The player's model type (`PlayerModel` with the default skin), read once
/// per resources root: `entity-models.json` doesn't change while the game
/// runs, and parsing it again held every world join for about 100 ms. The
/// world resources read it as the game starts (`load_world_rest`), so a join
/// finds it; a resource pack change's new root is read once.
pub fn player_type(root: &Path) -> Option<Arc<MobType>> {
    let mut cache = PLAYER_TYPES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, kind)) = cache.iter().find(|(cached, _)| cached == root) {
        return kind.clone();
    }
    let models = horizon_client::mobs::EntityModelDocument::load(root).ok();
    let kind = models.as_ref().and_then(load_player_type);
    cache.push((root.to_owned(), kind.clone()));
    kind
}
/// `player_type` from a document the caller already parsed (`load_core`):
/// one parse for the whole startup rather than one more beside it.
pub fn player_type_with_document(
    root: &Path,
    models: &horizon_client::mobs::EntityModelDocument,
) -> Option<Arc<MobType>> {
    let mut cache = PLAYER_TYPES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, kind)) = cache.iter().find(|(cached, _)| cached == root) {
        return kind.clone();
    }
    let kind = load_player_type(models);
    cache.push((root.to_owned(), kind.clone()));
    kind
}
/// `player_type` from the document: the model and its layers from one parse.
fn load_player_type(models: &horizon_client::mobs::EntityModelDocument) -> Option<Arc<MobType>> {
    // The limbs split at the joint, as `MobTypes` loads them, so a mod can bend them.
    let load = |key: &str| {
        let mut part = models.model(key)?;
        if horizon_client::mobs::bends_limbs(key) {
            part.split_limbs();
        }
        Some(part)
    };
    load("minecraft:player#main").map(|model| {
        // PlayerModel's slim arms, for slim skins, and PlayerCapeModel.
        let layers = ["player_slim#main", "player#cape"]
            .into_iter()
            .filter_map(|key| {
                let model = load(&format!("minecraft:{key}"))?;
                Some((key.to_owned(), Arc::new(model)))
            })
            .collect();
        player_mob_type(model, layers)
    })
}
/// The player's type on a dedicated server, which draws nothing: the same
/// facts with an empty model and no layers, as `MobTypes::load_for_server`
/// gives every other mob, so a start parses no `entity-models.json` for it.
pub fn server_player_type() -> Arc<MobType> {
    player_mob_type(
        horizon_client::mobs::Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        },
        Default::default(),
    )
}
fn player_mob_type(
    model: horizon_client::mobs::Part,
    layers: horizon_client::fast_hash::FxHashMap<String, Arc<horizon_client::mobs::Part>>,
) -> Arc<MobType> {
    Arc::new(MobType {
        shadow: None,
        id: "minecraft:player".into(),
        // Players render as a humanoid; the species only drives local AI.
        species: horizon_client::mobs::Species::Zombie,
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
        model: Arc::new(model),
        layers,
        texture: "entity/player/wide/steve".into(),
        brain: Brain::Passive,
        anim: Anim::Humanoid { zombie_arms: false },
        sounds: [
            "entity.player.hurt",
            "entity.player.hurt",
            "entity.player.death",
        ],
        sound_overrides: Default::default(),
        food: Arc::from([]),
        tempt: Arc::from([]),
        passenger_attachments: Vec::new(),
    })
}

/// Whether a shadow pass that draws the player (`shadow_draws_player`: shadowPlayer, or a
/// native pack's shadow) takes the player's own model in first person. A shader pack's shadow
/// pass does, except for a spectator: in our probe packs' readings of Iris 1.11.7's shadow map
/// in spectator mode, the texels at the first-person camera hold the terrain below it, where
/// Horizon drew the spectator's model (vanilla's `PlayerModel` hides a spectator's body:
/// `showBody = !state.isSpectator`). A native pack's shadow keeps it.
pub fn shadow_pass_takes_own_model(
    shadow_draws_player: bool,
    shader_pack: bool,
    spectator: bool,
) -> bool {
    shadow_draws_player && !(shader_pack && spectator)
}

pub fn wrap(d: f32) -> f32 {
    let d = d % 360.0;
    if d >= 180.0 {
        d - 360.0
    } else if d < -180.0 {
        d + 360.0
    } else {
        d
    }
}

pub fn body_visible_in_view(view_detached: bool, sleeping: bool) -> bool {
    view_detached || sleeping
}

/// The species whose renderer extends `HumanoidMobRenderer`, which adds a
/// `WingsLayer`: `AbstractZombieRenderer`'s, `AbstractSkeletonRenderer`'s,
/// `ZombieVillagerRenderer`, `PiglinRenderer` and `ZombifiedPiglinRenderer`.
/// The illagers, villagers and other humanoid shapes draw no wings.
pub fn has_wings_layer(species: horizon_client::mobs::Species) -> bool {
    horizon_client::mobs::renderer_facts::has_wings_layer(species)
}

/// `Entity.turn` adds the turn to `xRotO` as well as to `xRot`, so the local
/// player's `getXRot(partialTick)` follows the mouse every frame instead of
/// easing in over a tick (#3844), while a change the tick made itself (the
/// pitch a sleeper lies at) still eases in. `pitch_o` is the model's old
/// pitch; without a model the old pitch is the pitch.
pub fn turn_rotation(yaw: f32, pitch: f32, pitch_o: Option<f32>, xo: f64, yo: f64) -> Rotation {
    let mut rotation = Rotation {
        x_rot: pitch,
        y_rot: yaw,
        x_rot_o: pitch_o.unwrap_or(pitch),
        y_rot_o: yaw,
    };
    rotation.turn(xo, yo);
    rotation
}

/// `Entity.turn` adds the turn to `yRotO` and `xRotO` as well, so the look the
/// held lead's end eases from (`LocalPlayer.getRopeHoldPosition`'s
/// `Mth.lerp(partialTick * 0.5F, getYRot(), yRotO)`) follows the mouse at once;
/// only what the tick itself turned (a boat's `deltaRotation`) eases in. `old`
/// is `(yRotO, xRotO)`; the result is the pair after the turn (#10276).
pub fn rope_old_after_turn(old: (f32, f32), yaw: f32, pitch: f32, xo: f64, yo: f64) -> (f32, f32) {
    let mut rotation = Rotation {
        x_rot: pitch,
        y_rot: yaw,
        x_rot_o: old.1,
        y_rot_o: old.0,
    };
    rotation.turn(xo, yo);
    (rotation.y_rot_o, rotation.x_rot_o)
}

/// `EntityRenderer.getPackedLightCoords` (`Entity.getLightProbePosition`):
/// the block containing the entity's eye position, undoing
/// `AvatarRenderer.getRenderOffset`'s 0.125 crouch drop on the model position.
pub fn entity_light_block(position: Vec3, crouching: bool, eye_height: f64) -> [i32; 3] {
    let y = position.y + if crouching { 0.125 } else { 0.0 } + eye_height;
    [
        position.x.floor() as i32,
        y.floor() as i32,
        position.z.floor() as i32,
    ]
}

/// The player's model's old and new positions for a tick: the player's old
/// (`Entity.xo`, `yo`, `zo`) and new positions, each 0.125 lower while
/// crouching. The model is the player itself in vanilla, so
/// `EntityRenderer.extractRenderState` lerps it from the same old position
/// `Camera.setup` does, however far it moved: at Levitation 255 (12.75 blocks
/// a tick) the body keeps up with the camera. A teleport or respawn resets
/// the old position, and the model jumps with it.
pub fn player_model_positions(
    previous_position: Vec3,
    position: Vec3,
    was_crouching: bool,
    crouching: bool,
) -> (Vec3, Vec3) {
    let drop =
        |p: Vec3, crouching: bool| Vec3::new(p.x, p.y - if crouching { 0.125 } else { 0.0 }, p.z);
    (
        drop(previous_position, was_crouching),
        drop(position, crouching),
    )
}

/// The distance `LivingEntity.calculateEntityAnimation` walks the player's
/// model for a move from `from` to `to`. `omnidirectionalAirMover()` is false
/// for every player (`Entity`'s, not overridden), so only the horizontal
/// distance counts, flying and gliding included: rising or sinking straight
/// up or down leaves the legs and arms still.
pub fn player_walk_distance(from: Vec3, to: Vec3) -> f32 {
    let (dx, dz) = (to.x - from.x, to.z - from.z);
    (dx * dx + dz * dz).sqrt() as f32
}

#[cfg(test)]
mod tests;
