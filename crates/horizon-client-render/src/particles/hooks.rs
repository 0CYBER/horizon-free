//! The particle engine's hook point for native mods. It fires from the engine
//! itself, where vanilla's `ParticleEngine.createParticle` runs, with the
//! client's [`LoopContext`](mod_api::LoopContext): no game is at hand there,
//! and particles are created from inside the engine's own ticks.
use super::{ParticleEngine, ParticleOptions};

/// Hook point for native mods (declared in `hooks/` with the game's): a
/// particle is about to be created on this client
/// (`ClientParticleAddedEvent`, vanilla's `ParticleEngine.createParticle`).
/// `options` is the particle and its parameters, `position` where it starts
/// and `velocity` its starting velocity; set `cancel` to keep it from being
/// created. It is asked for every particle the game creates, after the
/// distance and Particles-setting thinning, so answer fast.
#[inline(never)]
pub fn native_client_particle_added(
    context: &horizon_world::native_load_context::LoopContext,
    options: &mod_api::ParticleOptions,
    position: [f64; 3],
    velocity: [f64; 3],
    cancel: &mut bool,
) {
    if !mod_api::__private::listened(mod_api::HookId::ClientParticleAdded) {
        return;
    }
    mod_api::dispatch_client_particle_added(
        &crate::api_context::LoopReader(context).context(),
        options,
        position,
        velocity,
        cancel,
    );
}

/// Hook point for native mods (declared in `hooks/` with the game's): a
/// particle `client_particle_added` let through is about to be created on
/// this client (`ClientParticleOptionsEvent`, vanilla's
/// `ParticleEngine.createParticle`). `options` is the particle and its
/// parameters, `position` where it starts and `velocity` its starting
/// velocity. Writing `options.color`, `options.to_color` or
/// `options.scale` recolours or resizes the particle where its provider
/// reads them (dust, dust transitions, spells and the like); other writes
/// are not taken, and a non-finite write keeps the game's value. It is
/// asked for every particle the game creates, after the distance and
/// Particles-setting thinning, so answer fast.
#[inline(never)]
pub fn native_client_particle_options(
    context: &horizon_world::native_load_context::LoopContext,
    options: &mut mod_api::ParticleOptions,
    position: [f64; 3],
    velocity: [f64; 3],
) {
    if !mod_api::__private::listened(mod_api::HookId::ClientParticleOptions) {
        return;
    }
    mod_api::dispatch_client_particle_options(
        &crate::api_context::LoopReader(context).context(),
        options,
        position,
        velocity,
    );
}

/// The API view of an engine particle's options, for `client_particle_added`.
/// None when the particle registry has not resolved this provider (before the
/// client's load publishes it, or a provider it does not know): the hook is
/// not asked then, and the particle is created as vanilla does. The engine
/// never reads `item_stack` when creating, so the view leaves it out; the
/// item sprites it does read are in `item`.
fn api_options(options: &ParticleOptions) -> Option<mod_api::ParticleOptions> {
    let ty = match options.mod_particle.as_deref() {
        Some(name) => mod_api::__private::particle_named_key(name),
        None => mod_api::__private::particle_vanilla_key(options.ty as u32),
    }?;
    Some(mod_api::ParticleOptions {
        ty,
        block: options.block.clone(),
        color: options.color,
        scale: options.scale,
        to_color: options.to_color,
        trail: options.trail,
        item: options.item.clone(),
        item_stack: None,
        geyser: options.geyser,
        vibration: options.vibration.clone(),
        legacy_entity_effect: options.legacy_entity_effect,
        legacy_trail_lifetime: options.legacy_trail_lifetime,
    })
}

impl ParticleEngine {
    /// The loop context of this client's current resource generation.
    pub fn loop_context(&self) -> Option<&horizon_world::native_load_context::LoopContext> {
        self.loop_context.as_ref()
    }

    /// Replace the loop context when a resource generation starts or reloads.
    pub fn set_loop_context(&mut self, context: horizon_world::native_load_context::LoopContext) {
        self.loop_context = Some(context);
    }

