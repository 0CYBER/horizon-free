//! The `NativeClientHooks` the library's tests install. The callbacks are process-wide and
//! install once, so every test that needs them calls [`install`]. Each answers only under a
//! setting its own tests write: `rules_mod` for the menu, entity and block hooks, and
//! `item_parts` for the item hooks ([`answering`]), so every other test sees vanilla's answers.
use super::NativeClientHooks;
use crate::items::ItemStack;
use horizon_world::native_load_context::{
    DataLoadOrigin, LoadContext, LoadInputs, LoopContext, LoopSide,
};
use std::sync::atomic::{AtomicUsize, Ordering};

thread_local! {
    /// Cancel just the carried item's override, leaving plain pickup enabled.
    pub(crate) static CANCEL_CARRIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The server-side jumps the installed `living_jump` heard on this thread. Per thread, as the
    /// hooks are process-wide: every other test's mobs jump through them too.
    static JUMPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The asks the installed `menu_still_valid` heard on this thread.
    static STILL_VALID_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The last velocity passed to `living_jump_velocity` on this thread's server side.
    static LAST_JUMP_VELOCITY: std::cell::Cell<Option<[f64; 3]>> = const { std::cell::Cell::new(None) };
    /// The item hooks this thread asked: the hook, the stack's item, and the answer it arrived
    /// with.
    static ITEM_ASKS: std::cell::RefCell<Vec<(&'static str, String, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The last velocity passed to `living_jump_velocity` on this thread's server side.
pub(crate) fn last_jump_velocity() -> Option<[f64; 3]> {
    LAST_JUMP_VELOCITY.get()
}

/// The item hooks this thread asked since the last call, oldest first: the hook, the stack's
/// item, and the answer it arrived with.
pub(crate) fn item_asks() -> Vec<(&'static str, String, bool)> {
    ITEM_ASKS.with_borrow_mut(std::mem::take)
}

/// The server-side jumps the installed `living_jump` heard on this thread.
pub(crate) fn jumps() -> usize {
    JUMPS.get()
}

/// The asks the installed `menu_still_valid` heard on this thread.
pub(crate) fn still_valid_asked() -> usize {
    STILL_VALID_ASKED.get()
}

/// A server loop context whose `item_parts` setting `hook` holds `answers`: comma-separated
/// `item=true` or `item=false` pairs, which the installed item hooks answer for those items.
pub(crate) fn answering(hook: &str, answers: &str) -> LoopContext {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let settings = std::env::temp_dir().join(format!(
        "horizon-item-parts-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let file = settings.join("item_parts").join(hook);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, answers).unwrap();
    let inputs = std::sync::Arc::new(LoadInputs::new(Default::default(), settings));
    LoadContext::new(DataLoadOrigin::ServerDataLoad, inputs, [])
        .loop_context(LoopSide::Server, ["item_parts"])
}

/// Record the ask, then answer what the `item_parts` setting `hook` gives `stack`'s item, if
/// anything.
fn item_part(context: &LoopContext, hook: &'static str, stack: &ItemStack, answer: &mut bool) {
    ITEM_ASKS.with_borrow_mut(|asks| asks.push((hook, stack.item.to_string(), *answer)));
    let Some(answers) = context.setting("item_parts", hook) else {
        return;
    };
    let given = answers.split(',').find_map(|pair| {
        let (item, given) = pair.split_once('=')?;
        (item == &*stack.item).then_some(given == "true")
    });
    if let Some(given) = given {
        *answer = given;
    }
}

/// Install the test callbacks, once for the process.
pub(crate) fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let installed = super::install(NativeClientHooks {
            menu_still_valid: |context, player, menu, _, eye, valid| {
                STILL_VALID_ASKED.set(STILL_VALID_ASKED.get() + 1);
                if menu == "test:rules" && player == 2 && eye[2] == 0.0 {
                    *valid = context.setting("rules_mod", "stack").is_some();
                }
            },
            // A part answers on the vanilla chest menu too: the game must
            // still never ask it, because it is not a mod menu type.
            menu_still_valid_listens: |menu| matches!(menu, "test:rules" | "minecraft:generic_9x3"),
            blockless_menu_still_valid: |_, _, _, _, _, _| {},
            blockless_menu_still_valid_listens: |_| false,
            block_interaction_range: |context, _, pos, _, within| {
                if context.setting("rules_mod", "reach").is_some() {
                    if pos == horizon_core::position::BlockPos::new(10, 64, 0) {
                        *within = true;
                    } else if pos == horizon_core::position::BlockPos::new(2, 64, 0) {
                        *within = false;
                    }
                }
            },
            item_stacked_on_other: |context, event, canceled| {
                *canceled = context.setting("rules_mod", "stack").is_some()
                    || (CANCEL_CARRIED.get()
                        && event.direction == mod_api::StackedOnOtherDirection::CarriedOnOther);
            },
            living_heal: |context, _, _, amount, cancel| {
                if context.setting("rules_mod", "stack").is_some() {
                    *cancel = true;
                    *amount += 1.0;
                }
            },
            living_heal_cause: |_, _, _, _| {},
            player_login_profile: |player, name, properties| {
                if mod_api::__private::listened(mod_api::HookId::PlayerLoginProfile) {
                    mod_api::dispatch_player_login_profile(player, name, properties);
                }
            },
            connection_accepted: |address, cancel| {
                if mod_api::__private::listened(mod_api::HookId::ConnectionAccepted) {
                    mod_api::dispatch_connection_accepted(address, cancel);
                }
            },
            player_login_start: |address, name, protocol, host, cancel, reason| {
                if !mod_api::__private::listened(mod_api::HookId::PlayerLoginStart) {
                    return;
                }
                let mut api = None;
                mod_api::dispatch_player_login_start(
                    address, name, protocol, host, &mut api, cancel,
                );
                *reason = api.and_then(|text| crate::api_text::to_engine(&text).ok());
            },
            farmland_trample: |context, _, _, _, _, cancel| {
                *cancel = context.setting("rules_mod", "stack").is_some();
            },
            has_mods: || CANCEL_CARRIED.get(),
            player_name_format: |context, _, displayname| {
                if let Some(value) = context.setting("rules_mod", "stack") {
                    *displayname = crate::text::Text::literal(&value);
                }
            },
            player_tab_list_name_format: |context, _, _, display_name| {
                // Without the setting the name is left as the game made it.
                if let Some(value) = context.setting("rules_mod", "stack") {
                    *display_name = Some(crate::text::Text::literal(&value));
                }
            },
            living_drown: |context, _, _, drowning, damage, bubbles, _| {
                if context.setting("rules_mod", "stack").is_some() {
                    *drowning = true;
                    *damage += 1.0;
                    *bubbles = 0;
                }
            },
            living_fall: |context, _, _, distance, multiplier, _| {
                if context.setting("rules_mod", "stack").is_some() {
                    *distance += 1.0;
                    *multiplier *= 2.0;
                }
            },
            living_jump: |context, _, _| {
                JUMPS.set(JUMPS.get() + usize::from(context.side() == LoopSide::Server));
            },
            living_jump_velocity: |context, _, _, velocity| {
                if context.side() == LoopSide::Server {
                    LAST_JUMP_VELOCITY.set(Some(velocity));
                }
            },
            living_jump_power: |context, _, _, _, power| {
                *power += context.setting("rules_mod", "stack").map_or(0.0, |_| 1.0);
            },
            ridden_travel: |context, _, _, rider, _, input, rotation| {
                if context.setting("rules_mod", "ridden").is_some() {
                    input[0] = rider as f32;
                    input[2] = -input[2];
                    rotation[0] = 90.0;
                }
            },
            living_speed: |context, _, _, _, speed| {
                *speed += context.setting("rules_mod", "stack").map_or(0.0, |_| 2.0);
            },
            living_flying_speed: |context, _, _, _, speed| {
                *speed += context.setting("rules_mod", "stack").map_or(0.0, |_| 3.0);
            },
            can_swim_in_fluid_listened: || false,
            can_swim_in_fluid: |_, _, _, _, _, _| {},
            living_fluid_travel_listened: || false,
            living_fluid_travel: |_| {},
            block_jump_factor: |context, _, factor| {
                *factor += context.setting("rules_mod", "stack").map_or(0.0, |_| 4.0);
            },
            block_speed_factor: |context, _, factor| {
                *factor += context.setting("rules_mod", "stack").map_or(0.0, |_| 5.0);
            },
            is_ladder: |context, _, _, _, ladder| {
                *ladder |= context.setting("rules_mod", "stack").is_some();
            },
            makes_open_trapdoor_above_climbable: |context, _, _, _, climbable| {
                *climbable |= context.setting("rules_mod", "stack").is_some();
            },
            friction: |context, _, kind, _, _, friction| {
                if context.setting("rules_mod", "stack").is_some() {
                    *friction = match kind {
                        "minecraft:player" => 0.98,
                        "minecraft:cow" => f32::NAN,
                        _ => 3.0,
                    };
                }
            },
            player_stays_on_ground_surface: |context, _, staying| {
                *staying |= context.setting("rules_mod", "stack").is_some();
            },
            powder_snow_walkable: |context, entity, pos, can_walk| match context
                .setting("rules_mod", "snow")
                .as_deref()
            {
                Some("walk") => *can_walk = true,
                Some("sink") => *can_walk = false,
                Some("edge") => *can_walk = entity.id() == u32::MAX && pos.x == 20,
                _ => {}
            },
            ender_entity_teleport: |context, _, _, _, target, cancel| {
                if context.setting("rules_mod", "stack").is_some() {
                    target[1] += 1.0;
                    *cancel = true;
                }
            },
            fluid_flow: |context, _, _, flow| {
                flow[0] += context.setting("rules_mod", "stack").map_or(0.0, |_| 1.0);
            },
            sound_type: |context, _, _, entity, cause, sound| {
                if context.setting("rules_mod", "stack").is_some()
                    && entity.is_some_and(|(_, kind)| kind == "minecraft:player")
                    && cause == mod_api::BlockSoundCause::Step
                {
                    sound.step = "rules_mod:block.rules.step".into();
                }
            },
            sound_type_v2: |level, pos, state, entity, cause, sound| {
                crate::block_sounds::native_sound_type(
                    level.loop_context,
                    pos,
                    state,
                    entity,
                    cause,
                    sound,
                );
                if sound.step.as_ref() == "rules_mod:block.rules.step" {
                    sound.volume *= 2.0;
                }
            },
            can_grindstone_repair: |context, stack, can_repair| {
                item_part(context, "can_grindstone_repair", stack, can_repair);
            },
            is_combine_repairable: |context, stack, repairable| {
                item_part(context, "is_combine_repairable", stack, repairable);
            },
            can_fit_inside_container_items: |context, stack, fits| {
                item_part(context, "can_fit_inside_container_items", stack, fits);
            },
            max_stack_size: |context, _, max| {
                if let Some(value) = context.setting("item_parts", "max_stack_size") {
                    *max = value.parse().unwrap();
                }
            },
            // Every match is listed, so the matcher's choosing path runs in every test (unless
            // a test turns `NOT_LISTENING` on); the choice stays the first unless a test's
            // `recipe_choice` setting names a recipe.
            crafting_recipe_choice_listens: || !NOT_LISTENING.with(std::cell::Cell::get),
            crafting_recipe_choice: |context, crafter, _, _, recipes, _, choice| {
                TOLD_CRAFTER.with(|told| told.set(Some(crafter)));
                let wanted = context.setting("recipe_choice", "pick");
                if let Some(i) = wanted.and_then(|w| recipes.iter().position(|r| *r == w.trim())) {
                    *choice = i as u32;
                }
            },
        });
        assert!(
            installed,
            "the library's callbacks are installed only here in its tests"
        );
    });
}

thread_local! {
    /// Who the last `crafting_recipe_choice` on this thread was told crafts.
    pub(crate) static TOLD_CRAFTER: std::cell::Cell<Option<crate::crafting::Crafter>> =
        const { std::cell::Cell::new(None) };
    /// On this thread no mod listens to `crafting_recipe_choice`, as for a player without one.
    pub(crate) static NOT_LISTENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
