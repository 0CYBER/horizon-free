//! Shader packs: the one picked on Options > Horizon Settings > Shader Packs, or
//! `HORIZON_SHADER_PACK=<name>` (development; it wins over the pick), runs `shaderpacks/<name>`
//! (a folder or a zip beside `options.txt`) over the world; Horizon's own packs go to
//! `game/modding/native_shaders.rs`. The programs of the current dimension's folder are loaded when the
//! dimension changes (spec 1.2).

use horizon_client::camera::CameraFluid;
use horizon_client::gfx::native_entity::EntityKind;
use horizon_client::gfx::pack_uniforms::{PackInputs, PlayerStatus};
use horizon_client::mod_list::ModList;
use horizon_client::shader_options::ShaderOptions;
use horizon_client::text::Text;
use horizon_shaders::{BlockIds, Macros, Pack, PlainIds, Properties, dimension_folder_named};

use super::native_shaders::{fingerprint, outcome, refused, remember};
use super::{Dim, Game};
use horizon_client_render::render_geometry::EntitySpan;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The values the player chose for pack `name`'s options (`shaderpacks/<name>.txt`).
fn chosen_shader_options(name: &str) -> BTreeMap<String, String> {
    let file = Game::shader_packs_dir().join(horizon_shaders::chosen_file(name));
    std::fs::read_to_string(file)
        .map(|text| horizon_shaders::parse_chosen(&text))
        .unwrap_or_default()
}

/// Pack `name`'s options, screens and names in `language`, with the values the player chose.
pub(super) fn read_shader_options(
    name: &str,
    language: &str,
    macros: &Macros,
) -> Option<ShaderOptions> {
    // Native options come from the manifest; the shared screen opens either kind.
    if name.starts_with("horizon:") {
        return None;
    }
    let pack = match Pack::open(&Game::shader_packs_dir().join(name)) {
        Ok(pack) => pack,
        Err(e) => {
            log::warn!("shader pack {name}: {e}");
            return None;
        }
    };
    let options = horizon_shaders::options(&pack);
    let lang = horizon_shaders::Lang::load(&pack, language);
    let chosen = chosen_shader_options(name);
    let pack = pack.with_chosen(chosen.clone());
    let text = pack.read_text("shaders.properties").unwrap_or_default();
    let properties = Properties::parse(&text, &horizon_shaders::properties_macros(&pack, macros));
    let screens = horizon_shaders::Screens::parse(&properties, &options);
    Some(ShaderOptions::new(
        name.to_owned(),
        options,
        screens,
        lang,
        chosen,
    ))
}

/// Saves the values chosen on the Shader Options page; none chosen removes the file.
pub(super) fn write_shader_options(options: &ShaderOptions) {
    let file = Game::shader_packs_dir().join(horizon_shaders::chosen_file(&options.pack));
    let saved = if options.chosen.is_empty() {
        std::fs::remove_file(&file).or_else(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(e),
        })
    } else {
        std::fs::write(&file, horizon_shaders::chosen_text(&options.chosen))
    };
    if let Err(e) = saved {
        log::warn!("shader pack {}: {}: {e}", options.pack, file.display());
    }
}

/// The pack that runs over the world ("": none): `HORIZON_SHADER_PACK`, else the pick
/// (`active_pack`).
pub(super) fn dev_pack() -> Option<&'static str> {
    static DEV_PACK: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    DEV_PACK
        .get_or_init(|| std::env::var("HORIZON_SHADER_PACK").ok())
        .as_deref()
}

pub(super) fn picked_pack(settings: &horizon_client::settings::Settings) -> &str {
    active_pack(
        dev_pack().unwrap_or(&settings.horizon.shader_pack),
        &settings.mods,
    )
}

/// What a renderer readies for the pick, unless it was refused with no version of it left
/// drawing (`native_shaders::remember_look`), is missing or its owner is off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PickedPack {
    /// It draws flat where the device can (`pack_draws_flat`): the sections are laid out so.
    pub draws_flat: bool,
    /// Its passes read the solid quads' vertices (`pack_reads_vertices`): they start wide.
    pub starts_wide: bool,
    /// It is one of Horizon's own packs, with its `[frame] blend`: the frame is float.
    pub linear: Option<horizon_shader_api::Blend>,
    /// It is a `shaders/` pack: it draws its SDR picture on the 8-bit frame, HDR output on or
    /// off. With no pack available or one of Horizon's own, the frame is the layered float one
    /// where HDR output is on (docs/design/hdr-linear-light.md, The HUD and menus; the renderer
    /// decides, `FrameRequest::shaders_pack`).
    pub shaders_pack: bool,
    /// Its manifest declares `[ray_tracing]`: the device asks for ray queries (spec #16011).
    pub ray_tracing: bool,
}
impl PickedPack {
    /// What it asks of the renderer's frame.
    pub(crate) fn frame(self) -> horizon_client::gfx::FrameRequest {
        horizon_client::gfx::FrameRequest::new()
            .with_linear_pack(self.linear.is_some())
            .with_linear_blend(self.linear == Some(horizon_shader_api::Blend::Linear))
            .with_ray_tracing(self.ray_tracing)
            .with_shaders_pack(self.shaders_pack)
    }
}

/// `follow_frame`'s key for the pick: its path and outcome, which `look` reads from disk; with
/// no pick, nothing is read (#19216: it asks every frame).
pub(super) fn pick_key(
    picked: &str,
    look: impl FnOnce() -> (std::path::PathBuf, Option<bool>),
) -> (std::path::PathBuf, Option<bool>) {
    if picked.is_empty() {
        return (std::path::PathBuf::new(), Some(false));
    }
    look()
}

pub(super) fn picked_pack_shape(settings: &horizon_client::settings::Settings) -> PickedPack {
    let picked = picked_pack(settings);
    shape_of(picked, || shape_on_disk(settings, picked))
}

/// The shape of `picked`, which `look` reads from disk; with no pick, nothing is read.
fn shape_of(picked: &str, look: impl FnOnce() -> PickedPack) -> PickedPack {
    if picked.is_empty() {
        return PickedPack::default();
    }
    look()
}

fn shape_on_disk(settings: &horizon_client::settings::Settings, picked: &str) -> PickedPack {
    let dir = Game::shader_packs_dir();
    let path = if dev_pack().is_some() {
        dir.join(picked)
    } else {
        horizon_client::shader_pack_list::resolve(&dir, picked).1
    };
    let owned = !picked.is_empty()
        && path
            .file_name()
            .is_none_or(|f| !active_pack(&f.to_string_lossy(), &settings.mods).is_empty());
    let off = horizon_client::shader_pack_list::switched_off(&path);
    let active = owned && path.exists() && !off && outcome(&path) != Some(false);
    // One whose manifest doesn't read is about to be refused: it asks as no pack does.
    let own = horizon_shader_api::package::is_pack(&path);
    // Read once, for the frame and ray tracing alike; a pack refused before is neither.
    let manifest = (owned && own && outcome(&path) != Some(false))
        .then(|| horizon_shader_api::Pack::cached_manifest(&path).ok())
        .flatten();
    let linear = (manifest.as_ref()).filter(|_| active).map(|m| m.blend);
    PickedPack {
        draws_flat: active && pack_draws_flat(&path),
        starts_wide: active && pack_reads_vertices(&path),
        linear,
        ray_tracing: manifest.is_some_and(|m| m.ray_tracing.is_some()),
        shaders_pack: active && !own,
    }
}

/// Whether the pack at `path` has passes that draw the terrain flat where the device can,
/// reading translucent quads beside their section's solid ones: a `shaders/` pack, taken to
/// draw terrain, or one of Horizon's own with a `[shadow]` pass.
fn pack_draws_flat(path: &std::path::Path) -> bool {
    !horizon_shader_api::package::is_pack(path)
        || horizon_shader_api::Pack::cached_manifest(path).is_ok_and(|m| m.shadow.is_some())
}

/// Whether the pack at `path` reads the solid quads as vertices, not their compact records: a
/// `shaders/` pack, taken to draw terrain. Horizon's own read the records, `[displacement]`
/// too (gfx/displace.rs).
fn pack_reads_vertices(path: &std::path::Path) -> bool {
    !horizon_shader_api::package::is_pack(path)
}

// A native mod can bundle a pack as `native-<mod-id>`; its Mods toggle controls it too.
pub(super) fn active_pack<'a>(picked: &'a str, mods: &ModList) -> &'a str {
    if picked.strip_prefix("native-").is_some_and(|id| {
        mods.installed
            .iter()
            .any(|m| m.id == id && m.native.is_some() && mods.disabled.contains(id))
    }) {
        ""
    } else {
        picked
    }
}

/// Whether the selected pack can read resource-pack material maps.
pub(super) fn picks_material_pack(settings: &horizon_client::settings::Settings) -> bool {
    let dev = std::env::var("HORIZON_SHADER_PACK").ok();
    let picked = active_pack(
        dev.as_deref().unwrap_or(&settings.horizon.shader_pack),
        &settings.mods,
    );
    if picked.is_empty() {
        return false;
    }
    let dir = Game::shader_packs_dir();
    let path = if dev.is_some() {
        dir.join(picked)
    } else {
        horizon_client::shader_pack_list::resolve(&dir, picked).1
    };
    path.file_name()
        .is_none_or(|f| !active_pack(&f.to_string_lossy(), &settings.mods).is_empty())
        && pack_material_maps(
            &path,
            picked.starts_with("horizon:"),
            horizon_client::sprites::labpbr_maps(),
        )
}

/// Classic demand is learned from finalized renderer bindings and kept through the resource
/// reload it requests. A fresh process starts without it; native demand comes from its API.
fn pack_material_maps(path: &std::path::Path, native_identity: bool, classic_demand: bool) -> bool {
    if native_identity || horizon_shader_api::package::is_pack(path) {
        horizon_shader_api::Pack::cached_manifest(path)
            .is_ok_and(|m| super::native_shaders::needs_material_maps(&m))
    } else {
        classic_demand
    }
}

#[cfg(test)]
mod material_demand_tests {
    use super::pack_material_maps;

