//! The `ridden_travel` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: append

pub trait Hooks {
    /// A ridden mount is about to travel on its rider's input (`LivingEntity.travelRidden`): `mount` is its id, `kind` its type and `rider` the riding player's entity id. `input` is sideways, up and forward (`getRiddenInput`), with each held key counted in full so both sides read the same, and `rotation` its yaw and pitch this step (`getRiddenRotation`); a mod may change both. `previous_rotation` is the yaw and pitch it had before the step, for a mount that turns slowly. Fires for horses and their kin, camels, pigs, striders, nautiluses and happy ghasts, on both sides, with the loop `context` of the side that ticks the mount: register the mod on both, and keep the listener a pure function of its inputs so the rider's prediction and the server agree. Whether a mount may jump is not asked here. Beyond NeoForge: there is no counterpart. API @API:ridden_travel@.
    #[notes = r#"## Ridden travel

- **`ridden_travel(context, mount, kind, rider, previous_rotation, input, rotation)`**: edit the input a ridden mount travels on and the way it faces, where vanilla reads `getRiddenInput` and `getRiddenRotation`. A horse's or camel's jump then follows the edited input and yaw. Register on both sides and keep the listener a pure function of its inputs. Beyond NeoForge (no counterpart)."#]
    #[hook(
        side = "both",
        contract = "listen",
        context = "loop",
        cancellable = false,
        target = "horizon_client_lib::motion::native_ridden_travel",
        neoforge = "none (vanilla LivingEntity.travelRidden; NeoForge adds no event for it)"
    )]
    fn ridden_travel();
}
