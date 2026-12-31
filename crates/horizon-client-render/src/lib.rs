//! The client's world data, rendering and screens: chunks, meshing, light, streaming, the renderer,
//! the HUD, menus and settings. Gameplay (horizon-client) builds on it; nothing here reaches gameplay.
#![forbid(unsafe_code)]
pub mod android_gamepad;
pub mod android_runtime;
pub mod assets;
pub mod atlas_sources;
pub mod audio;
pub mod auth;
pub mod autotune;
pub(crate) mod background_free;
pub mod ban_notice;
mod better_grass;
pub mod bidi;
pub mod biome;
pub mod block_edit;
pub mod block_entities;
pub mod block_entity_anim;
pub mod block_entity_cem;
pub mod block_entity_render;
pub mod block_sprites;
pub mod block_states;
pub mod border_render;
pub mod breaking;
pub mod brewing;
pub mod camera;
pub mod carrier_fences;
pub mod chat;
pub mod chunk;
pub mod chunk_map;
pub mod cit;
pub mod cit_armor;
pub mod cit_assets;
pub mod cit_glint;
pub mod client_resources;
pub mod clouds;
pub mod collisions;
pub mod command_block;
pub mod connected;
pub mod containers;
pub mod core_shader;
pub mod crash;
pub mod custom_sky;
pub mod datapack;
pub mod distant_decorations;
pub mod dynamic_light;
pub mod dynamic_resolution;
pub mod effects;
pub mod environment;
pub mod extras;
pub mod fast_hash;
pub(crate) mod fast_math;
pub(crate) mod fast_round;
pub mod fluid_render;
pub mod fog;
pub mod font;
pub mod fusion;
pub mod gfx;
pub mod ghost_blocks;
pub mod graphics;
pub mod graphics_style;
pub mod hdr_calibration;
pub mod hud;
pub mod hud_kit;
pub mod hud_layout;
pub mod hud_overlays;
pub mod inventory_effects;
pub mod java_text;
mod jei_sprites;
pub mod jigsaw_block;
pub mod keypad;
pub mod terrain_model;
pub mod terrain_tiers;
pub use horizon_world::json_folder;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod bundled_text;
pub mod dimension_transition;
pub mod fluid_models;
#[cfg(test)]
mod lang_key_tests;
pub mod level_loading;
pub mod light;
pub mod lod;
pub mod logging;
pub mod low_latency;
pub mod mark_sprite;
pub mod menu_blur;
pub mod menu_style;
pub mod mesher;
pub mod minimap;
pub mod mipmap;
pub mod mod_animations;
pub mod mod_block_state_models;
pub mod mod_browser;
pub mod mod_chunk_tickets;
pub mod mod_list;
pub mod mod_model_loaders;
pub mod mod_pipelines;
pub mod mod_sprite_sources;
pub mod model_library;
pub mod models;
pub mod monitor;
pub mod native_emissive;
pub mod options_file;
pub mod options_fixes;
pub mod overlay;
pub mod pack_browser;
pub mod pack_hooks;
pub mod pack_palette;
pub mod pack_screen;
pub mod pack_tags;
pub mod packs;
pub mod pad_glyph;
pub mod paged_maps;
pub mod par;
pub mod particles;
#[cfg(target_os = "linux")]
pub mod perf_capture;
pub mod perf_gpu;
pub mod poi_sections;
pub mod polytone_post;
pub mod post_chain;
pub mod post_glsl;
pub mod potent_sulfur;
pub mod preedit;
pub mod providers;
pub mod pvp;
pub use horizon_pvp_hud::pvp_hud;
pub mod spectator_shaders;
pub use horizon_assets::resource_source;
pub mod api_context;
pub mod random_source;
pub mod report;
pub mod screen_draw;
pub mod screen_effects;
pub mod sculk;
pub mod section_map;
pub mod section_mask;
pub mod server_terrain;
pub mod settings;
pub mod shader_options;
pub mod shader_pack_list;
pub mod signs;
pub mod skins;
pub mod social;
pub mod sound_engine;
pub mod sound_events;
pub mod sound_preview;
pub mod spans;
// Splitscreen's layout and map moved to horizon-splitscreen; kept at their old paths.
pub use horizon_splitscreen::{split_layout, split_map};
mod sprite_cache;
pub mod sprites;
pub mod spyglass_polar_look;
pub mod streaming;
pub mod structure_block;
pub mod tab_list;
pub mod test_block;
pub mod test_instance_block;
pub mod testgen;
pub mod tfr;
pub mod title_edition;
pub mod trims;
pub mod ui;
pub mod vault;
pub mod weather;
pub mod widgets;
pub mod world;
#[cfg(test)]
mod world_cardinal_tests;
pub mod worldborder;
pub use horizon_assets::zip;
pub use horizon_client_core::Result;
pub use horizon_client_core::block_entity_nbt;
pub use horizon_client_core::block_entity_types;
pub use horizon_client_core::bossbar;
pub use horizon_client_core::component;
pub use horizon_client_core::fastutil_order;
pub use horizon_client_core::gamerules;
pub use horizon_client_core::lang;
pub use horizon_client_core::nbt_path;
pub use horizon_client_core::scoreboard;
pub use horizon_client_core::snbt;
pub use horizon_client_core::text;
pub use horizon_client_input::clipboard;
pub use horizon_client_input::gamepad;
pub use horizon_client_input::input;
pub use horizon_client_input::interaction_input;
pub use horizon_client_input::key_names;
pub use horizon_client_input::keybinds;
pub use horizon_client_input::keymapping;
pub use horizon_client_input::mouse;
pub use horizon_client_input::radial;
pub use horizon_client_input::window;
pub use horizon_command as command;
pub use horizon_controllers::pad_cursor;
pub use horizon_items::blocks;
pub use horizon_items::bundle;
pub use horizon_items::cooldowns;
pub use horizon_items::enchant;
pub use horizon_items::item_data;
pub use horizon_items::items;
pub use horizon_items::random_sequences;