    #[test]
    fn only_native_material_stages_request_companion_maps() {
        let root = std::env::temp_dir().join(format!(
            "horizon-native-material-demand-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let manifest = root.join(horizon_shader_api::MANIFEST);
        let api = horizon_shader_api::manifest::API;
        for stage in ["sky", "post", "material"] {
            let table = match stage {
                "post" => "[[post]]".to_owned(),
                _ => format!("[{stage}]"),
            };
            std::fs::write(
                &manifest,
                format!(
                    "schema=1\nid=\"demand\"\nname=\"Demand\"\nversion=\"1\"\n\
                     api=\"{api}\"\n{table}\nfile=\"stage.wgsl\"\n"
                ),
            )
            .unwrap();
            horizon_shader_api::Pack::read_manifest(&root)
                .unwrap_or_else(|error| panic!("{stage}: invalid current-API fixture: {error}"));
            // No shader source is needed to decide whether this native API exposes maps.
            for previous in [false, true] {
                assert_eq!(
                    pack_material_maps(&root, false, previous),
                    stage == "material",
                    "{stage}, previous demand {previous}"
                );
            }
        }
        std::fs::write(&manifest, "not a native manifest").unwrap();
        assert!(!pack_material_maps(&root, false, true));
        std::fs::write(
            &manifest,
            "schema=1\nid=\"demand\"\nname=\"Demand\"\nversion=\"1\"\napi=\"0.2\"\n\
             [frame]\nblend=\"linear\"\nprimaries=\"bt2020\"\n\
             [material]\nfile=\"stage.wgsl\"\n",
        )
        .unwrap();
        horizon_shader_api::Pack::read_manifest(&root)
            .expect("valid but undrawable native manifest");
        assert!(!pack_material_maps(&root, false, true));
        std::fs::write(
            &manifest,
            r#"schema=1
id="demand"
name="Demand"
version="1"
api="0.1"
[material]
file="stage.wgsl"
"#,
        )
        .unwrap();
        assert!(horizon_shader_api::Pack::read_manifest(&root).is_err());
        assert!(
            !pack_material_maps(&root, false, true),
            "a retired native API cannot retain learned material-map demand"
        );
        std::fs::remove_file(manifest).unwrap();
        std::fs::create_dir_all(root.join("shaders")).unwrap();
        assert!(!pack_material_maps(&root, false, false));
        assert!(
            pack_material_maps(&root, false, true),
            "retain learned PBR demand through reload"
        );
        assert!(
            !pack_material_maps(&root, true, true),
            "an unavailable native identity cannot inherit classic demand"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// Prefer the connection's current block tags, including a local integrated server's.
/// Only an absent synced registry falls back to the world's/base table: an empty synced
/// registry deliberately removes all tags.
fn current_block_tags(
    fallback: &HashMap<String, HashSet<String>>,
    synced: Option<(
        &horizon_protocol::registry::Builtin,
        &horizon_protocol::registry::Dynamic,
    )>,
) -> HashMap<String, HashSet<String>> {
    synced_block_tags(synced).unwrap_or_else(|| fallback.clone())
}

fn resolve_block_tags(
    ids: &BlockIds,
    fallback: &HashMap<String, HashSet<String>>,
    synced: Option<(
        &horizon_protocol::registry::Builtin,
        &horizon_protocol::registry::Dynamic,
    )>,
) -> BlockIds {
    ids.with_block_tags(&current_block_tags(fallback, synced))
}

/// What a pack that names block tags took from the world when it loaded: those tags' members
/// and the biome names its `BIOME_*` constants count. The pack loads again when either differs.
#[derive(Clone, Debug, PartialEq)]
struct TaggedInputs {
    tags: HashMap<String, HashSet<String>>,
    biomes: Vec<String>,
}

/// Bound the work a server can trigger with repeated changes to referenced tags.
fn classic_retag_due(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
    building: bool,
) -> bool {
    last.is_none_or(|last| {
        !building && now.saturating_duration_since(last) >= std::time::Duration::from_secs(5)
    })
}

impl TaggedInputs {
    /// Only the tags in `names` count; a world's other tags do not concern the pack.
    fn of(names: &[String], world: &HashMap<String, HashSet<String>>, biomes: Vec<String>) -> Self {
        let tags = names
            .iter()
            .map(|name| (name.clone(), world.get(name).cloned().unwrap_or_default()))
            .collect();
        Self { tags, biomes }
    }
}

/// The world's block tags as a connection synced them, by name; `None` without a connection or
/// its block tags (the world's own, `fallback` above, then hold).
pub(in crate::game) fn synced_block_tags(
    synced: Option<(
        &horizon_protocol::registry::Builtin,
        &horizon_protocol::registry::Dynamic,
    )>,
) -> Option<HashMap<String, HashSet<String>>> {
    synced.and_then(|(builtin, dynamic)| {
        let names = builtin.get("minecraft:block")?;
        let tags = dynamic.tags.get("minecraft:block")?;
        Some(
            tags.iter()
                .map(|(tag, members)| {
                    (
                        tag.clone(),
                        members
                            .iter()
                            .filter_map(|&id| names.name(id))
                            .map(str::to_owned)
                            .collect(),
                    )
                })
                .collect(),
        )
    })
}

#[cfg(test)]
mod tag_source_tests {
    use super::*;
    use horizon_protocol::registry::{Builtin, Dynamic, Ids};

    #[test]
    fn classic_retag_waits_for_build_and_limits_rebuild_frequency() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        assert!(classic_retag_due(None, now, false));
        assert!(classic_retag_due(None, now, true));
        assert!(!classic_retag_due(
            Some(now),
            now + Duration::from_secs(4),
            false
        ));
        assert!(!classic_retag_due(
            Some(now),
            now + Duration::from_secs(5),
            true
        ));
        assert!(classic_retag_due(
            Some(now),
            now + Duration::from_secs(5),
            false
        ));
    }

    #[test]
    fn a_pack_compares_only_the_tags_it_names_and_the_biomes() {
        let names = vec!["minecraft:logs".to_owned(), "demo:absent".to_owned()];
        let tags = |logs: &[&str], other: &[&str]| {
            HashMap::from([
                (
                    "minecraft:logs".to_owned(),
                    logs.iter().map(|s| s.to_string()).collect(),
                ),
                (
                    "minecraft:other".to_owned(),
                    other.iter().map(|s| s.to_string()).collect(),
                ),
            ])
        };
        let biomes = vec!["minecraft:plains".to_owned()];
        let took = TaggedInputs::of(&names, &tags(&["a"], &[]), biomes.clone());
        // A tag the pack does not name changing changes nothing.
        assert_eq!(
            took,
            TaggedInputs::of(&names, &tags(&["a"], &["b"]), biomes.clone())
        );
        // A tag that is missing from the world is an empty one.
        assert_eq!(took.tags["demo:absent"], HashSet::new());
        // Members of a named tag, or the biome names, do.
        assert_ne!(
            took,
            TaggedInputs::of(&names, &tags(&["a", "c"], &[]), biomes.clone())
        );
        assert_ne!(
            took,
            TaggedInputs::of(
                &names,
                &tags(&["a"], &[]),
                vec!["minecraft:desert".to_owned()]
            )
        );
    }

    #[test]
    fn synced_block_tags_replace_world_fallback_for_every_connection() {
        let ids = BlockIds::parse(&Properties::parse("block.54=%sample", &Macros::standard()));
        let fallback = HashMap::from([(
            "minecraft:sample".into(),
            HashSet::from(["minecraft:oak_log".into()]),
        )]);
        let builtin = Builtin {
            registries: HashMap::from([(
                "minecraft:block".into(),
                Ids::from_names(vec![
                    "minecraft:oak_log".into(),
                    "minecraft:spruce_log".into(),
                ]),
            )]),
        };
        let mut dynamic = Dynamic::default();
        dynamic.tags.insert(
            "minecraft:block".into(),
            HashMap::from([("minecraft:sample".into(), vec![1, -1, 999])]),
        );
        let local = resolve_block_tags(&ids, &fallback, None);
        assert_eq!(local.id("minecraft:oak_log", |_| None), Some(54));
        // Integrated and external connections use this same synced source; unknown
        // network IDs are ignored instead of selecting an unrelated fallback member.
        let synced = resolve_block_tags(&ids, &fallback, Some((&builtin, &dynamic)));
        assert_eq!(synced.id("minecraft:oak_log", |_| None), None);
        assert_eq!(synced.id("minecraft:spruce_log", |_| None), Some(54));
        dynamic
            .tags
            .insert("minecraft:block".into(), HashMap::new());
        let empty = resolve_block_tags(&ids, &fallback, Some((&builtin, &dynamic)));
        assert_eq!(empty.id("minecraft:oak_log", |_| None), None);
        assert_eq!(empty.id("minecraft:spruce_log", |_| None), None);
        dynamic.tags.clear();
        let absent = resolve_block_tags(&ids, &fallback, Some((&builtin, &dynamic)));
        assert_eq!(absent.id("minecraft:oak_log", |_| None), Some(54));
    }

    #[test]
    fn synced_registries_override_world_tags_independently() {
        let properties = Properties::parse("item.3=%group\nentity.4=%group", &Macros::standard());
        let mut ids = PackIds {
            items: BlockIds::parse_kind(&properties, "item").into_plain(),
            entities: BlockIds::parse_kind(&properties, "entity").into_plain(),
            ..Default::default()
        };
        let mut world = horizon_client::items::Items::empty();
        let group = |member: &str| {
            HashMap::from([("minecraft:group".into(), HashSet::from([member.to_owned()]))])
        };
        world.item_tags = group("minecraft:stick");
        world.entity_type_tags = group("minecraft:pig").into();
        let builtin = Builtin {
            registries: HashMap::from([
                (
                    "minecraft:item".into(),
                    Ids::from_names(vec!["minecraft:coal".into()]),
                ),
                (
                    "minecraft:entity_type".into(),
                    Ids::from_names(vec!["minecraft:cow".into()]),
                ),
            ]),
        };
        let mut dynamic = Dynamic::default();
        dynamic.tags.insert("minecraft:item".into(), HashMap::new());
        ids.bind_plain_tags(&world, Some((&builtin, &dynamic)));
        assert_eq!(ids.items.id("minecraft:stick"), None);
        assert_eq!(ids.entities.id("minecraft:pig"), Some(4));

        dynamic.tags.clear();
        dynamic.tags.insert(
            "minecraft:entity_type".into(),
            HashMap::from([("minecraft:group".into(), vec![-1, 0, 999])]),
        );
        ids.bind_plain_tags(&world, Some((&builtin, &dynamic)));
        assert_eq!(ids.items.id("minecraft:stick"), Some(3));
        assert_eq!(ids.entities.id("minecraft:pig"), None);
        assert_eq!(ids.entities.id("minecraft:cow"), Some(4));
    }
}
#[cfg(test)]
#[path = "tests/joined_bodies_tests.rs"]
mod joined_bodies_tests;

#[test]
#[ignore = "daily"]
fn entity_bodies_reach_the_pack_in_level_insertion_order() {
    use super::native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_client_game};
    use horizon_core::{geometry::Vec3, position::ChunkPos};

    with_client_game(|game| {
        game.options.execution_role = super::execution_role::ExecutionRole::IntegratedServer;
        game.build_registries();
        game.set_allow_commands(true);
        prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
        let spawn = |game: &mut Game<'_>, command| {
            assert!(game.as_console(|g| g.run_command(command)), "{command}");
        };
        spawn(game, "summon cow 1 64 6 {NoAI:1b}");
        spawn(game, "summon oak_boat 2 64 6");
        spawn(
            game,
            r#"summon item 3 64 6 {Item:{id:"minecraft:diamond",count:1}}"#,
        );
        // LocalPlayer joins here but its first pose isn't extracted until after
        // the other spawns. The second frame recreates only its visual model.
        game.resident_entities.local_player.renew();
        game.player =
            Some(super::PlayerMotion::new(game.motion, Vec3::new(4.0, 64.0, 6.0)).unwrap());
        game.view.detached = true;
        spawn(game, "summon chest_minecart 5 64 6");
        spawn(game, "summon tnt 6 64 6 {fuse:3000}");
        spawn(game, "summon end_crystal 7 64 6");
        game.crystals[0].beam = Some([7, 70, 6]);
        spawn(game, "summon pig 8 64 6 {NoAI:1b}");
        // A far body must not contribute vertices or steal the next body's marks.
        let far = Vec3::new(10000.0, 64.0, 6.0);
        let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
        game.mobs.push(super::Mob::new(10001, kind, far, 0.0));
        spawn(game, "summon birch_boat 9 64 6");
        spawn(game, "summon ender_dragon 10 70 6");
        spawn(game, "summon dragon_fireball 11 64 6");
        spawn(game, "summon tnt 12 64 6 {fuse:3000}");
        // The farther map joins first but loses the only atlas slot. The nearer
        // frame has no backing: the map itself must precede the next projectile.
        game.maps.slots = super::atlas_slots::AtlasSlots::new(1);
        for map_id in [8, 9] {
            game.remote_map_item_data(&horizon_protocol::packets::play::MapItemData {
                map_id,
                scale: 0,
                locked: false,
                decorations: None,
                patch: None,
            });
        }
        spawn(
            game,
            r#"summon glow_item_frame 4 64 13 {Invisible:1b,Fixed:1b,Item:{id:"minecraft:filled_map",count:1,components:{"minecraft:map_id":8}}}"#,
        );
        spawn(
            game,
            r#"summon item_frame 4 64 4 {Invisible:1b,Fixed:1b,Item:{id:"minecraft:filled_map",count:1,components:{"minecraft:map_id":9}}}"#,
        );
        game.potions.add_remote_thrown(
            10002,
            "minecraft:lingering_potion",
            Vec3::new(3.0, 64.0, 7.0),
            Vec3::ZERO,
        );
        // Metadata changes its model but never the entity id seen by a pack.
        game.potions.remote_thrown_item(
            10002,
            horizon_client::items::ItemStack::new("minecraft:purple_wool", 1),
        );
        let names = [
            "cow",
            "oak_boat",
            "item",
            "player",
            "chest_minecart",
            "tnt",
            "end_crystal",
            "end_crystal_beam",
            "pig",
            "birch_boat",
            "ender_dragon",
            "dragon_fireball",
            "tnt",
            "item_frame",
            "lingering_potion",
        ];
        let ids = [90, 3, 40, 67, 13, 25, 11, 72, 8, 18, 14, 39, 25, 16, 82];
        let entity_properties: String = names
            .into_iter()
            .zip(ids)
            .map(|(name, id)| format!("entity.{id}=minecraft:{name}\n"))
            .collect();
        game.pack_ids = Some(PackIds {
            entities: BlockIds::parse_kind(
                &Properties::parse(&entity_properties, &Macros::standard()),
                "entity",
            )
            .into_plain(),
            ..Default::default()
        });
        let camera = glam::DVec3::new(4.5, 65., 0.5);
        for _ in 0..2 {
            game.maps.slots.next_frame();
            game.player_model = None;
            game.tick_player_model();
            game.clear_entity_marks();
            game.prepare_entity_culling(camera);
            let mut out = Vec::new();
            let mut additive = Vec::new();
            game.joined_geometry(camera, 1., None, &mut out, &mut additive);
            assert!(
                !additive.is_empty(),
                "the dragon's eyes keep their additive pass"
            );
            let spans = game.entity_spans.borrow();
            let motion = game.entity_motion.borrow();
            let drawn: Vec<_> = spans
                .iter()
                .filter(|s| (s.start as usize) < out.len())
                .map(|s| {
                    let m = motion
                        .iter()
                        .rev()
                        .find(|m| m.0 <= s.start)
                        .map_or(0, |m| m.1);
                    (s.id, s.start, m)
                })
                .collect();
            eprintln!("(pack id, first vertex, motion): {drawn:?}");
            assert_eq!(drawn.iter().map(|d| d.0).collect::<Vec<_>>(), ids);
            assert_eq!(drawn[12].1 - drawn[11].1, 4, "one fireball quad");
            assert_eq!(drawn[14].1 - drawn[13].1, 4, "one invisible frame's map");
            assert_eq!(game.maps.slots.show(&9), Some(0));
            assert_eq!(game.maps.slots.show(&8), None);
            // Hold a reader so this probe cannot itself populate a missing entry.
            let renderer = &game.pack.item_renderer;
            let ground = horizon_assets::item_model::DisplayContext::Ground;
            let _reader = renderer.static_cache_for(ground).unwrap();
            let model = renderer
                .resolve_static("minecraft:purple_wool", ground)
                .unwrap();
            assert!(
                std::sync::Arc::strong_count(&model) > 1,
                "projectile model was not cached"
            );
            assert!(spans[3].player && !spans[3].hidden);
            assert_eq!(drawn[3].2, Game::MOTION_OWN_PLAYER);
            assert_eq!(drawn[7].2, 0, "beam must not inherit crystal motion");
            for (slot, boat) in [1, 9].into_iter().zip(game.boats.iter()) {
                assert_eq!(drawn[slot].2, Game::MOTION_OBJECT | u64::from(boat.id));
            }
        }
    });
}

/// The ids a pack gives entities and block entities (4.1, 5.3), for the spans of the entity
/// geometry.
#[cfg_attr(test, derive(Default))]
pub(super) struct PackIds {
    entities: PlainIds,
    blocks: BlockIds,
    layers: std::sync::Arc<horizon_client::mesher::BlockLayerTable>,
    /// What the pack took from the world, when `block.properties` names a block tag.
    tagged: Option<TaggedInputs>,
    /// The tags the pack names.
    tag_names: Vec<String>,
    /// The world's tags or biomes may differ from `tagged`: the next frame compares them.
    retag: bool,
    /// `blockEntityId` by block state, filled as states are drawn.
    block_states: RefCell<HashMap<u32, i32>>,
    /// The id of a name the file lacks: 65535, or 0 without the file.
    missing_entity: i32,
    missing_block: i32,
    /// `item.properties` (4.1) and the id of a held item the file lacks, or of an empty hand:
    /// −1, or 0 without the file (5.3).
    items: PlainIds,
    missing_item: i32,
    /// `currentRenderedItemId` of each block item (`StateFacts::item` of its block's default
    /// state): that state's `block.properties` id, or 0.
    block_items: HashMap<String, i32>,
    /// Whether the pack has `item.properties` (`currentRenderedItemId` of an item it lacks).
    item_file: bool,
    /// `oldHandLight` (3.2): the first held item and light are those of the brighter hand.
    old_hand_light: bool,
    /// `vignette`: `false` hides the game's vignette over the pack's image.
    vignette: bool,
    /// `oldLighting`: `true` keeps the game's face shading in the block colours.
    old_lighting: bool,
    /// `separateAo`: `true` passes AO factor in vertex alpha and keeps pure tint in RGB.
    pub(super) separate_ao: bool,
}

impl PackIds {
    /// As for blocks, a synced registry (even an empty one) replaces the world's tags.
    /// This also covers integrated connections, where gameplay keeps its own item tables.
    fn bind_plain_tags(
        &mut self,
        world: &horizon_client::items::Items,
        synced: Option<(
            &horizon_protocol::registry::Builtin,
            &horizon_protocol::registry::Dynamic,
        )>,
    ) {
        for (ids, registry, fallback) in [
            (&mut self.items, "minecraft:item", &world.item_tags),
            (
                &mut self.entities,
                "minecraft:entity_type",
                world.entity_type_tags.as_ref(),
            ),
        ] {
            if let Some((builtin, dynamic)) = synced
                && let Some(names) = builtin.get(registry)
                && let Some(tags) = dynamic.tags.get(registry)
            {
                ids.bind_tags(|tag| {
                    tags.get(tag)
                        .into_iter()
                        .flatten()
                        .filter_map(|&id| names.name(id))
                });
            } else {
                ids.bind_tags(|tag| fallback.get(tag).into_iter().flatten().map(String::as_str));
            }
        }
    }
}

impl Game<'_> {
    /// Starts or polls the selected pack while the world is still covered by its loading screen.
    ///
    /// The first gameplay frame used to be the first place that called
    /// `shader_pack_inputs`, which let an unshaded world frame appear while the driver's
    /// pipelines were compiling. Only the pack's own setup runs here; per-frame input
    /// collection (and the mod hooks it asks) stays in [`Self::shader_pack_inputs`].
    pub(super) fn tick_shader_pack_loading(&mut self) {
        let _ = self.tick_shader_pack();
    }

    /// Both the normal overlay and the mid-frame fallback honor a load timeout.
    pub(super) fn shader_overlay_needed(&self) -> bool {
        !self.native_shaders.overlay_timed_out
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| r.shader_pack_loading())
    }

