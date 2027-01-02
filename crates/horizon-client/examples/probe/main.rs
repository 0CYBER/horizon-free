//! Every horizon-client parity probe in one binary: `probe <name> [arguments]` runs `<name>.rs` as its own
//! example did (tools/test_*_parity.py, tools/oracle_harness.py, tools/audio_harness.py). Linking ~80 examples,
//! each with the whole client in it, was most of the parity job's probe build; one binary builds it once.
//!
//! This file only lists the probes, so that adding one reruns no harness: tools/parity.py leaves it out of
//! their dependencies. How a probe runs is in dispatch.rs.
extern crate horizon_client_lib as horizon_client;
#[path = "../../src/test_resources.rs"]
mod test_resources;
#[macro_use]
mod dispatch;

use dispatch::{args, args_os};

mod advancement_predicate_probe;
mod allay_interaction_fixture;
mod ambient_fixture;
mod arrow_probe;
mod audio_attributes_fixture;
/// Sound-engine fakes the audio probes share.
mod audio_common;
mod auto_jump_probe;
mod bitmap_advance_fixture;
mod block_entity_anim_fixture;
mod block_entity_render_fixture;
mod block_entity_tickers_fixture;
mod block_particles_fixture;
mod block_tint_probe;
mod block_transform_fixture;
mod boat_click_fixture;
mod breaking_fixture;
mod brewing_fixture;
mod camera_probe;
mod cauldron_fixture;
mod chat_screen_fixture;
mod chest_load_fixture;
mod chest_pair_fixture;
mod cloud_fixture;
mod command_parse_fixture;
mod container_screen_probe;
mod container_title_fixture;
mod conversion_tags_fixture;
mod creative_mining_probe;
mod creative_search_fixture;
mod cushion_placement_probe;
mod dialog_text_hover_probe;
mod emitter_particles_probe;
mod enchant_durability_fixture;
mod enchanting_fixture;
mod entity_anim_fixture;
mod entity_components_probe;
mod entity_death_loot_fixture;
mod entity_nbt_order_probe;
mod entity_particles_probe;
mod entity_sound_packet_fixture;
mod entity_type_facts_fixture;
mod environment_attribute_modifier_fixture;
mod environment_fixture;
mod environment_system_fixture;
mod environment_timeline_fixture;
mod falling_block_fixture;
mod finalize_spawn_fixture;
mod fire_starter_sound_probe;
mod firework_tooltip_fixture;
mod first_person_probe;
mod frame_limiter_probe;
mod furnace_fixture;
mod game_loop_probe;
mod ghost_recipe_fixture;
mod gui_atlas_probe;
mod held_drop_fixture;
mod held_item_stack_probe;
mod hotbar_fixture;
mod hud_fixture;
mod inline_object_fixture;
mod input_probe;
mod interaction_input_fixture;
mod lan_probe;
mod late_entity_pair_fixture;
mod lava_cauldron_item_fixture;
mod legacy_owner_cache_fixture;
mod level_raining_fixture;
mod light_parity;
mod lore_tooltip_fixture;
mod marker_particles_probe;
mod menu_fixture;
mod mipmap_probe;
mod mob_ai_probe;
mod mob_attribute_nbt_fixture;
mod mob_attributes_fixture;
mod music_fixture;
mod natural_spawn_fixture;
mod nautilus_feed_fixture;
mod old_chunk_probe;
mod options_probe;
mod pack_resources_fixture;
mod pack_screen_fixture;
mod pack_selection_fixture;
mod particle_providers_probe;
mod pick_block_data_fixture;
mod place_recipe_fixture;
mod plain_tooltip_fixture;
mod player_sync_fixture;
mod portal_tickets_fixture;
mod profiler_chart_probe;
mod raid_fixture;
mod random_tick_sections_probe;
mod recipe_book_fixture;
mod recipe_book_render_fixture;
mod recipe_book_view_fixture;
mod recipe_fixture;
mod remote_attack_probe;
mod renderer_facts_fixture;
mod scene_collision_probe;
mod scene_motion_probe;
mod scoreboard_fixture;
mod screen_layout_fixture;
mod search_tooltip_fixture;
mod section_mesh_fixture;
mod server_files_probe;
mod sheep_dye_fixture;
mod shulker_bullet_probe;
mod situational_music_fixture;
mod skin_debug_override_fixture;
mod skin_image_fixture;
mod sound_engine_fixture;
mod sound_event_fixture;
mod spawn_chunk_order_fixture;
mod spawn_rules_fixture;
mod sprint_probe;
mod squid_client_probe;
mod stack_foil_fixture;
mod stack_mining_probe;
mod stand_effects_fixture;
mod storage_menu_fixture;
mod subtitle_fixture;
mod tab_list_fixture;
mod team_rules_fixture;
mod text_display_fixture;
mod text_display_render_fixture;
mod ticket_map_growth_probe;
mod toggle_keys_probe;
mod tooltip_display_fixture;
mod trade_components_probe;
mod trading_fixture;
mod translucency_fixture;
mod trident_probe;
mod vehicle_container_fixture;
mod weather_fixture;
mod world_border_render_fixture;
mod world_creation_lifecycle_fixture;
mod world_options_fixture;
mod zombie_cure_sound_probe;

