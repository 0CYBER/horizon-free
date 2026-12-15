//! The `living_model_posed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Fired at the end of a living model's posing, once for each model posed for a living entity
    /// draw: the body, and each armour, equipment, or energy-swirl model that runs its own setup.
    /// Runs after base animation, `arm_pose_transform`, attack swing, species animation, and any
    /// resource-pack model animation, so early transformers pose first and listeners here have the
    /// last word before CPU draw, layers, and GPU-posed vertices run.
    ///
    /// `entity` is the draw's `EntityRenderState`. `layer` names the model by its
    /// `ModelLayerLocation` string (`minecraft:player#main`, `minecraft:zombie#chestplate`,
    /// `mymod:golem#main`); models the game names without a namespace are prefixed with
    /// `minecraft:`. `model` is a `FrameModelPoseEdit` exposing each part's current pose and bind
    /// pose: `set_pose` / `set_pose_by_name` writes a finite `PartPose` (position, rotation,
    /// scale) and `reset_pose` / `reset_pose_by_name` restores the bind pose
    /// (`ModelPart.resetPose`). Non-finite poses and unknown part names or out-of-range indices
    /// are refused and leave the part unchanged.
    ///
    /// Takes the client's `LoopContext` and no `Host`. Offered only while at least one mod listens
    /// to this hook; with no listener nothing is built or allocated.
    #[hook(
        side = "client",
        contract = "listen",
        context = "loop",
        neoforge = "none (NeoForge has no event at the end of EntityModel.setupAnim)",
        target = "horizon_client_lib::mobs::render::native_living_model_posed"
    )]
    fn living_model_posed();
}