    /// The picked pack's name and path, and the path again where it may run, else nothing. A pick
    /// that changed drops the pack that ran, and with it its video memory.
    pub(in crate::game) fn follow_pick(&mut self) -> (String, std::path::PathBuf, String) {
        let selected = picked_pack(&self.settings).to_owned();
        let path = self.native_shaders.resolve_path(
            Self::shader_packs_dir,
            &selected,
            dev_pack().is_some(),
        );
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let picked = if selected.is_empty()
            || active_pack(&file, &self.settings.mods).is_empty()
            || self.native_shaders.switched_off()
        {
            String::new()
        } else {
            path.to_string_lossy().into_owned()
        };
        if self.native_shaders.picked != picked {
            self.native_shaders.select(&picked);
            self.set_translucent_layers(Vec::new());
            self.pack_ids = None;
            if let Some(renderer) = &mut self.renderer {
                renderer.drop_shader_packs();
            }
        }
        (selected, path, picked)
    }

    /// Loads or polls the pack for the current dimension when it changed, returning whether a
    /// pack is picked and its inputs should be collected this frame.
    fn tick_shader_pack(&mut self) -> bool {
        // The arenas need new meshes when their look layout changes. The ray scene can keep
        // drawing the resident meshes while replacements with looks arrive.
        let (looks, ray_looks) = self
            .renderer
            .as_ref()
            .map_or((false, false), |r| (r.terrain_looks(), r.ray_looks()));
        let add_ray_looks = ray_looks && !self.streaming.ray_looks;
        self.streaming.ray_looks = ray_looks;
        if self.streaming.looks != looks {
            self.streaming.looks = looks;
            self.all_sections_changed();
        } else if add_ray_looks {
            self.streaming.free(self.pending_uploads.take_all());
            self.streaming.reload_sections(&mut self.world);
        }
        let (selected, path, picked) = self.follow_pick();
        self.drop_retagged_ids();
        // A pack whose pipelines were building runs once they are built, or is turned off.
        if let Some((dimension, name, started, report)) =
            self.renderer.as_mut().and_then(|r| r.poll_shader_pack())
        {
            match report {
                Ok(Some((programs, notes))) => {
                    remember(&path, fingerprint(&path), true);
                    for note in notes {
                        log::warn!("shader pack {name}: {note}");
                    }
                    log::info!(
                        "shader pack {name}: {} programs ({}) in {} ms",
                        programs.len(),
                        programs.join(" "),
                        started.elapsed().as_millis()
                    );
                }
                Ok(None) => remember(&path, fingerprint(&path), false),
                // Stopped because it isn't wanted any more: not the pack's failure.
                Err(refused) if refused.is_cancelled() => {}
                Err(refused) => {
                    let no_room = refused.is_no_room();
                    for note in refused.notes {
                        log::warn!("shader pack {name}: {note}");
                    }
                    self.shader_pack_failed(&name, dimension, &refused.reason, no_room);
                }
            }
        }
        // A pack running without the room in video memory for what it draws into, frame after
        // frame, is turned off before the frames it gives up end the game (#13624). Its files
        // are not remembered as refused: picked again, with room, it runs.
        let out_of_room = self.renderer.as_ref();
        let out_of_room = out_of_room.filter(|r| r.shader_pack_out_of_room());
        if let Some(dimension) = out_of_room.and_then(|r| r.shader_pack_dimension()) {
            self.shader_pack_off(&selected, dimension, "video memory is full");
        }
        if picked.is_empty() {
            if horizon_client::sprites::labpbr_maps()
                && self.rest_loader.is_none()
                && !self.pack_reload_busy()
            {
                horizon_client::sprites::set_labpbr_maps(false);
                self.reload_packs();
            }
            self.sync_block_layers();
            return false;
        }
        let native = (dev_pack().is_none() && selected.starts_with("horizon:"))
            || horizon_shader_api::package::is_pack(&path);
        let dimension = match self.dim {
            Dim::Overworld | Dim::Extra(_) => 0,
            Dim::Nether => -1,
            Dim::End => 1,
        };
        if native {
            // One of Horizon's own packs (game/modding/native_shaders.rs).
            self.tick_native_shader_pack(&path);
        } else if let Some(renderer) = &mut self.renderer
            && renderer.shader_pack_dimension() != Some(dimension)
            && !refused(&path, fingerprint(&path))
        {
            let name = selected.as_str();
            let started = std::time::Instant::now();
            // A pack is not the game's own code: one that makes the shader compiler (or our
            // translation of it) panic is turned off instead of crashing every world load (#3525).
            let mut no_room = false;
            let loaded = horizon_client::crash::contain(|| {
                match Pack::open(&path).map(|p| p.with_chosen(chosen_shader_options(name))) {
                    Ok(pack) => {
                        let mut macros = Macros::standard();
                        renderer.define_pack_macros(&mut macros);
                        // Its conditionals test the pack's options too.
                        let (properties, notes) =
                            horizon_shaders::read_properties(&pack, &mut macros);
                        for note in notes {
                            log::warn!("shader pack {name}: {note}");
                        }
                        for note in &properties.notes {
                            log::warn!(
                                "shader pack {name}: shaders.properties:{}: {}",
                                note.line,
                                note.message
                            );
                        }
                        let separate_ao = properties
                            .get("separateAo")
                            .is_some_and(|v| v.trim() == "true");
                        renderer.set_separate_ao(separate_ao);
                        // Lava's faces draw with the solid terrain's program.
                        renderer.set_pack_lava_layers(
                            ["lava_still", "lava_flow"]
                                .iter()
                                .filter_map(|f| {
                                    let name = format!("minecraft:block/{f}");
                                    self.pack.render.sprite_layers.get(&name).map(|&l| l as u16)
                                })
                                .collect(),
                        );
                        let folder = dimension_folder_named(&pack, self.dim.id(), dimension);
                        // Without room in video memory for its block atlas it is not loaded.
                        let mut post = renderer
                            .translate_pack(&pack, &folder, &properties, &macros)
                            .map_err(|refused| {
                                no_room = refused.is_no_room();
                                refused.reason
                            })?;
                        // Textures that name one of the game's: from the resource packs over
                        // the game's own resources.
                        let resources = self.pack.source.clone();
                        let read = |namespace: &str, path: &str| {
                            resources.read(&format!("assets/{namespace}/{path}")).ok()
                        };
                        for note in horizon_shaders::resolve_resources(&mut post.textures, &read) {
                            log::warn!("shader pack {name}: {note}");
                        }
                        let biomes = world_biomes!(self);
                        let names: Vec<&str> =
                            biomes.list.iter().map(|b| b.name.as_str()).collect();
                        post.custom.set_biomes(&names);
                        let biome_names: Vec<String> =
                            names.iter().map(|&n| n.to_owned()).collect();
                        let text = pack.read_text("block.properties").unwrap_or_default();
                        let world = world_items!(self);
                        let synced = self
                            .remote
                            .as_ref()
                            .map(|r| (r.builtin.as_ref(), r.registries.as_ref()));
                        let block_properties = Properties::parse(&text, &macros);
                        // `%tag` entries take the world's tags as they are now.
                        let block_tags = current_block_tags(&world.block_tags, synced);
                        let declared = BlockIds::parse(&block_properties);
                        let layers = horizon_shaders::BlockLayers::parse(&block_properties);
                        let tag_names: Vec<String> = declared
                            .block_tag_names()
                            .chain(layers.block_tag_names())
                            .map(str::to_owned)
                            .collect::<HashSet<_>>()
                            .into_iter()
                            .collect();
                        let tagged = (!tag_names.is_empty())
                            .then(|| TaggedInputs::of(&tag_names, &block_tags, biome_names));
                        let ids = resolve_block_tags(&declared, &world.block_tags, synced);
                        for note in &ids.notes {
                            log::warn!("shader pack {name}: block.properties: {note}");
                        }
                        for note in &layers.notes {
                            log::warn!("shader pack {name}: block.properties: {note}");
                        }
                        let layers = horizon_client::mesher::BlockLayerTable::resolve(
                            &self.pack.assets.registry,
                            &layers.with_block_tags(&block_tags),
                        )
                        .with_lava_layers(
                            ["lava_still", "lava_flow"]
                                .iter()
                                .filter_map(|f| {
                                    let name = format!("minecraft:block/{f}");
                                    self.pack.render.sprite_layers.get(&name).map(|&l| l as u16)
                                })
                                .collect(),
                        )
                        .into();
                        let entity_text = pack.read_text("entity.properties");
                        let entities = BlockIds::parse_kind(
                            &Properties::parse(entity_text.as_deref().unwrap_or_default(), &macros),
                            "entity",
                        );
                        let text = pack.read_text("item.properties");
                        let items = BlockIds::parse_kind(
                            &Properties::parse(text.as_deref().unwrap_or_default(), &macros),
                            "item",
                        );
                        let block_items =
                            block_item_ids(self.res.facts(), &self.pack.assets.registry, &ids);
                        let mut pack_ids = PackIds {
                            layers,
                            tagged,
                            tag_names,
                            retag: false,
                            block_items,
                            item_file: text.is_some(),
                            items: items.into_plain(),
                            missing_item: if text.is_some() { -1 } else { 0 },
                            // OQ-21: on unless the pack turns it off.
                            old_hand_light: properties
                                .get("oldHandLight")
                                .is_none_or(|v| v.trim() != "false"),
                            // On unless the pack turns it off (`vignette=false`).
                            vignette: properties
                                .get("vignette")
                                .is_none_or(|v| v.trim() != "false"),
                            // Off unless the pack turns it on (Iris shades no faces by default).
                            old_lighting: properties
                                .get("oldLighting")
                                .is_some_and(|v| v.trim() == "true"),
                            separate_ao,
                            entities: entities.into_plain(),
                            missing_entity: if entity_text.is_some() { 65535 } else { 0 },
                            missing_block: if ids.is_empty() { 0 } else { 65535 },
                            blocks: ids.clone(),
                            block_states: RefCell::default(),
                        };
                        pack_ids.bind_plain_tags(world, synced);
                        self.pack_ids = Some(pack_ids);
                        let started_ids = std::time::Instant::now();
                        let table = terrain_state_ids(&self.pack.assets.registry, &ids);
                        log::info!(
                            "shader pack {name}: mc_Entity for {} of {} block states in {} ms",
                            table.chunks(2).filter(|p| p[0] != -1).count(),
                            table.len() / 2,
                            started_ids.elapsed().as_millis()
                        );
                        log::info!("shader pack {name}: folder `{folder}`, building its pipelines");
                        // The driver compiles the programs on a thread of their own; the game
                        // draws without a pack meanwhile, and the next frames pick it up.
                        self.native_shaders.overlay_timed_out = false;
                        renderer.load_shader_pack(dimension, post, table, name.to_owned(), started);
                        if !renderer.classic_shader_pack_loading() {
                            // Thread exhaustion is transient: allow the same pack to be picked again.
                            no_room = true;
                            return Err("could not start the shader pack build thread".into());
                        }
                    }
                    Err(e) => {
                        remember(&path, fingerprint(&path), false);
                        self.pack_ids = None;
                        log::warn!("shader pack {name}: {e}");
                        // Without a pack this can't fail.
                        let _ = renderer.set_shader_pack(dimension, None, &[]);
                        return Ok(Some(e));
                    }
                }
                Ok(None)
            });
            match loaded.flatten() {
                // Keep the pick if its file is missing or unreadable. The refusal
                // cache prevents the same error repeating on a renderer rebuild.
                Ok(Some(error)) => self.system_message(
                    Text::option_name_value(Text::literal(name), Text::literal(error.to_string()))
                        .with_color(0xFF5555),
                ),
                Ok(None) => {}
                Err(error) => self.shader_pack_failed(name, dimension, &error, no_room),
            }
        }
        self.sync_block_layers();
        // Wait for a settled pipeline and resource loader: the no-pack dimension marker
        // below must not be mistaken for new demand while its resource reload is pending.
        // This also releases maps after synchronous pack-open errors, which never poll.
        if !native
            && self.rest_loader.is_none()
            && !self.pack_reload_busy()
            && let Some(renderer) = &mut self.renderer
            && !renderer.shader_pack_loading()
            && renderer.shader_pack_dimension() == Some(dimension)
        {
            let material_maps = renderer.shader_pack_material_maps();
            if material_maps != horizon_client::sprites::labpbr_maps() {
                horizon_client::sprites::set_labpbr_maps(material_maps);
                // Mark this dimension without a pack until the rebuilt renderer has its
                // maps, rather than drawing a material shader with temporary stand-ins.
                let _ = renderer.set_shader_pack(dimension, None, &[]);
                self.reload_packs();
                return false;
            }
        }
        true
    }