probes! {
    advancement_predicate_probe,
    ambient_fixture,
    arrow_probe,
    audio_attributes_fixture,
    auto_jump_probe,
    bitmap_advance_fixture,
    block_entity_anim_fixture,
    block_entity_render_fixture,
    block_entity_tickers_fixture,
    block_particles_fixture,
    block_transform_fixture,
    boat_click_fixture,
    furnace_fixture,
    brewing_fixture,
    breaking_fixture,
    block_tint_probe,
    camera_probe,
    squid_client_probe,
    creative_mining_probe,
    stack_mining_probe,
    stand_effects_fixture,
    cushion_placement_probe,
    cauldron_fixture,
    lava_cauldron_item_fixture,
    chat_screen_fixture,
    chest_pair_fixture,
    chest_load_fixture,
    cloud_fixture,
    command_parse_fixture,
    container_screen_probe,
    container_title_fixture,
    conversion_tags_fixture,
    creative_search_fixture,
    emitter_particles_probe,
    enchant_durability_fixture,
    enchanting_fixture,
    falling_block_fixture,
    entity_anim_fixture,
    entity_components_probe,
    entity_death_loot_fixture,
    entity_nbt_order_probe,
    entity_particles_probe,
    environment_attribute_modifier_fixture,
    environment_fixture,
    environment_system_fixture,
    environment_timeline_fixture,
    finalize_spawn_fixture,
    fire_starter_sound_probe,
    zombie_cure_sound_probe,
    firework_tooltip_fixture,
    first_person_probe,
    frame_limiter_probe,
    game_loop_probe,
    ghost_recipe_fixture,
    gui_atlas_probe,
    held_drop_fixture,
    held_item_stack_probe,
    hotbar_fixture,
    hud_fixture,
    input_probe,
    inline_object_fixture,
    interaction_input_fixture,
    lan_probe,
    light_parity,
    lore_tooltip_fixture,
    marker_particles_probe,
    menu_fixture,
    mipmap_probe,
    mob_ai_probe,
    mob_attribute_nbt_fixture,
    mob_attributes_fixture,
    music_fixture,
    natural_spawn_fixture,
    old_chunk_probe,
    options_probe,
    pack_resources_fixture,
    pack_screen_fixture,
    pack_selection_fixture,
    particle_providers_probe,
    pick_block_data_fixture,
    place_recipe_fixture,
    plain_tooltip_fixture,
    player_sync_fixture,
    portal_tickets_fixture,
    profiler_chart_probe,
    raid_fixture,
    random_tick_sections_probe,
    recipe_book_fixture,
    recipe_book_render_fixture,
    recipe_book_view_fixture,
    recipe_fixture,
    remote_attack_probe,
    renderer_facts_fixture,
    scene_collision_probe,
    scene_motion_probe,
    scoreboard_fixture,
    search_tooltip_fixture,
    screen_layout_fixture,
    section_mesh_fixture,
    server_files_probe,
    situational_music_fixture,
    skin_debug_override_fixture,
    skin_image_fixture,
    late_entity_pair_fixture,
    legacy_owner_cache_fixture,
    nautilus_feed_fixture,
    sheep_dye_fixture,
    shulker_bullet_probe,
    allay_interaction_fixture,
    entity_sound_packet_fixture,
    entity_type_facts_fixture,
    sound_engine_fixture,
    sound_event_fixture,
    spawn_chunk_order_fixture,
    spawn_rules_fixture,
    sprint_probe,
    storage_menu_fixture,
    subtitle_fixture,
    tab_list_fixture,
    team_rules_fixture,
    ticket_map_growth_probe,
    toggle_keys_probe,
    tooltip_display_fixture,
    text_display_fixture,
    text_display_render_fixture,
    dialog_text_hover_probe,
    trading_fixture,
    trade_components_probe,
    trident_probe,
    translucency_fixture,
    stack_foil_fixture,
    vehicle_container_fixture,
    weather_fixture,
    level_raining_fixture,
    world_border_render_fixture,
    world_creation_lifecycle_fixture,
    world_options_fixture,
}