    /// `client_particle_added` then `client_particle_options`: the options
    /// to create with, or None when a mod cancelled the particle. The first
    /// hook may cancel; the second's writes to `color`, `to_color` and
    /// `scale` are taken (a non-finite write keeps the game's value), and
    /// every other field is the game's, whatever a mod writes there. With
    /// no listener on either, or on a side with no context (a server, a
    /// screen scene), it costs this one check and borrows the game's
    /// options unchanged.
    pub(super) fn particle_added<'a>(
        &self,
        options: &'a ParticleOptions,
        position: [f64; 3],
        velocity: [f64; 3],
    ) -> Option<std::borrow::Cow<'a, ParticleOptions>> {
        let Some(context) = &self.loop_context else {
            return Some(std::borrow::Cow::Borrowed(options));
        };
        let added_listened = mod_api::__private::listened(mod_api::HookId::ClientParticleAdded);
        let options_listened = mod_api::__private::listened(mod_api::HookId::ClientParticleOptions);
        if !added_listened && !options_listened {
            return Some(std::borrow::Cow::Borrowed(options));
        }
        let Some(mut view) = api_options(options) else {
            return Some(std::borrow::Cow::Borrowed(options));
        };
        if added_listened {
            let mut cancel = false;
            native_client_particle_added(context, &view, position, velocity, &mut cancel);
            if cancel {
                return None;
            }
        }
        if !options_listened {
            return Some(std::borrow::Cow::Borrowed(options));
        }
        native_client_particle_options(context, &mut view, position, velocity);
        let finite = |values: &[f32]| values.iter().all(|value| value.is_finite());
        let color = if finite(&view.color) {
            view.color
        } else {
            options.color
        };
        let to_color = if finite(&view.to_color) {
            view.to_color
        } else {
            options.to_color
        };
        let scale = if view.scale.is_finite() {
            view.scale
        } else {
            options.scale
        };
        if color == options.color && to_color == options.to_color && scale == options.scale {
            return Some(std::borrow::Cow::Borrowed(options));
        }
        let mut changed = options.clone();
        changed.color = color;
        changed.to_color = to_color;
        changed.scale = scale;
        Some(std::borrow::Cow::Owned(changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::particles::ParticleType;
    use horizon_assets::resource_source::ResourceSource;
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::sync::{Arc, Mutex};

    /// What the mod heard: (is smoke, position, velocity) per particle.
    type Log = Arc<Mutex<Vec<(bool, [f64; 3], [f64; 3])>>>;

    /// Records every particle and cancels the smoke.
    struct NoSmoke(Log);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for NoSmoke {
        fn client_particle_added(
            &self,
            _context: &dyn mod_api::LoopContext,
            event: &mut mod_api::ClientParticleAddedEvent<'_>,
        ) -> mod_api::Flow {
            let smoke = mod_api::__private::particle_named_key("minecraft:smoke")
                .is_some_and(|key| event.options.ty == key);
            self.0
                .lock()
                .unwrap()
                .push((smoke, event.position, event.velocity));
            event.cancelled = smoke;
            mod_api::Flow::Continue
        }
    }

    fn engine() -> ParticleEngine {
        // The registry table is process-global and resolved once; a second
        // resolve is refused and leaves the first in place.
        let _ = mod_api::__private::resolve_particles(
            ["minecraft:smoke", "minecraft:flame", "minecraft:dust"],
            |id| {
                Some(horizon_mod_runtime::registry_keys::ParticleKind::Vanilla(
                    match id {
                        "minecraft:smoke" => ParticleType::Smoke as u32,
                        "minecraft:dust" => ParticleType::Dust as u32,
                        _ => ParticleType::Flame as u32,
                    },
                ))
            },
        );
        let mut engine = ParticleEngine::new(
            &ResourceSource::indexed(Default::default()),
            &HashMap::new(),
            &HashSet::new(),
        );
        let inputs = Arc::new(LoadInputs::new(BTreeMap::new(), std::env::temp_dir()));
        let context = LoadContext::new(DataLoadOrigin::ClientPreload, inputs, []);
        engine.set_loop_context(context.loop_context(LoopSide::Client, []));
        engine
    }

    #[test]
    fn a_mod_cancels_a_particle_by_kind_and_hears_the_rest() {
        let log: Log = Log::default();
        let mods: Vec<mod_api::ModEntry> = vec![mod_api::ModEntry::new(
            "no-smoke",
            Box::new(NoSmoke(log.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            let mut engine = engine();
            // Through `add`, as the game and a mod's `add_particle` both do:
            // the hook is asked either way.
            engine.add(
                &ParticleOptions::simple(ParticleType::Smoke),
                [1.0, 2.0, 3.0],
                [0.1, 0.2, 0.3],
            );
            engine.add(
                &ParticleOptions::simple(ParticleType::Flame),
                [4.0, 5.0, 6.0],
                [0.0, 0.05, 0.0],
            );
            assert_eq!(engine.pending.len(), 1, "only the flame was made");
            assert_eq!(engine.made().get("smoke"), None);
            assert_eq!(engine.made().get("flame"), Some(&1));
        });
        assert_eq!(
            *log.lock().unwrap(),
            [
                (true, [1.0, 2.0, 3.0], [0.1, 0.2, 0.3]),
                (false, [4.0, 5.0, 6.0], [0.0, 0.05, 0.0]),
            ]
        );
    }

    /// Recolours every particle green and doubles its scale, and tries to
    /// change its kind, which the engine does not take.
    struct GreenDouble;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for GreenDouble {
        fn client_particle_options(
            &self,
            _context: &dyn mod_api::LoopContext,
            event: &mut mod_api::ClientParticleOptionsEvent<'_>,
        ) {
            event.options.color = [0.0, 1.0, 0.0, 1.0];
            event.options.scale *= 2.0;
            if let Some(flame) = mod_api::__private::particle_named_key("minecraft:flame") {
                event.options.ty = flame;
            }
        }
    }

    /// Writes non-finite colour and scale, which keep the game's values.
    struct NonFinite;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for NonFinite {
        fn client_particle_options(
            &self,
            _context: &dyn mod_api::LoopContext,
            event: &mut mod_api::ClientParticleOptionsEvent<'_>,
        ) {
            event.options.color = [f32::NAN, 0.0, 0.0, 1.0];
            event.options.scale = f32::INFINITY;
        }
    }

    fn only_particle(engine: &ParticleEngine) -> &crate::particles::Particle {
        assert_eq!(engine.pending.len(), 1);
        engine.pending[0].ordinary().expect("an ordinary particle")
    }

    #[test]
    fn a_mod_recolours_and_resizes_a_particle_but_not_its_kind() {
        let dust = ParticleOptions::dust([1.0, 0.0, 0.0], 1.0);
        let mut control = engine();
        control.add(&dust, [0.0; 3], [0.0; 3]);
        let control = only_particle(&control).clone();

        let mods: Vec<mod_api::ModEntry> = vec![mod_api::ModEntry::new(
            "green-double",
            Box::new(GreenDouble),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            let mut engine = engine();
            engine.add(&dust, [0.0; 3], [0.0; 3]);
            let particle = only_particle(&engine);
            assert_eq!(particle.ty, ParticleType::Dust, "the kind is the game's");
            assert_eq!(engine.made().get("dust"), Some(&1));
            assert_eq!(particle.rgba[0], 0.0, "red was written away");
            assert!(particle.rgba[1] > 0.0, "green reached creation");
            assert!(
                (particle.size - control.size * 2.0).abs() < 1e-6,
                "size {} is double the control {}",
                particle.size,
                control.size
            );
        });
    }

    #[test]
    fn non_finite_writes_keep_the_games_values() {
        let dust = ParticleOptions::dust([1.0, 0.0, 0.0], 1.0);
        let mods: Vec<mod_api::ModEntry> =
            vec![mod_api::ModEntry::new("non-finite", Box::new(NonFinite))];
        mod_platform::testing::with_mods(mods.into(), || {
            let engine = engine();
            let taken = engine
                .particle_added(&dust, [0.0; 3], [0.0; 3])
                .expect("not cancelled");
            assert_eq!(taken.color, dust.color);
            assert_eq!(taken.scale, dust.scale);
            assert!(
                matches!(taken, std::borrow::Cow::Borrowed(_)),
                "nothing taken, so the game's options pass through unchanged"
            );
        });
    }

    /// Doubles the scale it finds, so two of them quadruple it if the
    /// second listener sees the first's write.
    struct DoubleScale;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DoubleScale {
        fn client_particle_options(
            &self,
            _context: &dyn mod_api::LoopContext,
            event: &mut mod_api::ClientParticleOptionsEvent<'_>,
        ) {
            event.options.scale *= 2.0;
        }
    }

    #[test]
    fn later_options_listeners_see_earlier_writes() {
        let dust = ParticleOptions::dust([1.0, 0.0, 0.0], 1.0);
        let mods: Vec<mod_api::ModEntry> = vec![
            mod_api::ModEntry::new("double-one", Box::new(DoubleScale)),
            mod_api::ModEntry::new("double-two", Box::new(DoubleScale)),
        ];
        mod_platform::testing::with_mods(mods.into(), || {
            let engine = engine();
            let taken = engine
                .particle_added(&dust, [0.0; 3], [0.0; 3])
                .expect("not cancelled");
            assert_eq!(taken.scale, dust.scale * 4.0);
        });
    }

    #[test]
    fn a_cancelled_particle_is_not_asked_for_options() {
        let log: Log = Log::default();
        let mods: Vec<mod_api::ModEntry> = vec![
            mod_api::ModEntry::new("no-smoke", Box::new(NoSmoke(log.clone()))),
            mod_api::ModEntry::new("green-double", Box::new(GreenDouble)),
        ];
        mod_platform::testing::with_mods(mods.into(), || {
            let mut engine = engine();
            engine.add(
                &ParticleOptions::simple(ParticleType::Smoke),
                [0.0; 3],
                [0.0; 3],
            );
            assert_eq!(engine.pending.len(), 0, "the smoke was cancelled");
            assert_eq!(engine.made().get("smoke"), None);
        });
    }

    #[test]
    fn with_no_listener_a_particle_is_created_as_asked() {
        let mut engine = engine();
        engine.add(
            &ParticleOptions::simple(ParticleType::Smoke),
            [1.0, 2.0, 3.0],
            [0.0; 3],
        );
        assert_eq!(engine.pending.len(), 1);
        assert_eq!(engine.made().get("smoke"), Some(&1));
    }
}