    /// Returns this frame's inputs to the picked pack's uniforms. The pack's own setup ran in
    /// [`Self::tick_shader_pack`] (already this frame during level loading), so the per-frame
    /// values and mod hooks here run once.
    pub(super) fn shader_pack_inputs(
        &mut self,
        camera: glam::DVec3,
        partial: f32,
        sky: &horizon_client::environment::Sky,
    ) -> PackInputs {
        if !self.shader_toggle_pending && !self.tick_shader_pack() {
            return PackInputs::default();
        }
        let lerp = |(old, new): (f32, f32)| old + (new - old) * partial;
        let at = camera.floor().as_ivec3();
        let light = self.world.light(at.x, at.y, at.z);
        let biome = self
            .world
            .chunks
            .get(&(at.x >> 4, at.z >> 4))
            .map(|c| c.biome(at.x, at.y, at.z));
        let (held_items, held_light) = self.held_for_pack();
        let held_item = self.held_material_for_pack();
        let native_held_light = if self
            .renderer
            .as_ref()
            .is_some_and(|r| r.native_pack_name().is_some())
        {
            let lum = self.luminance();
            [self.selected, super::shield::OFFHAND_SLOT].map(|slot| {
                self.stack_in(slot)
                    .map_or(0, |s| u32::from(lum.of(&s.item)))
            })
        } else {
            [0; 2]
        };
        let bolts = self.bolt_instances(camera);
        let status = self.pack_player_status();
        let (end_flash, end_flash_direction) = self.end_flash_for_pack(partial);
        let info = biome.map(|b| world_biomes!(self).get(b));
        let biome_key = self.renderer.as_mut().map_or(0, |renderer| {
            renderer.biome_key(info.map(|b| b.name.as_str()))
        });
        let dimension = self.remote.as_ref().map(|r| &r.dimension);
        PackInputs {
            selected_block: None,
            // `Level.getDefaultClockTime`: 0 in a dimension type with no default clock (the
            // Nether's has none), as Iris 1.11.7 reads `worldTime` there (probe pack).
            day_time: if dimension.is_some_and(|d| d.default_clock.is_none()) {
                0
            } else {
                self.world.day_time
            },
            rain: lerp(self.world.weather.rain_level),
            thunder: lerp(self.world.weather.thunder_level),
            eye_in: match self.camera_fluid(camera.to_array()) {
                CameraFluid::None => 0,
                CameraFluid::Water => 1,
                CameraFluid::Lava => 2,
                CameraFluid::PowderSnow => 3,
            },
            blindness: f32::from(u8::from(self.potions.effects.get("blindness").is_some())),
            eye_light: [i32::from(light & 15), i32::from(light >> 4)],
            hide_gui: self.ui.hide_gui,
            brightness: self.settings.gamma,
            biome: info.map_or(-1, |b| {
                let names = world_biomes!(self).list.iter().map(|b| b.name.as_str());
                horizon_shaders::biome_pack_id(&b.name, names)
            }),
            biome_known: biome.is_some(),
            biome_key,
            biome_category: info.map_or(0, |b| horizon_shaders::biome_category(&b.name)),
            biome_precipitation: info.map_or(0, |b| {
                horizon_shaders::biome_precipitation(b.precipitation, b.temperature)
            }),
            temperature: info.map_or(0.0, |b| b.temperature),
            rainfall: info.map_or(0.0, |b| b.downfall),
            held_items,
            held_light,
            right_handed: !self.settings.main_hand_left,
            on_ground: self.player.as_ref().is_some_and(|p| p.ground.on_ground),
            min_y: self.world.shape.min_y,
            height: self.world.shape.height,
            logical_height: self.world.shape.logical_height,
            has_skylight: self.world.shape.sky_light,
            has_ceiling: self.world.shape.has_ceiling,
            elytra_flying: self.player.as_ref().is_some_and(|p| p.fall_flying),
            cloud_height: horizon_client::gfx::pack_uniforms::cloud_height(sky),
            // Vanilla's drift in float, times its 0.030000001F blocks a tick.
            cloud_time: horizon_client::clouds::drift(
                self.world.game_time,
                f64::from(partial),
                self.pack.clouds.0,
            ) as f32
                * 0.030_000_001,
            mod_params: self.native_shader_params_now(partial),
            status,
            end_flash,
            end_flash_direction,
            ambient_light: dimension.map_or(0.0, |d| d.ambient_light),
            dimension: match self.dim {
                Dim::Overworld => 0,
                Dim::Nether => -1,
                Dim::End => 1,
                Dim::Extra(_) => 2,
            },
            mood: self.ambience.moodiness,
            boss_battle: self.boss_overlay.boss_battle(),
            held_item,
            native_held_light,
            lightning_bolt_position: horizon_client::gfx::pack_uniforms::lightning_bolt_position(
                camera, &bolts,
            ),
            still_ticks: self.clock.still().then(|| self.visual_ticks()),
            frame_timing: None,
        }
    }