#[doc(hidden)]
pub use horizon_optifine;
#[doc(hidden)]
pub use horizon_polytone;
#[doc(hidden)]
pub use horizon_shader_api;
#[doc(hidden)]
pub use horizon_shaders;

pub mod render_geometry;
pub mod render_slots;

pub mod render_views;

#[cfg(test)]
mod test_log;

#[cfg(test)]
mod graphics_ui {
    mod tests {
        #[test]
        #[ignore = "daily"]
        fn hdr_sliders_step_through_every_value_they_can_be_set_to() {
            horizon_client_ui::graphics_ui::daily_test_hdr_sliders_step_through_every_value_they_can_be_set_to();
        }
    }
}

#[cfg(test)]
mod options_ui {
    mod tests {
        #[test]
        #[ignore = "daily"]
        fn the_new_video_options_read_as_vanilla_words_them() {
            horizon_client_ui::options_ui::daily_test_the_new_video_options_read_as_vanilla_words_them();
        }

        #[test]
        #[ignore = "daily"]
        fn classic_hover_draws_the_selected_options_wrapped_tooltip() {
            horizon_client_ui::options_ui::daily_test_classic_hover_draws_the_selected_options_wrapped_tooltip();
        }
    }
}

#[cfg(test)]
mod radial_overlay {
    mod tests {
        #[test]
        #[ignore = "daily"]
        fn every_action_has_an_icon_and_every_string_a_horizon_key() {
            horizon_client_ui::radial_overlay::daily_test_every_action_has_an_icon_and_every_string_a_horizon_key();
        }
    }
}

#[cfg(test)]
mod split_ui {
    mod tests {
        #[test]
        #[ignore = "daily"]
        fn locale_switch_and_pack_overrides_keep_the_same_draft() {
            horizon_client_ui::split_ui::daily_test_locale_switch_and_pack_overrides_keep_the_same_draft(
                module_path!(),
            );
        }
    }
}