    /// The local player's state for Iris's status uniforms, read as the HUD reads it.
    fn pack_player_status(&mut self) -> PlayerStatus {
        let spectator = self.spectator();
        let survival = !self.creative && !spectator;
        let invisible = self.own_invisible();
        let riding = self.riding.is_some();
        let Some(p) = &mut self.player else {
            return PlayerStatus::default();
        };
        PlayerStatus {
            survival,
            health: p.health.health(),
            max_health: p.attribute("minecraft:max_health").unwrap_or(20.0) as f32,
            food: p.health.food.food as f32,
            air: p.air as f32,
            armor: p
                .attribute("minecraft:armor")
                .or_else(|_| p.attribute("armor"))
                .unwrap_or(0.0) as f32,
            spectator,
            riding,
            feet_in_water: p.fluids.was_touching_water,
            swimming: p.pose == horizon_client::pose::Pose::Swimming,
            burning: p.fire_ticks > 0 && !spectator,
            hurt: p.health.hurt_animation_time > 0,
            invisible,
            sneaking: p.pose == horizon_client::pose::Pose::Crouching,
            sprinting: p.sprinting,
        }
    }

    /// How sections mesh under the pack this frame settled on: a `shaders/` pack lights the
    /// faces itself unless `oldLighting=true`, splits fluid tops as Iris does, may pass AO in
    /// vertex alpha and moves blocks between layers. Pack selection, options, load failure and
    /// tag changes all converge here, and the four are published together so a successful
    /// reload queues one remesh, or none when it meshes as before. A worker keeps its
    /// immutable table snapshot; changing it invalidates resident and pending meshes.
    fn sync_block_layers(&mut self) {
        let ids = self.pack_ids.as_ref();
        let lighting = ids.is_some_and(|ids| !ids.old_lighting);
        let shader_pack = ids.is_some();
        let separate_ao = ids.is_some_and(|ids| ids.separate_ao);
        let layers = ids.map(|ids| ids.layers.clone()).unwrap_or_default();
        let streaming = &mut self.streaming;
        let flags_changed = (streaming.shader_pack_lighting, streaming.shader_pack)
            != (lighting, shader_pack)
            || streaming.separate_ao != separate_ao;
        if flags_changed || streaming.block_layers != layers {
            streaming.shader_pack_lighting = lighting;
            streaming.shader_pack = shader_pack;
            streaming.separate_ao = separate_ao;
            streaming.block_layers = layers;
            if flags_changed {
                self.all_sections_changed();
            } else {
                // Keep resident sections visible until their new layer routing is ready.
                self.streaming.free(self.pending_uploads.take_all());
                self.streaming.reload_sections(&mut self.world);
            }
        }
    }

    /// Tag-dependent ID and layer tables and cached block entity IDs must be rebuilt after a
    /// world's data packs or a remote server replace their tags.
    pub(super) fn invalidate_tagged_shader_ids(&mut self) {
        // A Horizon pack whose `[[materials]] blocks` name a tag is built again with the new tags,
        // one still building too: the new build cancels the one that took the old tags.
        if self
            .renderer
            .as_ref()
            .is_some_and(|r| r.native_pack_name().is_some() || r.native_pack_loading())
        {
            self.native_shaders.retag();
        }
        if let Some(ids) = &mut self.pack_ids {
            ids.retag = ids.tagged.is_some();
            // Only uniforms change: no GPU tables or pipelines to invalidate. (A pack that
            // names block tags is compared next frame, and loads again if they differ.)
            ids.bind_plain_tags(
                world_items!(self),
                self.remote
                    .as_ref()
                    .map(|r| (r.builtin.as_ref(), r.registries.as_ref())),
            );
        }
    }

    /// A pack that names block tags loads again once the world's tags it names, or its biomes,
    /// differ from those it took. The same ones, as after an `UpdateTags` for items only, keep
    /// it running: unloading it would drop every mesh laid out for its programs.
    fn drop_retagged_ids(&mut self) {
        if !self.pack_ids.as_ref().is_some_and(|ids| ids.retag) {
            return;
        }
        let now = std::time::Instant::now();
        let building = self
            .renderer
            .as_ref()
            .is_some_and(|r| r.classic_shader_pack_loading());
        if !classic_retag_due(self.native_shaders.classic_retagged_at, now, building) {
            return;
        }
        let world = current_block_tags(
            &world_items!(self).block_tags,
            self.remote
                .as_ref()
                .map(|r| (r.builtin.as_ref(), r.registries.as_ref())),
        );
        let biomes = world_biomes!(self)
            .list
            .iter()
            .map(|b| b.name.clone())
            .collect();
        let ids = self.pack_ids.as_ref().unwrap();
        if ids.tagged.as_ref() == Some(&TaggedInputs::of(&ids.tag_names, &world, biomes)) {
            self.pack_ids.as_mut().unwrap().retag = false;
            return;
        }
        self.native_shaders.classic_retagged_at = Some(now);
        self.pack_ids = None;
        if let Some(renderer) = &mut self.renderer {
            renderer.unload_shader_pack();
        }
    }

    /// The Shader Options page opened: the picked pack's options, screens and names.
    pub(super) fn open_shader_options(&mut self) {
        let mut macros = Macros::standard();
        if let Some(renderer) = &self.renderer {
            renderer.define_pack_macros(&mut macros);
        }
        let name = &self.settings.horizon.shader_pack;
        self.settings.shader_options = read_shader_options(name, &self.settings.language, &macros);
    }

    /// The Shader Options page closed with changes: they are saved, and the pack loads again.
    pub(super) fn save_shader_options(&mut self) {
        let Some(options) = self.settings.shader_options.take() else {
            return;
        };
        write_shader_options(&options);
        self.pack_ids = None;
        if let Some(renderer) = &mut self.renderer {
            // The block atlases stay: no option of the pack changes them.
            renderer.unload_shader_pack();
        }
    }

    /// Turns off the pack `name` after loading it panicked or failed: nothing runs in its place,
    /// it is no longer the picked pack (so the next start does not load it again), and the chat
    /// says so. Its files are remembered as refused, so they are not tried again as they are,
    /// unless only video memory was full (`no_room`): picked again, the same files may load.
    fn shader_pack_failed(&mut self, name: &str, dimension: i32, error: &str, no_room: bool) {
        let path = Self::shader_packs_dir().join(name);
        if !no_room {
            remember(&path, fingerprint(&path), false);
        }
        self.shader_pack_off(name, dimension, error);
    }

    /// Turns off the pack `name`, loading or running: nothing runs in its place, what it held in
    /// video memory is freed, it is no longer the picked pack, and the chat says why.
    fn shader_pack_off(&mut self, name: &str, dimension: i32, error: &str) {
        log::error!("shader pack {name}: turned off: {error}");
        self.pack_ids = None;
        if let Some(renderer) = &mut self.renderer {
            // Marks this dimension as loaded, without a pack, so it is not tried again (without
            // a pack this can't fail).
            let _ = renderer.set_shader_pack(dimension, None, &[]);
        }
        if self.settings.horizon.shader_pack == name {
            self.settings.horizon.shader_pack.clear();
            self.settings.save(&Self::options_path());
        }
        let message = Text::option_name_value(
            Text::tr("horizon.shaders.toggled_off", &[&name]),
            Text::literal(error),
        );
        self.system_message(message.with_color(0xFF5555));
    }

    /// Whether the game's vignette draws: the option, unless the loaded pack turns it off.
    pub(super) fn vignette_shown(&self) -> bool {
        self.settings.vignette && self.pack_ids.as_ref().is_none_or(|ids| ids.vignette)
    }

    /// `currentRenderedItemId` of a held `item`, [`rendered_item_id`]'s; 0 without a pack.
    pub(super) fn rendered_item_id(&self, item: &str) -> i32 {
        self.pack_ids.as_ref().map_or(0, |ids| {
            rendered_item_id(
                ids.block_items.get(item).copied(),
                ids.items.id(item),
                ids.item_file,
            )
        })
    }

    /// The running Horizon pack's `[[entity_materials]]` ids for the items in the main hand
    /// and off hand (`frame.held_item`), 0 where a hand is empty or no entry names its item.
    fn held_material_for_pack(&self) -> [u32; 2] {
        let Some(renderer) = self.renderer.as_ref() else {
            return [0; 2];
        };
        [self.selected, super::shield::OFFHAND_SLOT].map(|slot| {
            self.stack_in(slot).map_or(0, |stack| {
                renderer.native_entity_material(&stack.item, EntityKind::Item)
            })
        })
    }

    /// `heldItemId(2)` and `heldBlockLightValue(2)`: main hand, then off hand (5.2, 5.3).
    fn held_for_pack(&mut self) -> ([i32; 2], [i32; 2]) {
        if self.pack_ids.is_none() {
            return ([0; 2], [0; 2]);
        }
        let lum = self.luminance();
        let Some(ids) = &self.pack_ids else {
            return ([0; 2], [0; 2]);
        };
        let hands = [self.selected, super::shield::OFFHAND_SLOT].map(|slot| {
            let item = self.stack_in(slot).map(|s| &*s.item);
            let id = item.and_then(|i| ids.items.id(i));
            (
                id.unwrap_or(ids.missing_item),
                item.map_or(0, |i| i32::from(lum.of(i))),
            )
        });
        let first = if ids.old_hand_light && hands[1].1 > hands[0].1 {
            hands[1]
        } else {
            hands[0]
        };
        ([first.0, hands[1].0], [first.1, hands[1].1])
    }
}

impl Game<'_> {
    /// Starts a span of the entity geometry at vertex `start` for entity type `name`
    /// (`minecraft:zombie`; "" for one the pack cannot name). Nothing without a pack.
    pub(super) fn mark_entity(&self, start: usize, name: &str) {
        self.mark_entity_part(start, name, false);
    }

    /// Starts a span for entity geometry that blends (name tags, shadows).
    pub(super) fn mark_translucent_entity(&self, start: usize, name: &str) {
        self.mark_entity_part(start, name, true);
    }

    fn mark_entity_part(&self, start: usize, name: &str, translucent: bool) {
        self.mark_entity_material(start, name, false);
        let id = match &self.pack_ids {
            Some(ids) => ids.entities.id(name).unwrap_or(ids.missing_entity),
            None if native_spans() => name_id(name),
            None => return,
        };
        self.push_span(start, "ENTITIES", id);
        if let Some(last) = self.entity_spans.borrow_mut().last_mut() {
            last.translucent = translucent;
            if let Some(gpu) = self.skin_frame.borrow_mut().spans.last_mut() {
                gpu.translucent = translucent;
            }
        }
    }

    /// Starts a span for the block entity of block state `state`.
    pub(super) fn mark_block_entity(&self, start: usize, state: u32) {
        let block = self
            .pack
            .assets
            .registry
            .state(horizon_world::registry::BlockStateId(state));
        if let Some(block) = block {
            self.mark_entity_material(start, &block.name, true);
        }
        let Some(ids) = &self.pack_ids else {
            if native_spans() {
                self.push_span(start, "BLOCK_ENTITIES", state as i32);
            }
            return;
        };
        let id = *ids
            .block_states
            .borrow_mut()
            .entry(state)
            .or_insert_with(|| {
                let registry = &self.pack.assets.registry;
                registry
                    .state(horizon_world::registry::BlockStateId(state))
                    .and_then(|s| {
                        ids.blocks
                            .id(&s.name, |k| s.properties.get(k).map(String::as_str))
                    })
                    .unwrap_or(ids.missing_block)
            });
        self.push_span(start, "BLOCK_ENTITIES", id);
        let emission = self
            .res
            .facts()
            .get(horizon_world::registry::BlockStateId(state))
            .emission;
        if let Some(last) = self.entity_spans.borrow_mut().last_mut() {
            last.emissive = emission > 0;
            if let Some(gpu) = self.skin_frame.borrow_mut().spans.last_mut() {
                gpu.emissive = emission > 0;
            }
        }
    }

    /// Starts a span for mod model copies (`WorldDrawContext::draw_model_instances`) under a
    /// pack: block entities, as `BlockEntityDrawContext::model` draws the same model, with the
    /// id of a block the pack doesn't list, since no block owns them. Nothing without a pack.
    pub(super) fn mark_model_copies(&self, start: usize) {
        if let Some(ids) = &self.pack_ids {
            self.push_span(start, "BLOCK_ENTITIES", ids.missing_block);
        }
    }

    /// Starts the span of the local player's model; `hidden` in first person, where only a
    /// pack's shadow pass draws it.
    pub(super) fn mark_player(&self, start: usize, hidden: bool) {
        self.mark_entity(start, "minecraft:player");
        if (self.pack_ids.is_some() || native_spans())
            && let Some(last) = self.entity_spans.borrow_mut().last_mut()
        {
            last.player = true;
            last.hidden = hidden;
            if let Some(gpu) = self.skin_frame.borrow_mut().spans.last_mut() {
                gpu.player = true;
                gpu.hidden = hidden;
            }
        }
    }

    /// Marks vertices `start..end` (one entity) as hidden from the camera, for an entity
    /// Horizon's culling would drop but a pack's shadow pass still draws (`EntitySpan::hide`).
    pub(super) fn hide_spans_from(&self, start: usize, end: usize) -> bool {
        EntitySpan::hide(&mut self.entity_spans.borrow_mut(), start, end)
    }

    /// Starts a span of geometry that is not an entity (`PARTICLES`, `DESTROY`...).
    pub(super) fn mark_stage(&self, start: usize, stage: &str) {
        if self.pack_ids.is_some() || native_spans() {
            self.push_span(start, stage, 0);
        }
    }

    /// Forgets the last frame's marks.
    pub(super) fn clear_entity_marks(&self) {
        self.entity_spans.borrow_mut().clear();
        self.entity_motion.borrow_mut().clear();
        self.entity_motion_posed.borrow_mut().clear();
        self.native_shaders.entity_runs.borrow_mut().clear();
        self.native_shaders.posed_runs.borrow_mut().clear();
    }

    fn push_span(&self, start: usize, stage: &str, id: i32) {
        let mut spans = self.entity_spans.borrow_mut();
        let span = EntitySpan {
            start: start as u32,
            stage: horizon_shaders::render_stage(stage),
            id,
            ..Default::default()
        };
        if self.pack_ids.is_some() && self.skinning() {
            let mut skin = self.skin_frame.borrow_mut();
            let gpu = EntitySpan {
                start: skin.vertices,
                ..span
            };
            match skin.spans.last_mut() {
                Some(last) if last.start == gpu.start => *last = gpu,
                _ => skin.spans.push(gpu),
            }
        }
        // A span that drew nothing gives way to the next.
        match spans.last_mut() {
            Some(last) if last.start == span.start => *last = span,
            _ => spans.push(span),
        }
    }
}

/// `currentRenderedItemId` of an item (Iris 1.11.7, observed with probe packs): a block item
/// (`block`: its block's `block.properties` id, 0 when the file lacks it) reads that, whatever
/// `item.properties` says of it; any other item its `item.properties` id (`item`), and one the
/// file lacks 65535, or 0 when the pack has no `item.properties` (`item_file`).
fn rendered_item_id(block: Option<i32>, item: Option<i32>, item_file: bool) -> i32 {
    block.or(item).unwrap_or(if item_file { 65535 } else { 0 })
}

/// The block items' `currentRenderedItemId`: for each block's default state, the item it gives
/// (`StateFacts::item`) takes the state's id in `ids`, or 0. A block named as its item wins over
/// another block giving that item.
fn block_item_ids(
    facts: &horizon_client::blocks::BlockFacts,
    registry: &horizon_world::registry::BlockRegistry,
    ids: &BlockIds,
) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    for (i, state) in facts.states.iter().enumerate() {
        let id = horizon_world::registry::BlockStateId(i as u32);
        if &*state.item == "minecraft:air" || registry.default_state(&state.name) != Some(id) {
            continue;
        }
        let value = registry
            .state(id)
            .and_then(|s| ids.id(&s.name, |k| s.properties.get(k).map(String::as_str)))
            .unwrap_or(0);
        if state.item == state.name {
            out.insert(state.item.to_string(), value);
        } else {
            out.entry(state.item.to_string()).or_insert(value);
        }
    }
    out
}

/// Spans for a native mod (`native_render::RenderNeeds::entity_spans`), without a pack.
fn native_spans() -> bool {
    horizon_client_render::render_slots::needs().entity_spans
}

/// A span's id for entity type `name` without a pack: stable, so a mod can match runs from one
/// frame to the next.
fn name_id(name: &str) -> i32 {
    // FNV-1a.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.bytes() {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    hash as i32
}

/// Model/fluid material ids by the original state, independent of sprite sharing and
/// multipart model selection. Waterlogged model faces retain their model id; emitted
/// fluid faces use the fluid's state (the source state itself for liquid blocks).
fn terrain_state_ids(
    registry: &horizon_world::registry::BlockRegistry,
    ids: &BlockIds,
) -> Vec<i32> {
    use horizon_world::{
        fluid::{FluidKind, FluidState},
        registry::BlockStateId,
    };
    let material = |state: &horizon_world::chunk::BlockState| {
        ids.id(&state.name, |k| state.properties.get(k).map(String::as_str))
            .unwrap_or(-1)
    };
    (0..registry.len())
        .flat_map(|i| {
            let Some(state) = registry.state(BlockStateId(i as u32)) else {
                return [-1, -1];
            };
            let fluid = FluidState::from_block(state).unwrap_or(FluidState::EMPTY);
            let name = match fluid.kind() {
                FluidKind::Water | FluidKind::FlowingWater => "minecraft:water",
                FluidKind::Lava | FluidKind::FlowingLava => "minecraft:lava",
                FluidKind::Empty => return [material(state), -1],
                FluidKind::Mod(_) | FluidKind::ModFlowing(_) => {
                    return [material(state), material(state)];
                }
            };
            let fluid = if state.name == name {
                Some(state)
            } else {
                registry
                    .default_state(name)
                    .and_then(|id| registry.state(id))
            };
            [material(state), fluid.map_or(-1, material)]
        })
        .collect()
}

#[cfg(test)]
mod terrain_source_tests {
    use super::*;

    #[test]
    fn terrain_source_cpu_state_filters_fluid_owners_and_pack_reload() {
        let rows = serde_json::json!({"defaults":{"minecraft:air":0,"fixture:signal":1,"minecraft:water":3,"minecraft:lava":5},"states":[
            ["",true,false,"","minecraft:air"],
            ["",false,false,"",{"id":"fixture:signal","properties":{"lit":"false","waterlogged":"false"}}],
            ["",false,true,"",{"id":"fixture:signal","properties":{"lit":"true","waterlogged":"true"}}],
            ["",false,true,"",{"id":"minecraft:water","properties":{"level":"0"}}],
            ["",false,true,"",{"id":"minecraft:water","properties":{"level":"1"}}],
            ["",false,true,"",{"id":"minecraft:lava","properties":{"level":"0"}}]
        ]});
        let registry =
            horizon_world::registry::BlockRegistry::from_facts_json(rows.to_string().as_bytes())
                .unwrap();
        let parse = |text| BlockIds::parse(&Properties::parse(text, &Macros::standard()));
        let ids = parse(
            "block.31=fixture:signal:lit=false\nblock.47=fixture:signal:lit=true\nblock.59=minecraft:water:level=0\nblock.61=minecraft:water:level=1\nblock.73=minecraft:lava\n",
        );
        assert_eq!(
            terrain_state_ids(&registry, &ids),
            [-1, -1, 31, -1, 47, 59, 59, 59, 61, 61, 73, 73]
        );
        let changed = parse("block.211=fixture:signal:lit=true\nblock.223=minecraft:water\n");
        assert_eq!(
            terrain_state_ids(&registry, &changed),
            [-1, -1, -1, -1, 211, 223, 223, 223, 223, 223, -1, -1]
        );
        assert_eq!(terrain_state_ids(&registry, &BlockIds::default()), [-1; 12]);
    }
}

/// Votes from distinct blocks, so adding states cannot change a shared sprite's material.
#[derive(Default)]
struct BlockIdVotes<'a>(BTreeMap<(u32, i32), (bool, std::collections::BTreeSet<&'a str>)>);

impl<'a> BlockIdVotes<'a> {
    fn add(&mut self, layer: u32, id: i32, name: &'a str, sprite: Option<&str>) {
        // Containers share the still sprite. Its fluid owns it just as a block
        // named exactly like its sprite does; a lower container id must not win.
        let owner = sprite
            .and_then(|s| s.strip_prefix("block/"))
            .map(|s| match s {
                "lava_still" | "lava_flow" => "lava",
                "water_still" | "water_flow" => "water",
                _ => s,
            });
        let named = owner == Some(name.strip_prefix("minecraft:").unwrap_or(name));
        let v = self.0.entry((layer, id)).or_default();
        v.0 |= named;
        v.1.insert(name);
    }

    fn write(self, table: &mut [i32]) {
        let mut best = BTreeMap::new();
        for ((layer, id), (named, blocks)) in self.0 {
            let candidate = (named, blocks.len(), -id);
            let b = best.entry(layer).or_insert(candidate);
            if candidate > *b {
                *b = candidate;
            }
        }
        for (layer, (_, _, id)) in best {
            if let Some(slot) = table.get_mut(layer as usize * 2) {
                *slot = -id;
            }
        }
    }
}

#[cfg(test)]
mod block_id_tests {
    use super::BlockIdVotes;

    #[test]
    fn fluid_sprites_keep_their_fluid_material_when_a_container_uses_them() {
        let mut votes = BlockIdVotes::default();
        // Our runtime probe: cauldron 17, lava 29. The lower container id used to
        // win the still sprite's tie, while the flow sprite already read 29.
        for (layer, sprite) in [(0, "lava_still"), (1, "lava_flow")] {
            votes.add(
                layer,
                29,
                "minecraft:lava",
                Some(&format!("block/{sprite}")),
            );
        }
        votes.add(0, 17, "minecraft:lava_cauldron", Some("block/lava_still"));
        // Water's still sprite is also shared by containers and waterlogged models.
        votes.add(2, 31, "minecraft:water", Some("block/water_still"));
        votes.add(2, 17, "minecraft:water_cauldron", Some("block/water_still"));
        votes.add(
            2,
            17,
            "minecraft:other_container",
            Some("block/water_still"),
        );
        let mut table = [-1; 8];
        votes.write(&mut table);
        assert_eq!(table, [29, -1, 29, -1, 31, -1, -1, -1]);
    }

    #[test]
    fn shared_model_sprites_still_use_distinct_blocks_and_the_named_owner() {
        let mut votes = BlockIdVotes::default();
        for _ in 0..20 {
            votes.add(0, 3, "minecraft:many_states", Some("block/shared"));
        }
        votes.add(0, 9, "minecraft:one", Some("block/shared"));
        votes.add(0, 9, "minecraft:two", Some("block/shared"));
        votes.add(1, 20, "minecraft:oak_leaves", Some("block/oak_leaves"));
        votes.add(1, 3, "minecraft:one", Some("block/oak_leaves"));
        votes.add(1, 3, "minecraft:two", Some("block/oak_leaves"));
        let mut table = [-1; 4];
        votes.write(&mut table);
        assert_eq!(table, [9, -1, 20, -1]);
    }
}

/// `mc_Entity` (x, y) of each block sprite layer, as (id, fluid) pairs: terrain vertices carry
/// their sprite layer, not their block. A layer takes the id of the block named like its sprite
/// (`block/oak_leaves` for `oak_leaves`, and still/flow sprites for their fluid), else the id
/// most blocks drawing it share (ties: the lowest); -1 when no block drawing it has one.
/// Sprite-layer `(id, fluid)` pairs from `block.properties` using the `Arc`-backed parts of
/// `PackResources` so a background native shader build can compute material block IDs without
/// borrowing `Game`. `y` is 1 for fluid sprites, 0 otherwise (`fluid_pairs`).
pub(super) fn block_id_table_from(
    render: &horizon_client::assets::RenderAssets,
    assets: &horizon_client::assets::Assets,
    layer_names: &HashMap<u32, String>,
    ids: &BlockIds,
) -> Vec<i32> {
    let layers = render.sprite_layers.values().max().map_or(0, |l| l + 1) as usize;
    let sprite = |name: &str| render.sprite_layers.get(name).copied();
    let fluids = ["water_still", "water_flow", "lava_still", "lava_flow"]
        .map(|f| sprite(&format!("minecraft:block/{f}")));
    let mut table = fluid_pairs(layers, fluids.into_iter().flatten());
    if ids.is_empty() {
        return table;
    }
    let registry = &assets.registry;
    let catalog = &render.model_catalog;
    // (layer, id) -> (a block named like the sprite, the blocks).
    let mut votes = BlockIdVotes::default();
    for i in 0..registry.len() {
        let state_id = horizon_world::registry::BlockStateId(i as u32);
        let Some(state) = registry.state(state_id) else {
            continue;
        };
        let Some(id) = ids.id(&state.name, |k| state.properties.get(k).map(String::as_str)) else {
            continue;
        };
        let block = state.name.strip_prefix("minecraft:").unwrap_or(&state.name);
        let mut vote = |layer: u32| {
            votes.add(
                layer,
                id,
                &state.name,
                layer_names.get(&layer).map(String::as_str),
            );
        };
        // Fluids draw from their own sprites.
        let fluid = match block {
            "water" => ["water_still", "water_flow"],
            "lava" => ["lava_still", "lava_flow"],
            _ => ["", ""],
        };
        for f in fluid.iter().filter(|f| !f.is_empty()) {
            if let Some(l) = sprite(&format!("minecraft:block/{f}")) {
                vote(l);
            }
        }
        let origin = horizon_core::position::BlockPos::new(0, 0, 0);
        for (_, model) in catalog.collect(state_id, origin).unwrap_or_default() {
            for face in &model.faces {
                vote(face.layer);
            }
        }
    }
    votes.write(&mut table);
    table
}

/// `layers` (id, fluid) pairs before the ids are known: id -1, and `mc_Entity.y` 1 for the
/// `fluids` layers, 0 for the others. Iris 1.11.7, with probe packs of ours (#10452), gave
/// terrain y 1 on water and lava, and 0 on every other block, whether `block.properties`
/// maps it or not.
fn fluid_pairs(layers: usize, fluids: impl IntoIterator<Item = u32>) -> Vec<i32> {
    let mut table: Vec<i32> = std::iter::repeat_n([-1, 0], layers).flatten().collect();
    for l in fluids {
        if let Some(slot) = table.get_mut(l as usize * 2 + 1) {
            *slot = 1;
        }
    }
    table
}

#[cfg(test)]
mod fluid_pair_tests {
    use super::fluid_pairs;

    /// Iris 1.11.7's `mc_Entity.y` in terrain (probe packs of ours, #10452): 1 on water and
    /// lava, 0 on every other block; the ids start at -1 (no id) until `block.properties` gives
    /// them.
    #[test]
    fn terrain_reads_y_1_on_fluids_and_0_elsewhere() {
        assert_eq!(fluid_pairs(4, [1, 3]), [-1, 0, -1, 1, -1, 0, -1, 1]);
        assert_eq!(fluid_pairs(2, []), [-1, 0, -1, 0]);
    }
}

#[cfg(test)]
mod rendered_item_tests {
    use super::rendered_item_id;

    /// Iris 1.11.7's values (probe packs of ours): a block item reads its block's id, and 0 when
    /// `block.properties` lacks it even if `item.properties` names it (oak planks as item 15);
    /// other items read their `item.properties` id, or 65535 when the file lacks them, and 0
    /// when the pack has no such file.
    #[test]
    fn a_held_item_reads_its_block_id_or_item_id() {
        // Stone: block 21 and item 12.
        assert_eq!(rendered_item_id(Some(21), Some(12), true), 21);
        assert_eq!(rendered_item_id(Some(0), Some(15), true), 0);
        assert_eq!(rendered_item_id(Some(0), None, true), 0);
        assert_eq!(rendered_item_id(Some(0), None, false), 0);
        assert_eq!(rendered_item_id(None, Some(11), true), 11);
        assert_eq!(rendered_item_id(None, None, true), 65535);
        assert_eq!(rendered_item_id(None, None, false), 0);
    }
}

#[cfg(test)]
mod native_pack_tests {
    use super::{active_pack, pack_draws_flat, pack_reads_vertices, picked_pack_shape};
    use crate::game::native_shaders::fingerprint;
    use horizon_client::mod_list::{Installed, ModList, NativePage};
    use horizon_client::settings::Settings;

    /// With no pick neither the frame's key nor the shape looks at the disk (`follow_frame`
    /// asks every frame), so neither depends on whether `shaderpacks/` is there.
    #[test]
    fn no_pick_reads_nothing_from_disk() {
        use super::{PickedPack, pick_key, shape_of};
        let key = pick_key("", || panic!("the key looks at the disk"));
        assert_eq!(key, (std::path::PathBuf::new(), Some(false)));
        let shape = shape_of("", || panic!("the shape looks at the disk"));
        assert_eq!(shape, PickedPack::default());
    }

    #[test]
    fn unknown_pack_is_optimistic_but_refusal_owner_and_presence_override_it() {
        use crate::game::native_shaders::remember;
        use horizon_shader_api::Blend;
        let mut settings = Settings::default();
        settings.horizon.hdr = horizon_client_render::graphics::HdrMode::On;
        settings.mods.installed.push(Installed {
            id: "frame_owner".into(),
            title: "Frame Owner".into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: Some(NativePage::default()),
        });
        let root =
            std::env::temp_dir().join(format!("horizon-frame-policy-{}", std::process::id()));
        let path = root.join("native-frame_owner");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(horizon_shader_api::MANIFEST),
            "schema = 1\nid = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\napi = \"0.2\"\n[[post]]\nfile = \"p.wgsl\"\n").unwrap();
        settings.horizon.shader_pack = path.to_string_lossy().into_owned();
        // One of Horizon's own packs with HDR on asks for the layered frame, as no pack does,
        // before it was looked at and once it is taken.
        for taken in [false, true] {
            if taken {
                remember(&path, fingerprint(&path), true);
            }
            let shape = picked_pack_shape(&settings);
            assert_eq!(shape.linear, Some(Blend::Gamma));
            assert!(!shape.shaders_pack);
        }
        // A pack for a shader API line this build doesn't serve asks as no pack does: its
        // manifest doesn't read, and the look that follows refuses it.
        let manifest = path.join(horizon_shader_api::MANIFEST);
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text.replace("api = \"0.2\"", "api = \"0.1\"")).unwrap();
        let shape = picked_pack_shape(&settings);
        assert!(shape.linear.is_none() && !shape.shaders_pack);
        std::fs::write(&manifest, &text).unwrap();
        // A `shaders/` pack keeps the 8-bit frame under HDR output.
        let shaders_pack = root.join("shaders_pack");
        std::fs::create_dir_all(shaders_pack.join("shaders")).unwrap();
        settings.horizon.shader_pack = shaders_pack.to_string_lossy().into_owned();
        let shape = picked_pack_shape(&settings);
        assert!(shape.linear.is_none() && shape.shaders_pack);
        settings.horizon.shader_pack = path.to_string_lossy().into_owned();
        // The frame's blend comes with it: the frame a pack that changes it asks for is
        // another, so the game makes the renderer again (`follow_frame`).
        std::fs::write(&manifest, text.clone() + "[frame]\nblend = \"linear\"\n").unwrap();
        remember(&path, fingerprint(&path), true);
        let shape = picked_pack_shape(&settings);
        assert_eq!(shape.linear, Some(Blend::Linear));
        assert!(shape.frame().linear_blend());
        std::fs::write(&manifest, text).unwrap();
        remember(&path, fingerprint(&path), true);
        assert!(!picked_pack_shape(&settings).frame().linear_blend());
        settings.mods.disabled.insert("frame_owner".into());
        let shape = picked_pack_shape(&settings);
        assert_eq!(shape.linear, None);
        assert!(!shape.shaders_pack);
        settings.mods.disabled.clear();
        assert!(picked_pack_shape(&settings).linear.is_some());
        remember(&path, fingerprint(&path), false);
        let refused = picked_pack_shape(&settings);
        assert!(refused.linear.is_none() && !refused.shaders_pack);
        remember(&path, fingerprint(&path), true);
        std::fs::remove_dir_all(root).unwrap();
        let missing = picked_pack_shape(&settings);
        assert_eq!(missing.linear, None);
        assert!(!missing.shaders_pack);
    }

    /// Spec #16011 item 5: the device asks for ray queries when the pick's manifest declares
    /// `[ray_tracing]`, in a folder or a package; not for another pack, a classic, missing or
    /// refused one, nor while the mod that owns it is off.
    #[test]
    fn a_picked_pack_with_ray_tracing_asks_the_device_for_ray_queries() {
        use crate::game::native_shaders::remember;
        let root = std::env::temp_dir().join(format!("horizon-rt-pick-{}", std::process::id()));
        let manifest = |name: &str, extra: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let text = format!(
                "schema = 1\nid = \"fixture\"\nname = \"N\"\nversion = \"1\"\napi = \"0.2\"\n\
                 {extra}[[post]]\nfile = \"p.wgsl\"\n"
            );
            std::fs::write(dir.join(horizon_shader_api::MANIFEST), text).unwrap();
            dir
        };
        let traced = manifest("native-rt_owner", "[ray_tracing]\n");
        let plain = manifest("plain", "");
        let classic = root.join("classic");
        std::fs::create_dir_all(classic.join("shaders")).unwrap();
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../horizon-shader-api/packs/traced_shadows");
        let package = root.join("traced.hshader");
        let bytes = horizon_shader_api::Pack::read(&sample)
            .unwrap()
            .package()
            .unwrap();
        std::fs::write(&package, bytes).unwrap();
        let mut settings = Settings::default();
        settings.mods.installed.push(Installed {
            id: "rt_owner".into(),
            title: "RT Owner".into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: Some(NativePage::default()),
        });
        let mut asks = |path: &std::path::Path| {
            settings.horizon.shader_pack = path.to_string_lossy().into_owned();
            picked_pack_shape(&settings).frame().ray_tracing()
        };
        assert!(asks(&traced));
        assert!(asks(&package));
        assert!(!asks(&plain));
        assert!(!asks(&classic));
        assert!(!asks(&root.join("missing")));
        assert!(!asks(std::path::Path::new("")));
        remember(&package, fingerprint(&package), false);
        assert!(!asks(&package));
        settings.mods.disabled.insert("rt_owner".into());
        settings.horizon.shader_pack = traced.to_string_lossy().into_owned();
        assert!(!picked_pack_shape(&settings).ray_tracing);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A running pack whose new version fails in a stage keeps drawing its last good one: the
    /// pick asks for the frame it asked for, with HDR off and on alike, so the renderer isn't
    /// made again. A pack that never ran, or one whose manifest is refused, asks as no pack.
    #[test]
    fn a_stage_that_fails_keeps_the_running_packs_frame() {
        use crate::game::native_shaders::remember_look;
        use horizon_client_render::graphics::HdrMode;
        let root = std::env::temp_dir().join(format!("horizon-kept-frame-{}", std::process::id()));
        let path = root.join("kept");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(horizon_shader_api::MANIFEST),
            "schema = 1\nid = \"kept\"\nname = \"Kept\"\nversion = \"1\"\napi = \"0.2\"\n[[post]]\nfile = \"p.wgsl\"\n").unwrap();
        std::fs::write(path.join("p.wgsl"), "a stage that fails the check").unwrap();
        let mut settings = Settings::default();
        settings.horizon.shader_pack = path.to_string_lossy().into_owned();
        for hdr in [HdrMode::Off, HdrMode::On] {
            settings.horizon.hdr = hdr;
            remember_look(&path, fingerprint(&path), true, false, false);
            let running = picked_pack_shape(&settings).frame();
            assert!(running.linear_pack());
            // The stage fails while that version runs.
            remember_look(&path, fingerprint(&path), false, false, true);
            assert_eq!(picked_pack_shape(&settings).frame(), running, "{hdr:?}");
            // It fails with nothing running, or the manifest is refused while it runs.
            for (manifest_refused, running) in [(false, false), (true, true)] {
                remember_look(&path, fingerprint(&path), false, manifest_refused, running);
                let none = picked_pack_shape(&settings).frame();
                assert_eq!(none, Default::default(), "{hdr:?}");
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shaders_packs_and_packs_with_a_shadow_pass_draw_flat() {
        let root = std::env::temp_dir().join(format!("horizon-flat-packs-{}", std::process::id()));
        // A folder without a manifest is a `shaders/` pack; with one, a pack of Horizon's own.
        let pack = |name: &str, manifest: Option<&str>| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            if let Some(extra) = manifest {
                std::fs::write(dir.join("material.wgsl"), "").unwrap();
                let text = format!(
                    "schema = 1\nid = \"{name}\"\nname = \"{name}\"\nversion = \"1\"\napi = \"{}\"\n\
                     [material]\nfile = \"material.wgsl\"\n{extra}",
                    horizon_shader_api::API
                );
                std::fs::write(dir.join(horizon_shader_api::MANIFEST), text).unwrap();
            }
            dir
        };
        assert!(pack_draws_flat(&pack("shaders_pack", None)));
        assert!(!pack_draws_flat(&pack("unshadowed", Some(""))));
        assert!(pack_draws_flat(&pack("shadowed", Some("[shadow]\n"))));
        // Only a `shaders/` pack reads the solid quads' vertices: a material, a shadow pass
        // and `[displacement]` start in the compact layout.
        assert!(pack_reads_vertices(&root.join("shaders_pack")));
        assert!(!pack_reads_vertices(&root.join("shadowed")));
        assert!(!pack_reads_vertices(&pack(
            "displaced",
            Some("[displacement]\n")
        )));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn native_shader_follows_its_mod_without_affecting_other_packs() {
        let mut mods = ModList::default();
        mods.installed.push(Installed {
            id: "horizon_better_visuals".into(),
            title: "Better Visuals".into(),
            description: String::new(),
            problem: None,
            dev: false,
            native: Some(NativePage::default()),
        });
        let owned = "native-horizon_better_visuals";
        assert_eq!(active_pack(owned, &mods), owned);
        mods.disabled.insert("horizon_better_visuals".into());
        assert_eq!(active_pack(owned, &mods), "");
        let root =
            std::env::temp_dir().join(format!("horizon-bundled-shader-{}", std::process::id()));
        let pack = root.join(owned);
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join(horizon_shader_api::MANIFEST),
            "schema = 1\nid = \"bundled\"\nname = \"Bundled\"\nversion = \"1\"\napi = \"0.2\"\n[[post]]\nfile = \"p.wgsl\"\n").unwrap();
        let (key, path) = horizon_client::shader_pack_list::resolve(&root, owned);
        assert_eq!(key, "horizon:bundled");
        assert_eq!(path, pack);
        assert_eq!(
            active_pack(&path.file_name().unwrap().to_string_lossy(), &mods),
            ""
        );
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(active_pack("golden_hour", &mods), "golden_hour");
        mods.installed[0].native = None;
        assert_eq!(active_pack(owned, &mods), owned);
    }
}
